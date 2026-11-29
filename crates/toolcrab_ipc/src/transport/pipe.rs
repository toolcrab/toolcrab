//! Named pipes, the Windows transport. Every handle is overlapped, so reads and writes keep the
//! same timeouts a socket has. The pipe is owned by the current user and only they and SYSTEM
//! may open it; a client talks only to a pipe whose owner is its own user. A client's program
//! is checked as a socket peer's is; its user needs no check, the pipe's access list does that.

use std::cell::Cell;
use std::ffi::{OsString, c_void};
use std::fs;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use windows::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_INSUFFICIENT_BUFFER, ERROR_IO_PENDING, ERROR_NO_DATA,
    ERROR_OPERATION_ABORTED, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE,
    HANDLE, HLOCAL, LocalFree, WAIT_OBJECT_0, WAIT_TIMEOUT, WIN32_ERROR,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows::Win32::Security::{
    EqualSid, GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE,
    OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
    WriteFile,
};
use windows::Win32::System::IO::{
    CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    WaitNamedPipeW,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, INFINITE, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, SetEvent,
    WaitForMultipleObjects,
};
use windows::core::{PCWSTR, PWSTR};

use super::{Endpoint, Peer, SameContent, Trust, judge};
use crate::server::AlreadyRunning;

/// How long a client waits while every pipe instance is busy; a socket's backlog plays this role.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// How long start-up waits for a busy pipe of a quitting app to free its name.
const BUSY_NAME_WAIT: Duration = Duration::from_secs(6);

const BUFFER_BYTES: u32 = 64 * 1024;

/// One end of a connected pipe. Clones share the handle and the timeouts, as socket clones do.
pub(crate) struct Stream(Arc<Pipe>);

struct Pipe {
    handle: OwnedHandle,
    read_timeout: Mutex<Option<Duration>>,
    write_timeout: Mutex<Option<Duration>>,
}

impl Stream {
    fn new(handle: OwnedHandle) -> Stream {
        Stream(Arc::new(Pipe {
            handle,
            read_timeout: Mutex::new(None),
            write_timeout: Mutex::new(None),
        }))
    }

    fn raw(&self) -> HANDLE {
        HANDLE(self.0.handle.as_raw_handle())
    }

    pub(crate) fn try_clone(&self) -> io::Result<Stream> {
        Ok(Stream(self.0.clone()))
    }

