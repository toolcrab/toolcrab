//! The processes from a Toolhelp snapshot, each read through a query-only handle (times,
//! working set, exe, owner by the token's user SID, else by the logon session); the listening
//! ports from the TCP owner tables; a stop as `WM_CLOSE` to the process's windows or
//! `TerminateProcess`. The rules live in [`super::process_table`].

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use ::windows::Wdk::System::Threading::{NtQueryInformationProcess, ProcessCommandLineInformation};
use ::windows::Win32::Foundation::{
    ERROR_INSUFFICIENT_BUFFER, FILETIME, HANDLE, HWND, LPARAM, NO_ERROR, STILL_ACTIVE,
    UNICODE_STRING, WPARAM,
};
use ::windows::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID, MIB_TCPROW_OWNER_PID,
    MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
};
use ::windows::Win32::Networking::WinSock::{ADDRESS_FAMILY, AF_INET, AF_INET6};
use ::windows::Win32::Security::{
    EqualSid, GetTokenInformation, PSID, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use ::windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use ::windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use ::windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use ::windows::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, GetProcessTimes, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, TerminateProcess,
};
use ::windows::Win32::UI::WindowsAndMessaging::{
    GW_OWNER, GetWindow, IsWindowVisible, PostMessageW, WM_CLOSE,
};
use ::windows::core::Owned;
use anyhow::Result;

use super::apps;
use super::process_table::{self as table, TokenOwner, TopWindow};
use crate::{ListeningPort, Pid, ProcessSample, StopMode};

/// How long the listener table read by [`user_processes`] serves its pass's per-process asks.
const PORTS_FRESH: Duration = Duration::from_millis(500);

/// The ports of the pids [`user_processes`] last listed and when it read them, each handed out
/// once.
type PassPorts = Option<(Instant, HashMap<Pid, Vec<ListeningPort>>)>;
static PASS_PORTS: Mutex<PassPorts> = Mutex::new(None);

/// One process as the snapshot names it.
struct Entry {
    pid: u32,
    ppid: u32,
    name: String,
}

/// Every process in a Toolhelp snapshot; empty when no snapshot can be taken.
fn entries() -> Vec<Entry> {
    // SAFETY: plain values; `Owned` closes the snapshot.
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return Vec::new();
    };
    // SAFETY: the handle is this call's and is closed once.
    let snapshot = unsafe { Owned::new(snapshot) };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let critical = crate::os_words().session_critical;
    let mut entries = Vec::new();
    // SAFETY: `entry` is a live struct with its size set; the call fills it.
    let mut found = unsafe { Process32FirstW(*snapshot, &raw mut entry) };
    while found.is_ok() {
        entries.push(Entry {
            pid: entry.th32ProcessID,
            ppid: entry.th32ParentProcessID,
            name: table::critical_spelling(table::wide_name(&entry.szExeFile), critical),
        });
        // SAFETY: as above.
        found = unsafe { Process32NextW(*snapshot, &raw mut entry) };
    }
    entries
}

/// Each process's parent pid, from one snapshot (empty when none can be taken).
pub(crate) fn parent_pids() -> HashMap<u32, u32> {
    entries()
        .into_iter()
        .map(|entry| (entry.pid, entry.ppid))
        .collect()
}

/// `listed` each with a query handle (`None` when it cannot be opened), then checked against a
/// second snapshot taken while the handles pin their pids: a pid reused between the first
/// snapshot and the open is no longer listed with the same parent and name.
fn opened(listed: Vec<Entry>) -> Vec<(Entry, Option<Owned<HANDLE>>)> {
    let opened: Vec<(Entry, Option<Owned<HANDLE>>)> = listed
        .into_iter()
        .map(|entry| {
            // SAFETY: plain values.
            let process =
                unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, entry.pid) };
            // SAFETY: the handle is this call's and is closed once.
            let process = process.ok().map(|process| unsafe { Owned::new(process) });
            (entry, process)
        })
        .collect();
    if opened.iter().all(|(_, process)| process.is_none()) {
        return opened;
    }
    let after: HashMap<u32, Entry> = entries().into_iter().map(|now| (now.pid, now)).collect();
    opened
        .into_iter()
        .filter(|(entry, process)| {
            process.is_none()
                || table::still_listed(
                    (entry.ppid, &entry.name),
                    after
                        .get(&entry.pid)
                        .map(|now| (now.ppid, now.name.as_str())),
                )
        })
        .collect()
}

