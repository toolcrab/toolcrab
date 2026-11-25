//! The byte stream under the protocol: where the app listens and how a client reaches it.

#[cfg(any(unix, windows, test))]
use std::ffi::OsStr;
use std::fmt;
use std::io;
#[cfg(any(unix, windows, test))]
use std::path::Path;
use std::path::PathBuf;

/// Where the app listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    /// A Unix domain socket file.
    UnixPath(PathBuf),
    /// A Windows named pipe, such as `\\.\pipe\toolcrab`.
    Pipe(String),
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Endpoint::UnixPath(path) => write!(f, "{}", path.display()),
            Endpoint::Pipe(name) => f.write_str(name),
        }
    }
}

impl Endpoint {
    /// The named pipe `\\.\pipe\<name>-<user SID>`: one per user, as a socket in the user's
    /// own folder is. Fails where there are no named pipes.
    pub fn user_pipe(name: &str) -> io::Result<Endpoint> {
        Ok(Endpoint::Pipe(format!(r"\\.\pipe\{name}-{}", user_id()?)))
    }
}

/// How the server treats a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Trust {
    /// Each request is taken as the caller it claims to be.
    Trusted,
    /// Each request counts as an unnamed agent, whatever it claims.
    #[cfg_attr(not(any(unix, windows)), allow(dead_code))]
    Untrusted,
    /// Closed without an answer.
    Close,
}

/// The process at the other end of a connection; `None` where a fact could not be read.
#[cfg(any(unix, windows, test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Peer {
    pub(crate) uid: Option<u32>,
    /// Its program file, canonicalized.
    pub(crate) program: Option<PathBuf>,
}

/// Another user is closed out; our own program (`own_program`, canonicalized) is trusted, and
/// with `debug` so is a program of the same file name; anything else or unknown is not.
#[cfg(any(unix, windows, test))]
pub(crate) fn judge(peer: &Peer, own_uid: u32, own_program: Option<&Path>, debug: bool) -> Trust {
    match peer.uid {
        Some(uid) if uid != own_uid => return Trust::Close,
        Some(_) => {}
        None => return Trust::Untrusted,
    }
    let (Some(theirs), Some(ours)) = (peer.program.as_deref(), own_program) else {
        return Trust::Untrusted;
    };
    let same_name = match (theirs.file_name(), ours.file_name()) {
        (Some(theirs), Some(ours)) => same(theirs, ours),
        _ => false,
    };
    if same(theirs.as_os_str(), ours.as_os_str()) || (debug && same_name) {
        Trust::Trusted
    } else {
        Trust::Untrusted
    }
}

/// Whether two paths or file names are the same; on Windows letter case does not count.
#[cfg(any(unix, windows, test))]
fn same(a: &OsStr, b: &OsStr) -> bool {
    match (cfg!(windows), a.to_str(), b.to_str()) {
        (true, Some(a), Some(b)) => a.to_lowercase() == b.to_lowercase(),
        _ => a == b,
    }
}

#[cfg(not(windows))]
fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "named pipes are not available on this system",
    )
}

#[cfg(unix)]
pub(crate) use unix::*;

#[cfg(windows)]
mod pipe;
#[cfg(windows)]
pub(crate) use pipe::*;

#[cfg(not(any(unix, windows)))]
pub(crate) use none::*;

#[cfg(unix)]
mod unix {
    use std::fs;
    use std::io;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;

    use anyhow::{Context, Result};

    use super::{Endpoint, Peer, Trust, judge, unsupported};
    use crate::server::AlreadyRunning;

    pub(crate) use std::os::unix::net::UnixStream as Stream;

    pub(crate) struct Listener(UnixListener, Endpoint);

    impl Listener {
        pub(crate) fn accept(&self) -> io::Result<Stream> {
            self.0.accept().map(|(stream, _)| stream)
        }

        pub(crate) fn waker(&self) -> Waker {
            Waker(self.1.clone())
        }
    }

    /// Wakes a blocked `accept` with one connection of our own.
    pub(crate) struct Waker(Endpoint);

    impl Waker {
        pub(crate) fn wake(&self) {
            let _ = connect(&self.0);
        }
    }

    pub(crate) fn connect(endpoint: &Endpoint) -> io::Result<Stream> {
        match endpoint {
            Endpoint::UnixPath(path) => Stream::connect(path),
            Endpoint::Pipe(_) => Err(unsupported()),
        }
    }