    pub(crate) fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        *self.0.read_timeout.lock().unwrap() = checked(timeout)?;
        Ok(())
    }

    pub(crate) fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        *self.0.write_timeout.lock().unwrap() = checked(timeout)?;
        Ok(())
    }

    /// Runs one overlapped operation that `start` begins and waits up to `timeout` for it, or
    /// until the `stop` event is set; then the operation is cancelled with `TimedOut` or
    /// `Interrupted`. Returns the bytes moved.
    fn overlapped(
        &self,
        timeout: Option<Duration>,
        stop: Option<HANDLE>,
        start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> windows::core::Result<()>,
    ) -> io::Result<usize> {
        let event = event()?;
        let mut overlapped = OVERLAPPED {
            hEvent: HANDLE(event.as_raw_handle()),
            ..Default::default()
        };
        let handle = self.raw();
        if let Err(error) = start(handle, &mut overlapped)
            && code(&error) != Some(ERROR_IO_PENDING.0)
        {
            return Err(os_error(error));
        }
        let mut moved = 0;
        let wait = timeout.map_or(INFINITE, millis);
        // `overlapped` and the buffer `start` was given outlive the operation, which is finished
        // or cancelled and waited for before this returns.
        let cancelled = match stop {
            // SAFETY: see above.
            None => {
                match unsafe { GetOverlappedResultEx(handle, &overlapped, &mut moved, wait, false) }
                {
                    Ok(()) => return Ok(moved as usize),
                    Err(error) if code(&error) == Some(WAIT_TIMEOUT.0) => io::ErrorKind::TimedOut,
                    Err(error) => return Err(os_error(error)),
                }
            }
            Some(stop) => {
                // SAFETY: both handles are live events.
                let woke =
                    unsafe { WaitForMultipleObjects(&[overlapped.hEvent, stop], false, wait) };
                if woke == WAIT_OBJECT_0 {
                    // SAFETY: the operation has finished; see above.
                    return unsafe { GetOverlappedResult(handle, &overlapped, &mut moved, false) }
                        .map(|()| moved as usize)
                        .map_err(os_error);
                }
                if woke == WAIT_TIMEOUT {
                    io::ErrorKind::TimedOut
                } else {
                    io::ErrorKind::Interrupted
                }
            }
        };
        // SAFETY: cancels only this operation, then waits until the system is done with it.
        let finished = unsafe {
            let _ = CancelIoEx(handle, Some(&overlapped));
            GetOverlappedResult(handle, &overlapped, &mut moved, true)
        };
        match finished {
            Ok(()) => Ok(moved as usize),
            Err(error) if code(&error) == Some(ERROR_OPERATION_ABORTED.0) => {
                Err(io::Error::from(cancelled))
            }
            Err(error) => Err(os_error(error)),
        }
    }

    /// Waits for a client on a fresh server instance, or until `stop` is set (`Interrupted`).
    /// One that came and already left still counts: reading from it ends at once.
    fn wait_for_client(&self, stop: HANDLE) -> io::Result<()> {
        // SAFETY: `overlapped` keeps the OVERLAPPED alive until the operation ends.
        let result = self.overlapped(None, Some(stop), |handle, overlapped| unsafe {
            ConnectNamedPipe(handle, Some(overlapped))
        });
        match result {
            Err(error) if is(&error, ERROR_PIPE_CONNECTED) || is(&error, ERROR_NO_DATA) => Ok(()),
            other => other.map(drop),
        }
    }
}

impl io::Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let timeout = *self.0.read_timeout.lock().unwrap();
        let len = buf.len().min(u32::MAX as usize);
        // SAFETY: `overlapped` keeps `buf` and the OVERLAPPED alive until the operation ends.
        let result = self.overlapped(timeout, None, |handle, overlapped| unsafe {
            ReadFile(handle, Some(&mut buf[..len]), None, Some(overlapped))
        });
        match result {
            Err(error) if is(&error, ERROR_BROKEN_PIPE) => Ok(0),
            other => other,
        }
    }
}

impl io::Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let timeout = *self.0.write_timeout.lock().unwrap();
        let len = buf.len().min(u32::MAX as usize);
        // SAFETY: `overlapped` keeps `buf` and the OVERLAPPED alive until the operation ends.
        self.overlapped(timeout, None, |handle, overlapped| unsafe {
            WriteFile(handle, Some(&buf[..len]), None, Some(overlapped))
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The server side: always one instance waiting for the next client, so the name exists
/// as long as the listener does. Only while it holds an instance does it add more to the name;
/// holding none, it must make the first one again, so it never joins a pipe made by others.
pub(crate) struct Listener {
    name: Vec<u16>,
    label: String,
    user: UserSid,
    security: Local,
    stop: Arc<OwnedHandle>,
    waiting: Cell<Option<Stream>>,
}

impl Listener {
    pub(crate) fn accept(&self) -> io::Result<Stream> {
        let stream = match self.waiting.take() {
            Some(stream) => stream,
            None => self.instance(true)?,
        };
        if let Err(error) = stream.wait_for_client(HANDLE(self.stop.as_raw_handle())) {
            let fresh = match error.kind() {
                io::ErrorKind::Interrupted => None,
                _ => self.instance(false).ok(),
            };
            self.waiting.set(Some(fresh.unwrap_or(stream)));
            return Err(error);
        }
        self.waiting.set(self.instance(false).ok());
        Ok(stream)
    }

    pub(crate) fn waker(&self) -> Waker {
        Waker(self.stop.clone())
    }

    /// A new instance of the pipe, refused unless our user owns the pipe.
    fn instance(&self, first: bool) -> io::Result<Stream> {
        let stream = match create(&self.name, &self.security, first) {
            Ok(handle) => Stream::new(handle),
            Err(error) if first && error.kind() == io::ErrorKind::PermissionDenied => {
                return Err(io::Error::new(
                    error.kind(),
                    format!("{} is taken by another program", self.label),
                ));
            }
            Err(error) => return Err(error),
        };
        if !owned_by(&stream, &self.user)? {
            return Err(another_user());
        }
        Ok(stream)
    }
}

/// Ends a waiting `accept` with `Interrupted`, now and for every later call.
pub(crate) struct Waker(Arc<OwnedHandle>);

impl Waker {
    pub(crate) fn wake(&self) {
        // SAFETY: the event lives as long as `self`.
        let _ = unsafe { SetEvent(HANDLE(self.0.as_raw_handle())) };
    }
}

pub(crate) fn connect(endpoint: &Endpoint) -> io::Result<Stream> {
    let name = pipe_name(endpoint)?;
    let user = UserSid::current()?;
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    loop {
        match connect_once(&name, &user) {
            Err(error) if is(&error, ERROR_PIPE_BUSY) => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "every instance of the pipe stayed busy",
                    ));
                }
                // SAFETY: `name` is a NUL-terminated UTF-16 string.
                let _ = unsafe { WaitNamedPipeW(PCWSTR(name.as_ptr()), millis(left)) };
            }
            other => return other,
        }
    }
}