/// `entry` read through its query handle; the short record (no owner, times, memory or path)
/// without one, `None` once it has exited. Path, CPU and memory only for the current user's.
fn sample(entry: Entry, process: Option<Owned<HANDLE>>) -> Option<ProcessSample> {
    let short = ProcessSample {
        pid: Pid(entry.pid),
        ppid: Pid(entry.ppid),
        uid: table::OTHER_UID,
        name: entry.name,
        path: None,
        started_us: 0,
        cpu_ns: None,
        resident: 0,
    };
    let Some(process) = process else {
        return Some(short);
    };
    if !running(*process) {
        return None;
    }
    let times = times(*process);
    let ours = owned_by_us(entry.pid, *process);
    Some(ProcessSample {
        uid: table::uid_of(ours),
        path: ours.then(|| apps::image_path(*process)).flatten(),
        started_us: times.map_or(0, |(created, _)| table::started_us(created)),
        cpu_ns: times.filter(|_| ours).map(|(_, cpu)| cpu),
        resident: if ours { working_set(*process) } else { 0 },
        ..short
    })
}

/// False once the process has exited (its object lives on while a handle is open).
pub(super) fn running(process: HANDLE) -> bool {
    let mut code = 0u32;
    // SAFETY: the code pointer is to a live local.
    let asked = unsafe { GetExitCodeProcess(process, &raw mut code) };
    asked.is_err() || code == STILL_ACTIVE.0 as u32
}

/// The creation time in FILETIME ticks and the CPU time in nanoseconds.
fn times(process: HANDLE) -> Option<(u64, u64)> {
    let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: four live locals to fill.
    unsafe {
        GetProcessTimes(
            process,
            &raw mut created,
            &raw mut exited,
            &raw mut kernel,
            &raw mut user,
        )
    }
    .ok()?;
    let ticks = |time: FILETIME| table::filetime_ticks(time.dwLowDateTime, time.dwHighDateTime);
    Some((ticks(created), table::cpu_ns(ticks(kernel), ticks(user))))
}

/// The working set in bytes; 0 when it cannot be read.
fn working_set(process: HANDLE) -> u64 {
    let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: size,
        ..Default::default()
    };
    // SAFETY: `counters` is a live struct of `size` bytes.
    let read = unsafe { K32GetProcessMemoryInfo(process, &raw mut counters, size) }.as_bool();
    if read {
        counters.WorkingSetSize as u64
    } else {
        0
    }
}

/// The `TOKEN_USER` of `process`'s token, in a buffer aligned for it.
fn token_user(process: HANDLE) -> Option<Vec<u64>> {
    let mut token = HANDLE::default();
    // SAFETY: the token pointer is to a live local.
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &raw mut token) }.ok()?;
    // SAFETY: the token is this call's and is closed once.
    let token = unsafe { Owned::new(token) };
    let mut len = 0u32;
    // SAFETY: no buffer: the call only writes the size it needs.
    let _ = unsafe { GetTokenInformation(*token, TokenUser, None, 0, &raw mut len) };
    if (len as usize) < size_of::<TOKEN_USER>() {
        return None;
    }
    let mut buffer = vec![0u64; (len as usize).div_ceil(8)];
    // SAFETY: the buffer holds at least `len` bytes; the call writes at most that.
    unsafe {
        GetTokenInformation(
            *token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            len,
            &raw mut len,
        )
    }
    .ok()?;
    Some(buffer)
}