    /// Listens on a socket file (mode 0600), creating its directory. A file left by a crashed
    /// run is replaced; if a live instance answers on it, the error is an `AlreadyRunning`.
    pub(crate) fn listen(endpoint: &Endpoint) -> Result<Listener> {
        let path = match endpoint {
            Endpoint::UnixPath(path) => path,
            Endpoint::Pipe(_) => return Err(unsupported().into()),
        };
        if path.exists() {
            if Stream::connect(path).is_ok() {
                return Err(AlreadyRunning.into());
            }
            fs::remove_file(path)
                .with_context(|| format!("cannot remove stale socket {}", path.display()))?;
        }
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        }
        let listener = UnixListener::bind(path)
            .with_context(|| format!("cannot listen on {}", path.display()))?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .with_context(|| format!("cannot restrict {}", path.display()))?;
        Ok(Listener(listener, endpoint.clone()))
    }

    /// Removes what `listen` left behind, once the listener is gone.
    pub(crate) fn remove(endpoint: &Endpoint) {
        if let Endpoint::UnixPath(path) = endpoint {
            let _ = fs::remove_file(path);
        }
    }

    pub(super) fn user_id() -> io::Result<String> {
        Err(unsupported())
    }

    /// Judges each connection's peer against our user and program, both read now.
    pub(crate) fn checker() -> impl Fn(&Stream) -> Trust + Send + Sync + 'static {
        // SAFETY: `geteuid` has no preconditions and cannot fail.
        let uid = unsafe { libc::geteuid() };
        let program = own_program();
        move |stream| {
            judge(
                &peer(stream),
                uid,
                program.as_deref(),
                cfg!(debug_assertions),
            )
        }
    }

    /// Our program, read as a peer's is (`program_of`), else from `current_exe`.
    fn own_program() -> Option<PathBuf> {
        libc::pid_t::try_from(std::process::id())
            .ok()
            .and_then(program_of)
            .or_else(|| std::env::current_exe().ok())
            .and_then(|path| fs::canonicalize(path).ok())
    }

    /// The user and the program of the process at the other end of `stream`.
    fn peer(stream: &Stream) -> Peer {
        let (uid, pid) = credentials(stream);
        let program = pid
            .filter(|pid| *pid > 0)
            .and_then(program_of)
            .and_then(|path| fs::canonicalize(path).ok());
        Peer { uid, program }
    }

    /// The peer's effective user id and process id.
    #[cfg(target_os = "macos")]
    fn credentials(stream: &Stream) -> (Option<u32>, Option<libc::pid_t>) {
        let fd = stream.as_raw_fd();
        let (mut uid, mut gid) = (0, 0);
        // SAFETY: both out-pointers are valid for writes.
        let uid = (unsafe { libc::getpeereid(fd, &mut uid, &mut gid) } == 0).then_some(uid);
        let mut pid: libc::pid_t = 0;
        let mut len = size_of::<libc::pid_t>() as libc::socklen_t;
        // SAFETY: `pid` is writable for `len` bytes.
        let got_pid = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_LOCAL,
                libc::LOCAL_PEERPID,
                (&raw mut pid).cast(),
                &mut len,
            )
        } == 0;
        (uid, got_pid.then_some(pid))
    }

    /// The peer's effective user id and process id, as of its `connect`.
    #[cfg(target_os = "linux")]
    fn credentials(stream: &Stream) -> (Option<u32>, Option<libc::pid_t>) {
        let mut cred = libc::ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        };
        let mut len = size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: `cred` is writable for `len` bytes.
        let ok = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&raw mut cred).cast(),
                &mut len,
            )
        } == 0;
        if ok {
            (Some(cred.uid), Some(cred.pid))
        } else {
            (None, None)
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    fn credentials(_: &Stream) -> (Option<u32>, Option<libc::pid_t>) {
        (None, None)
    }

    #[cfg(target_os = "macos")]
    fn program_of(pid: libc::pid_t) -> Option<PathBuf> {
        use std::os::unix::ffi::OsStrExt;
        let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: the buffer is writable for its length.
        let length =
            unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
        let length = usize::try_from(length).ok().filter(|length| *length > 0)?;
        Some(std::ffi::OsStr::from_bytes(&buffer[..length]).into())
    }

    #[cfg(target_os = "linux")]
    fn program_of(pid: libc::pid_t) -> Option<PathBuf> {
        fs::read_link(format!("/proc/{pid}/exe")).ok()
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    fn program_of(_: libc::pid_t) -> Option<PathBuf> {
        None
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_connection_of_our_own_is_seen_as_us() {
            let dir = crate::test_dir("peer");
            let endpoint = Endpoint::UnixPath(dir.join("t.sock"));
            let listener = listen(&endpoint).unwrap();
            let _client = connect(&endpoint).unwrap();
            let accepted = listener.accept().unwrap();
            let (uid, pid) = credentials(&accepted);
            // SAFETY: `geteuid` has no preconditions and cannot fail.
            assert_eq!(uid, Some(unsafe { libc::geteuid() }));
            assert_eq!(pid, libc::pid_t::try_from(std::process::id()).ok());
            let own = own_program();
            assert!(own.is_some());
            assert_eq!(peer(&accepted).program, own);
            assert_eq!(checker()(&accepted), Trust::Trusted);
        }
    }
}

/// Stand-ins where no transport exists yet: every call fails, so no value is ever made.
#[cfg(not(any(unix, windows)))]
mod none {
    use std::io;
    use std::time::Duration;

    use anyhow::Result;

    use super::{Endpoint, Trust, unsupported};

    pub(crate) enum Stream {}

    impl Stream {
        pub(crate) fn try_clone(&self) -> io::Result<Stream> {
            match *self {}
        }

        pub(crate) fn set_read_timeout(&self, _: Option<Duration>) -> io::Result<()> {
            match *self {}
        }

        pub(crate) fn set_write_timeout(&self, _: Option<Duration>) -> io::Result<()> {
            match *self {}
        }
    }

    impl io::Read for Stream {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            match *self {}
        }
    }

    impl io::Write for Stream {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            match *self {}
        }

        fn flush(&mut self) -> io::Result<()> {
            match *self {}
        }
    }

    pub(crate) enum Listener {}

    impl Listener {
        pub(crate) fn accept(&self) -> io::Result<Stream> {
            match *self {}
        }

        pub(crate) fn waker(&self) -> Waker {
            match *self {}
        }
    }

    pub(crate) enum Waker {}

    impl Waker {
        pub(crate) fn wake(&self) {
            match *self {}
        }
    }

    pub(crate) fn connect(_: &Endpoint) -> io::Result<Stream> {
        Err(unsupported())
    }

    pub(crate) fn listen(_: &Endpoint) -> Result<Listener> {
        Err(unsupported().into())
    }

    pub(crate) fn remove(_: &Endpoint) {}

    pub(super) fn user_id() -> io::Result<String> {
        Err(unsupported())
    }

    pub(crate) fn checker() -> impl Fn(&Stream) -> Trust + Send + Sync + 'static {
        |_| Trust::Trusted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(uid: u32, program: &str) -> Peer {
        Peer {
            uid: Some(uid),
            program: Some(PathBuf::from(program)),
        }
    }

    const OURS: &str = "/opt/toolcrab/bin/toolcrab";

    fn verdict(peer: &Peer, debug: bool) -> Trust {
        judge(peer, 501, Some(Path::new(OURS)), debug)
    }

    #[test]
    fn our_own_program_is_trusted() {
        for debug in [false, true] {
            assert_eq!(verdict(&facts(501, OURS), debug), Trust::Trusted);
        }
    }

    #[test]
    fn another_program_is_not_trusted() {
        for debug in [false, true] {
            assert_eq!(
                verdict(&facts(501, "/usr/bin/python3"), debug),
                Trust::Untrusted
            );
        }
    }

    #[test]
    fn a_program_of_our_file_name_elsewhere_is_trusted_only_in_debug() {
        let dev = facts(501, "/Applications/Toolcrab.app/Contents/MacOS/toolcrab");
        assert_eq!(verdict(&dev, false), Trust::Untrusted);
        assert_eq!(verdict(&dev, true), Trust::Trusted);
    }

    #[test]
    fn another_user_is_closed_out_even_with_our_program() {
        for debug in [false, true] {
            assert_eq!(verdict(&facts(0, OURS), debug), Trust::Close);
            assert_eq!(verdict(&facts(502, "/usr/bin/nc"), debug), Trust::Close);
        }
    }

    #[test]
    fn unknown_facts_are_not_trusted_and_not_closed() {
        let no_program = Peer {
            uid: Some(501),
            program: None,
        };
        let no_user = Peer {
            uid: None,
            program: Some(OURS.into()),
        };
        for debug in [false, true] {
            assert_eq!(verdict(&no_program, debug), Trust::Untrusted);
            assert_eq!(verdict(&no_user, debug), Trust::Untrusted);
            assert_eq!(judge(&facts(501, OURS), 501, None, debug), Trust::Untrusted);
        }
    }

    #[test]
    fn letter_case_counts_everywhere_but_windows() {
        let ours = Path::new(r"\\?\C:\Program Files\Toolcrab\toolcrab.exe");
        let upper = facts(501, r"\\?\c:\PROGRAM FILES\TOOLCRAB\TOOLCRAB.EXE");
        let renamed = facts(501, r"\\?\D:\dev\TOOLCRAB.EXE");
        let expected = if cfg!(windows) {
            Trust::Trusted
        } else {
            Trust::Untrusted
        };
        assert_eq!(judge(&upper, 501, Some(ours), false), expected);
        assert_eq!(judge(&renamed, 501, Some(ours), true), expected);
        assert_eq!(judge(&renamed, 501, Some(ours), false), Trust::Untrusted);
    }
}