/// One attempt to open the client end of a pipe our user owns; a busy pipe is `ERROR_PIPE_BUSY`.
fn connect_once(name: &[u16], user: &UserSid) -> io::Result<Stream> {
    let stream = open(name)?;
    if !owned_by(&stream, user)? {
        return Err(another_user());
    }
    Ok(stream)
}

fn another_user() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "the pipe belongs to another user",
    )
}

/// Creates the pipe with `FILE_FLAG_FIRST_PIPE_INSTANCE`. When the name is taken and our own
/// user's process answers on it, the error is an `AlreadyRunning`; a pipe of another user is
/// refused, never shared. A pipe of ours whose every instance stays busy (an app that is
/// quitting) is waited for up to `BUSY_NAME_WAIT`.
pub(crate) fn listen(endpoint: &Endpoint) -> Result<Listener> {
    let user = UserSid::current()?;
    let listener = Listener {
        name: pipe_name(endpoint)?,
        label: endpoint.to_string(),
        security: private_descriptor(&user)?,
        user,
        stop: Arc::new(event()?),
        waiting: Cell::new(None),
    };
    let deadline = Instant::now() + BUSY_NAME_WAIT;
    loop {
        match listener.instance(true) {
            Ok(first) => {
                listener.waiting.set(Some(first));
                return Ok(listener);
            }
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {}
            Err(error) => {
                return Err(error).with_context(|| format!("cannot listen on {endpoint}"));
            }
        }
        let in_time = Instant::now() < deadline;
        match connect_once(&listener.name, &listener.user) {
            Ok(_) => return Err(AlreadyRunning.into()),
            // The holder quit in between: the name is free now.
            Err(error) if error.kind() == io::ErrorKind::NotFound && in_time => {}
            Err(error) if is(&error, ERROR_PIPE_BUSY) && in_time => {
                thread::sleep(Duration::from_millis(100));
            }
            Err(error) if is(&error, ERROR_PIPE_BUSY) => {
                return Err(error).with_context(|| {
                    format!(
                        "{endpoint} stayed busy for {} s (is toolcrab still quitting?)",
                        BUSY_NAME_WAIT.as_secs()
                    )
                });
            }
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("{endpoint} is taken by another program or user"));
            }
        }
    }
}

/// Nothing is left behind: the pipe goes with its last handle.
pub(crate) fn remove(_: &Endpoint) {}