/// The user SID in a buffer from [`token_user`]; it points into the buffer.
fn user_sid(buffer: &[u64]) -> PSID {
    // SAFETY: `token_user` filled the 8-aligned buffer with a `TOKEN_USER`, which fits.
    unsafe { (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid }
}

/// Whether the current user owns `pid`, whose query handle is `process`.
fn owned_by_us(pid: u32, process: HANDLE) -> bool {
    static OUR_SESSION: OnceLock<Option<u32>> = OnceLock::new();
    let token = token_owner(process);
    if token != TokenOwner::Unreadable {
        return table::owned_by_us(token, None, None);
    }
    let ours = *OUR_SESSION.get_or_init(|| session_of(std::process::id()));
    table::owned_by_us(token, session_of(pid), ours)
}

/// The owner `process`'s token names; `Other` when ours cannot be read.
fn token_owner(process: HANDLE) -> TokenOwner {
    static OURS: OnceLock<Option<Vec<u64>>> = OnceLock::new();
    // SAFETY: the pseudo handle of this process needs no closing.
    let Some(ours) = OURS.get_or_init(|| token_user(unsafe { GetCurrentProcess() })) else {
        return TokenOwner::Other;
    };
    let Some(theirs) = token_user(process) else {
        return TokenOwner::Unreadable;
    };
    // SAFETY: both SIDs point into live buffers.
    if unsafe { EqualSid(user_sid(ours), user_sid(&theirs)) }.is_ok() {
        TokenOwner::Ours
    } else {
        TokenOwner::Other
    }
}

/// The logon session `pid` runs in.
fn session_of(pid: u32) -> Option<u32> {
    let mut session = 0u32;
    // SAFETY: the session pointer is to a live local.
    unsafe { ProcessIdToSessionId(pid, &raw mut session) }.ok()?;
    Some(session)
}

/// Also reads the listener table once for the listed pids' [`listening_ports`] asks.
pub(crate) fn user_processes() -> Vec<ProcessSample> {
    let listed: Vec<ProcessSample> = opened(entries())
        .into_iter()
        .filter_map(|(entry, process)| sample(entry, process))
        .filter(|process| process.uid == table::OUR_UID)
        .collect();
    let ports = table::ports_by_pid(listed.iter().map(|process| process.pid), every_listener());
    *pass_ports() = Some((Instant::now(), ports));
    listed
}

pub(crate) fn process(pid: Pid) -> Option<ProcessSample> {
    let entry = entries().into_iter().find(|entry| entry.pid == pid.0)?;
    let (entry, process) = opened(vec![entry]).pop()?;
    sample(entry, process)
}

/// The command line of `pid` (`ProcessCommandLineInformation`, Windows 8.1 and later) split as
/// `CommandLineToArgvW` splits it; only for this user's processes.
pub(crate) fn process_args(pid: Pid) -> Option<Vec<String>> {
    // SAFETY: plain values; `Owned` closes the handle.
    let process =
        unsafe { Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid.0).ok()?) };
    if !owned_by_us(pid.0, *process) {
        return None;
    }
    let mut needed = 0u32;
    // SAFETY: a null buffer of length 0 asks for the size only.
    let _ = unsafe {
        NtQueryInformationProcess(
            *process,
            ProcessCommandLineInformation,
            std::ptr::null_mut(),
            0,
            &raw mut needed,
        )
    };
    if (needed as usize) < size_of::<UNICODE_STRING>() {
        return None;
    }
    // u64 words keep the `UNICODE_STRING` at its head aligned.
    let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
    // SAFETY: `buffer` is writable for `needed` bytes.
    let status = unsafe {
        NtQueryInformationProcess(
            *process,
            ProcessCommandLineInformation,
            buffer.as_mut_ptr().cast(),
            needed,
            &raw mut needed,
        )
    };
    if status.is_err() {
        return None;
    }
    // SAFETY: on success the buffer starts with a `UNICODE_STRING` whose text lies inside it.
    let line = unsafe {
        let text = &*buffer.as_ptr().cast::<UNICODE_STRING>();
        if text.Buffer.is_null() {
            return Some(Vec::new());
        }
        std::slice::from_raw_parts(text.Buffer.0, usize::from(text.Length) / 2)
    };
    let command = super::run_key::parse_command_line(&String::from_utf16_lossy(line));
    let program = command.program.to_string_lossy().into_owned();
    Some(std::iter::once(program).chain(command.args).collect())
}