/// Judges each client's program against our own, read now; the user is the pipe's to check.
pub(crate) fn checker() -> impl Fn(&Stream) -> Trust + Send + Sync + 'static {
    let program = std::env::current_exe().and_then(fs::canonicalize).ok();
    move |stream| {
        // The same placeholder user on both sides: the pipe's access list did the user check.
        let peer = Peer {
            uid: Some(0),
            program: client_program(stream),
            same_content: SameContent::NotChecked,
        };
        judge(&peer, 0, program.as_deref(), cfg!(debug_assertions))
    }
}

/// The program of the process at the client end of `stream`, canonicalized.
fn client_program(stream: &Stream) -> Option<PathBuf> {
    let mut pid = 0;
    // SAFETY: `pid` is writable; the handle is a live pipe.
    unsafe { GetNamedPipeClientProcessId(stream.raw(), &mut pid) }.ok()?;
    // SAFETY: no handle is inherited; the result is checked.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    // SAFETY: a fresh handle nothing else owns.
    let process = unsafe { OwnedHandle::from_raw_handle(process.0) };
    let mut buffer = vec![0u16; 32 * 1024];
    let mut len = buffer.len() as u32;
    // SAFETY: `buffer` is writable for `len` UTF-16 units.
    unsafe {
        QueryFullProcessImageNameW(
            HANDLE(process.as_raw_handle()),
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut len,
        )
    }
    .ok()?;
    let path = OsString::from_wide(buffer.get(..len as usize)?);
    fs::canonicalize(path).ok()
}

pub(super) fn user_id() -> io::Result<String> {
    UserSid::current()?.to_string()
}

fn pipe_name(endpoint: &Endpoint) -> io::Result<Vec<u16>> {
    match endpoint {
        Endpoint::Pipe(name) => Ok(name.encode_utf16().chain([0]).collect()),
        Endpoint::UnixPath(_) => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Unix sockets are not available on this system",
        )),
    }
}

/// One pipe instance; the first one of a name must be the first ever, so a pipe someone else
/// made beforehand is noticed.
fn create(name: &[u16], security: &Local, first: bool) -> io::Result<OwnedHandle> {
    let mut flags = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if first {
        flags |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: security.0,
        bInheritHandle: false.into(),
    };
    let mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
    // SAFETY: `name` is NUL-terminated and `attributes` with its descriptor outlive the call.
    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            flags,
            mode,
            PIPE_UNLIMITED_INSTANCES,
            BUFFER_BYTES,
            BUFFER_BYTES,
            0,
            Some(&attributes),
        )
    };
    if handle.is_invalid() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a fresh handle nothing else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle.0) })
}

/// Opens the client end. The server may only identify the client, never act as it.
fn open(name: &[u16]) -> io::Result<Stream> {
    // SAFETY: `name` is a NUL-terminated UTF-16 string.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(name.as_ptr()),
            (GENERIC_READ | GENERIC_WRITE).0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
            None,
        )
    }
    .map_err(os_error)?;
    // SAFETY: a fresh handle nothing else owns.
    Ok(Stream::new(unsafe {
        OwnedHandle::from_raw_handle(handle.0)
    }))
}

/// Whether the pipe's owner is `user`.
fn owned_by(stream: &Stream, user: &UserSid) -> io::Result<bool> {
    let mut owner = PSID::default();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: both out pointers are valid; `owner` points into `descriptor`, freed by `Local`.
    let status = unsafe {
        GetSecurityInfo(
            stream.raw(),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            Some(&mut descriptor),
        )
    };
    let _descriptor = Local(descriptor.0);
    status.ok().map_err(os_error)?;
    // SAFETY: both SIDs are valid while `_descriptor` and `user` live.
    Ok(unsafe { EqualSid(owner, user.psid()) }.is_ok())
}

/// `O:<user>D:P(A;;GA;;;<user>)(A;;GA;;;SY)`: owned by the user, full access for them and
/// SYSTEM only, nothing inherited.
fn private_descriptor(user: &UserSid) -> io::Result<Local> {
    let sid = user.to_string()?;
    let sddl: Vec<u16> = format!("O:{sid}D:P(A;;GA;;;{sid})(A;;GA;;;SY)")
        .encode_utf16()
        .chain([0])
        .collect();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: `sddl` is NUL-terminated; the descriptor is freed by `Local`.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )
    }
    .map_err(os_error)?;
    Ok(Local(descriptor.0))
}

/// The current process's user SID, in a `TOKEN_USER` buffer.
struct UserSid(Vec<u64>);

impl UserSid {
    fn current() -> io::Result<UserSid> {
        let mut token = HANDLE::default();
        // SAFETY: the pseudo handle needs no closing; `token` receives a fresh handle.
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }
            .map_err(os_error)?;
        // SAFETY: a fresh handle nothing else owns.
        let token = unsafe { OwnedHandle::from_raw_handle(token.0) };
        let token = HANDLE(token.as_raw_handle());
        let mut len = 0;
        // SAFETY: asks only for the size.
        match unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut len) } {
            Err(error) if code(&error) == Some(ERROR_INSUFFICIENT_BUFFER.0) => {}
            other => other.map_err(os_error)?,
        }
        let mut buffer = vec![0u64; (len as usize).div_ceil(8)];
        let info = buffer.as_mut_ptr().cast::<c_void>();
        // SAFETY: `buffer` holds `len` bytes, aligned for `TOKEN_USER`.
        unsafe { GetTokenInformation(token, TokenUser, Some(info), len, &mut len) }
            .map_err(os_error)?;
        Ok(UserSid(buffer))
    }

    fn psid(&self) -> PSID {
        // SAFETY: the buffer was filled with a `TOKEN_USER` whose SID lies inside it.
        unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }

    /// The SID as text, like `S-1-5-21-…`.
    fn to_string(&self) -> io::Result<String> {
        let mut text = PWSTR::null();
        // SAFETY: the SID is valid; the string is freed by `Local`.
        unsafe { ConvertSidToStringSidW(self.psid(), &mut text) }.map_err(os_error)?;
        let _text = Local(text.0.cast());
        // SAFETY: a NUL-terminated string from the call above.
        String::from_utf16(unsafe { text.as_wide() })
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "the user SID is not text"))
    }
}

/// Memory the system allocated with `LocalAlloc`, freed on drop.
struct Local(*mut c_void);

// SAFETY: plain memory without thread affinity, only read after it is made.
unsafe impl Send for Local {}

impl Drop for Local {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer came from the system's LocalAlloc and is freed once.
            unsafe { LocalFree(Some(HLOCAL(self.0))) };
        }
    }
}

/// A manual-reset event for one overlapped operation.
fn event() -> io::Result<OwnedHandle> {
    // SAFETY: no name and no attributes; the handle is fresh.
    let event = unsafe { CreateEventW(None, true, false, None) }.map_err(os_error)?;
    // SAFETY: a fresh handle nothing else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(event.0) })
}

/// A zero timeout is an error, as it is for sockets.
fn checked(timeout: Option<Duration>) -> io::Result<Option<Duration>> {
    if timeout == Some(Duration::ZERO) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "cannot set a 0 duration timeout",
        ));
    }
    Ok(timeout)
}

/// At least 1 ms, never `INFINITE`.
fn millis(duration: Duration) -> u32 {
    u32::try_from(duration.as_millis())
        .unwrap_or(INFINITE - 1)
        .clamp(1, INFINITE - 1)
}

fn is(error: &io::Error, code: WIN32_ERROR) -> bool {
    error.raw_os_error() == Some(code.0 as i32)
}

/// The Win32 error code inside `error`, if it is one.
fn code(error: &windows::core::Error) -> Option<u32> {
    let hresult = error.code().0 as u32;
    (hresult >> 16 == 0x8007).then_some(hresult & 0xFFFF)
}