/// The first ask per pid within [`PORTS_FRESH`] of [`user_processes`] takes that pass's table; any
/// other reads the system, so a re-check before a stop sees the sockets as they are now.
pub(crate) fn listening_ports(pid: Pid) -> Vec<ListeningPort> {
    let from_pass = pass_ports()
        .as_mut()
        .filter(|(at, _)| at.elapsed() < PORTS_FRESH)
        .and_then(|(_, ports)| ports.remove(&pid));
    from_pass.unwrap_or_else(|| {
        every_listener()
            .into_iter()
            .filter(|port| port.pid == pid)
            .collect()
    })
}

fn pass_ports() -> std::sync::MutexGuard<'static, PassPorts> {
    PASS_PORTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Every listening TCP socket on the machine, IPv4 then IPv6.
fn every_listener() -> Vec<ListeningPort> {
    let v4 = listeners::<MIB_TCPROW_OWNER_PID>(
        AF_INET,
        std::mem::offset_of!(MIB_TCPTABLE_OWNER_PID, table),
        |row| table::tcp4_listener(row.dwLocalAddr, row.dwLocalPort, row.dwOwningPid),
    );
    let v6 = listeners::<MIB_TCP6ROW_OWNER_PID>(
        AF_INET6,
        std::mem::offset_of!(MIB_TCP6TABLE_OWNER_PID, table),
        |row| table::tcp6_listener(row.ucLocalAddr, row.dwLocalPort, row.dwOwningPid),
    );
    v4.into_iter().chain(v6).collect()
}

/// The rows of the listener table of `family`: a count, then rows of `R` from byte `offset`.
fn listeners<R: Copy>(
    family: ADDRESS_FAMILY,
    offset: usize,
    port: impl Fn(&R) -> ListeningPort,
) -> Vec<ListeningPort> {
    let Some((buffer, size)) = tcp_table(family) else {
        return Vec::new();
    };
    if size < offset {
        return Vec::new();
    }
    // SAFETY: the table starts with its u32 row count, in the 8-aligned buffer.
    let count = unsafe { buffer.as_ptr().cast::<u32>().read() } as usize;
    let count = count.min((size - offset) / size_of::<R>());
    // SAFETY: `count` rows of `R` (4-aligned) lie inside the bytes the call wrote.
    let rows = unsafe {
        std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>().add(offset).cast::<R>(), count)
    };
    rows.iter().map(port).collect()
}