/// An `io::Error` with the Win32 code, so its kind (`NotFound`, …) is right.
fn os_error(error: windows::core::Error) -> io::Error {
    match code(&error) {
        Some(code) => io::Error::from_raw_os_error(code as i32),
        None => io::Error::other(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;
    use windows::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};

    fn endpoint(name: &str) -> Endpoint {
        Endpoint::Pipe(format!(
            r"\\.\pipe\toolcrab-pipe-test-{}-{name}",
            std::process::id()
        ))
    }

    /// The pipe's DACL as SDDL, read through a client handle.
    fn dacl(stream: &Stream) -> String {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: valid out pointer; freed by `Local`.
        let status = unsafe {
            GetSecurityInfo(
                stream.raw(),
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                None,
                None,
                Some(&mut descriptor),
            )
        };
        let _descriptor = Local(descriptor.0);
        status.ok().unwrap();
        let mut text = PWSTR::null();
        // SAFETY: a valid descriptor; the string is freed by `Local`.
        unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut text,
                None,
            )
        }
        .unwrap();
        let _text = Local(text.0.cast());
        // SAFETY: a NUL-terminated string from the call above.
        String::from_utf16(unsafe { text.as_wide() }).unwrap()
    }

    #[test]
    fn user_pipe_name_carries_the_user_sid() {
        let Endpoint::Pipe(name) = Endpoint::user_pipe("toolcrab").unwrap() else {
            panic!("not a pipe");
        };
        let sid = user_id().unwrap();
        assert!(sid.starts_with("S-1-"), "{sid}");
        assert_eq!(name, format!(r"\\.\pipe\toolcrab-{sid}"));
    }

    #[test]
    fn pipe_is_owned_by_the_user_and_open_only_to_them_and_system() {
        let endpoint = endpoint("dacl");
        let _listener = listen(&endpoint).unwrap();
        let stream = connect(&endpoint).unwrap();
        assert!(owned_by(&stream, &UserSid::current().unwrap()).unwrap());
        let sid = user_id().unwrap();
        let dacl = dacl(&stream);
        assert!(dacl.starts_with("D:P"), "{dacl}");
        assert_eq!(dacl.matches("(A;").count(), 2, "{dacl}");
        // SDDL prints the built-in Administrator (RID 500) by its alias, LA.
        let user_entry = if sid.ends_with("-500") {
            ";;;LA)".to_owned()
        } else {
            format!(";;;{sid})")
        };
        assert!(dacl.contains(&user_entry), "{dacl}");
        assert!(dacl.contains(";;;SY)"), "{dacl}");
    }

    #[test]
    fn name_taken_by_a_pipe_of_our_own_user_counts_as_already_running() {
        let endpoint = endpoint("squat");
        let name = pipe_name(&endpoint).unwrap();
        let security = private_descriptor(&UserSid::current().unwrap()).unwrap();
        let _squatter = create(&name, &security, true).unwrap();
        let error = listen(&endpoint).err().unwrap();
        assert!(error.is::<AlreadyRunning>(), "{error:#}");
    }

    /// Connects as soon as the pipe exists, for an `accept` that runs on this thread.
    fn connect_soon(endpoint: &Endpoint) -> thread::JoinHandle<Stream> {
        let endpoint = endpoint.clone();
        thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match connect(&endpoint) {
                    Ok(stream) => return stream,
                    Err(error) if Instant::now() < deadline => {
                        assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("{error}"),
                }
            }
        })
    }

    #[test]
    fn listener_that_lost_every_instance_makes_the_first_one_again() {
        let endpoint = endpoint("regain");
        let listener = listen(&endpoint).unwrap();
        drop(listener.waiting.take());
        assert_eq!(
            connect(&endpoint).err().unwrap().kind(),
            io::ErrorKind::NotFound,
            "the name is gone"
        );
        let client = connect_soon(&endpoint);
        let _served = listener.accept().unwrap();
        let _client = client.join().unwrap();
        let next = connect_soon(&endpoint);
        let _also = listener.accept().unwrap();
        let _next = next.join().unwrap();
    }

    #[test]
    fn listener_that_lost_every_instance_never_joins_a_pipe_made_in_between() {
        let endpoint = endpoint("rejoin");
        let listener = listen(&endpoint).unwrap();
        drop(listener.waiting.take());
        let security = private_descriptor(&UserSid::current().unwrap()).unwrap();
        let squatter = create(&listener.name, &security, true).unwrap();
        let error = listener.accept().err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
        assert!(error.to_string().contains(&listener.label), "{error}");
        drop(squatter);
        let client = connect_soon(&endpoint);
        assert!(listener.accept().is_ok());
        let _client = client.join().unwrap();
    }

    #[test]
    fn wake_ends_a_waiting_accept_and_keeps_its_instance() {
        let endpoint = endpoint("wake");
        let listener = listen(&endpoint).unwrap();
        let waker = listener.waker();
        let started = Instant::now();
        let wake = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            waker.wake();
        });
        let error = listener.accept().err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(started.elapsed() < Duration::from_secs(2));
        wake.join().unwrap();
        assert_eq!(
            listener.accept().err().unwrap().kind(),
            io::ErrorKind::Interrupted,
            "stays woken"
        );
        assert!(connect(&endpoint).is_ok(), "the waiting instance is kept");
    }

    #[test]
    fn listen_waits_while_a_quitting_pipe_of_our_user_is_busy() {
        let endpoint = endpoint("busy");
        let old = listen(&endpoint).unwrap();
        let client = connect(&endpoint).unwrap();
        let served = old.accept().unwrap();
        drop(old);
        let quit = thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            drop(served);
            drop(client);
        });
        let started = Instant::now();
        let new = listen(&endpoint).unwrap();
        let waited = started.elapsed();
        assert!(waited >= Duration::from_millis(200), "{waited:?}");
        assert!(waited < BUSY_NAME_WAIT, "{waited:?}");
        quit.join().unwrap();
        let client = connect_soon(&endpoint);
        assert!(new.accept().is_ok());
        let _client = client.join().unwrap();
    }

    #[test]
    fn a_client_of_our_own_is_seen_as_our_program() {
        let endpoint = endpoint("peer");
        let listener = listen(&endpoint).unwrap();
        let client = connect_soon(&endpoint);
        let served = listener.accept().unwrap();
        let _client = client.join().unwrap();
        let own = std::env::current_exe().unwrap().canonicalize().unwrap();
        assert_eq!(client_program(&served), Some(own));
        assert_eq!(checker()(&served), Trust::Trusted);
    }

    #[test]
    fn unix_socket_endpoint_is_a_clear_error() {
        let endpoint = Endpoint::UnixPath("C:/t.sock".into());
        let error = connect(&endpoint).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        assert!(listen(&endpoint).is_err());
    }

    #[test]
    fn zero_timeout_is_refused_and_long_ones_stay_finite() {
        assert!(checked(Some(Duration::ZERO)).is_err());
        assert_eq!(checked(None).unwrap(), None);
        assert_eq!(millis(Duration::from_micros(10)), 1);
        assert_eq!(millis(Duration::from_secs(5)), 5000);
        assert_eq!(millis(Duration::MAX), INFINITE - 1);
    }

    #[test]
    fn read_times_out_and_the_stream_stays_usable() {
        use std::io::{Read, Write};
        let endpoint = endpoint("read-timeout");
        let listener = listen(&endpoint).unwrap();
        let mut client = connect(&endpoint).unwrap();
        let mut server = listener.accept().unwrap();
        client
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let started = Instant::now();
        let error = client.read(&mut [0; 8]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() >= Duration::from_millis(150));
        server.write_all(b"hi").unwrap();
        let mut got = [0; 2];
        client.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"hi");
        drop(server);
        assert_eq!(
            client.read(&mut [0; 8]).unwrap(),
            0,
            "closed end reads as EOF"
        );
    }
}