/// The listener table of `family` and its size in bytes.
fn tcp_table(family: ADDRESS_FAMILY) -> Option<(Vec<u64>, usize)> {
    let mut buffer: Vec<u64> = Vec::new();
    let mut size = 0u32;
    for _ in 0..4 {
        let pointer = (!buffer.is_empty()).then(|| buffer.as_mut_ptr().cast());
        // SAFETY: `size` is the buffer's length in bytes (0 without one); the call writes at
        // most that, or the size it needs.
        let code = unsafe {
            GetExtendedTcpTable(
                pointer,
                &raw mut size,
                false,
                u32::from(family.0),
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if code == NO_ERROR.0 && !buffer.is_empty() {
            return Some((buffer, size as usize));
        }
        if code != ERROR_INSUFFICIENT_BUFFER.0 && code != NO_ERROR.0 {
            return None;
        }
        buffer = vec![0u64; (size as usize).div_ceil(8).max(1)];
        size = (buffer.len() * 8) as u32;
    }
    None
}

/// [`StopMode::AskToClose`] posts `WM_CLOSE` to the process's windows; [`StopMode::Force`]
/// terminates it.
pub(crate) fn stop(pid: Pid, mode: StopMode) -> Result<()> {
    table::check_stoppable(pid)?;
    match mode {
        StopMode::Force => {
            // SAFETY: plain values.
            let process = unsafe { OpenProcess(PROCESS_TERMINATE, false, pid.0) }?;
            // SAFETY: the handle is this call's and is closed once.
            let process = unsafe { Owned::new(process) };
            // SAFETY: a live handle with the right to terminate.
            unsafe { TerminateProcess(*process, 1) }?;
        }
        StopMode::AskToClose => {
            let windows: Vec<TopWindow<HWND>> = apps::top_level_windows()
                .into_iter()
                .map(|window| TopWindow {
                    window,
                    pid: Pid(apps::window_pid(window)),
                    // SAFETY: each call takes a window handle, which may be gone (then no).
                    visible: unsafe { IsWindowVisible(window) }.as_bool(),
                    // SAFETY: as above.
                    owned: unsafe { GetWindow(window, GW_OWNER) }.is_ok(),
                })
                .collect();
            for window in table::windows_to_close(pid, &windows)? {
                // SAFETY: plain values; a window that is gone makes the call fail.
                unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) }?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn our_own_command_line_reads_as_our_arguments() {
        let args = process_args(Pid(std::process::id())).expect("own command line");
        assert_eq!(args[1..], std::env::args().skip(1).collect::<Vec<_>>()[..]);
        assert_eq!(process_args(Pid(4)), None, "the System process is not ours");
        assert_eq!(process_args(Pid(u32::MAX)), None, "no such pid");
    }

    #[test]
    fn our_process_its_ports_and_a_child_we_force_stop() {
        let own = Pid(std::process::id());
        let ours = process(own).unwrap();
        assert_eq!((ours.pid, ours.uid), (own, crate::current_uid()));
        assert!(
            ours.path
                .as_deref()
                .is_some_and(|path| path.ends_with(".exe"))
        );
        assert!(ours.resident > 0 && ours.cpu_ns.is_some());
        let now_us = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_micros() as i64;
        assert!(ours.started_us > 0 && ours.started_us <= now_us + 1_000_000);
        assert_eq!(process(own).unwrap().started_us, ours.started_us, "stable");

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let has_port = |ports: Vec<ListeningPort>| {
            ports
                .iter()
                .any(|listening| listening.port == port && listening.address == "127.0.0.1")
        };
        assert!(has_port(listening_ports(own)), "read from the system");
        user_processes();
        assert!(has_port(listening_ports(own)), "from the pass's table");
        drop(listener);
        assert!(
            !has_port(listening_ports(own)),
            "a second ask reads the system"
        );

        // SAFETY: the pseudo handle of this process needs no closing.
        let token = token_owner(unsafe { GetCurrentProcess() });
        assert_eq!(token, TokenOwner::Ours);
        let our_session = session_of(own.0);
        assert!(our_session.is_some());
        assert_eq!(
            session_of(4),
            Some(0),
            "System runs in the services' session"
        );
        assert_eq!(session_of(u32::MAX - 2), None, "no such pid");

        let system = process(Pid(4)).unwrap();
        assert_eq!(system.uid, table::OTHER_UID);
        assert_eq!(system.path, None);
        assert!(process(Pid(u32::MAX - 2)).is_none());

        let mut child = std::process::Command::new("ping.exe")
            .args(["-n", "60", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let child_pid = Pid(child.id());
        let child_session = session_of(child_pid.0);
        let listed = user_processes();
        let found = listed
            .iter()
            .find(|process| process.pid == child_pid)
            .cloned();
        let stopped = stop(child_pid, StopMode::Force);
        let status = child.wait().unwrap();
        stopped.unwrap();
        assert_eq!(status.code(), Some(1), "TerminateProcess's exit code");
        assert_eq!(child_session, our_session, "a child runs in our session");
        let found = found.expect("the child is listed");
        assert_eq!(found.ppid, own);
        assert!(
            found.name.eq_ignore_ascii_case("ping.exe"),
            "{}",
            found.name
        );
        assert!(listed.iter().all(|process| process.uid == table::OUR_UID));
        assert!(
            process(child_pid).is_none(),
            "ended, though `child` holds it"
        );
        for pid in [0, 4] {
            for mode in [StopMode::AskToClose, StopMode::Force] {
                assert!(stop(Pid(pid), mode).is_err());
            }
        }
    }
}
