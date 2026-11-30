//! Portable process ids, how to stop a process, and the OS-neutral steps of reading one.

use serde::{Deserialize, Serialize};

/// The OS's process id: a `u32` on Windows; every Unix pid fits. Shown as the bare number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Pid(pub u32);

impl std::fmt::Display for Pid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}

/// A negative number is no pid.
impl TryFrom<i32> for Pid {
    type Error = std::num::TryFromIntError;

    fn try_from(pid: i32) -> Result<Self, Self::Error> {
        u32::try_from(pid).map(Pid)
    }
}

/// Fails above `i32::MAX`, where a Unix `pid_t` would turn negative (a process group).
impl TryFrom<Pid> for i32 {
    type Error = std::num::TryFromIntError;

    fn try_from(pid: Pid) -> Result<Self, Self::Error> {
        i32::try_from(pid.0)
    }
}

/// How to end a process. macOS sends SIGTERM / SIGKILL; Windows will post WM_CLOSE / call
/// TerminateProcess.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StopMode {
    /// The process may clean up, or ignore the request.
    AskToClose,
    /// Ends it at once, with no chance to clean up.
    Force,
}

/// A polite stop that cannot reach the process (on Windows: it has no window to close); only
/// `StopMode::Force` can end it. Never returned on Unix, where SIGTERM always goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ForceNeeded;

impl std::fmt::Display for ForceNeeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("it has no window to close; stop it with force")
    }
}

impl std::error::Error for ForceNeeded {}

/// Walks from `start` up the parents until `app_of` finds an app: at most `max_depth` processes
/// are asked, and the walk ends at a parent of pid 0 or 1 (`start` itself is always asked).
pub fn walk_to_app<T>(
    start: Pid,
    max_depth: usize,
    app_of: impl Fn(Pid) -> Option<T>,
    parent_of: impl Fn(Pid) -> Option<Pid>,
) -> Option<T> {
    let mut current = start;
    for _ in 0..max_depth {
        if let Some(app) = app_of(current) {
            return Some(app);
        }
        current = parent_of(current).filter(|parent| parent.0 > 1)?;
    }
    None
}

/// The name an app is shown with: its localized name, else its process name (only read when
/// there is no localized name), else its bundle id, else `Process <pid>`. An empty name counts.
pub fn app_label(
    pid: Pid,
    localized: Option<String>,
    process_name: impl FnOnce() -> Option<String>,
    bundle_id: Option<&str>,
) -> String {
    localized
        .or_else(process_name)
        .or_else(|| bundle_id.map(str::to_owned))
        .unwrap_or_else(|| format!("Process {pid}"))
}

/// Arguments stored one after another, each ended by a NUL (`/proc/<pid>/cmdline`, the
/// argument area of macOS's `KERN_PROCARGS2`): empty when there are none. A last argument
/// without its NUL still counts; bytes that are no UTF-8 are replaced.
pub fn nul_separated(bytes: &[u8]) -> Vec<String> {
    let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
    if bytes.is_empty() {
        return Vec::new();
    }
    bytes
        .split(|&byte| byte == 0)
        .map(|arg| String::from_utf8_lossy(arg).into_owned())
        .collect()
}

/// A listening address as text: `*` for the unspecified IPv4 or IPv6 address, else the address.
pub fn listen_address(ip: std::net::IpAddr) -> String {
    if ip.is_unspecified() {
        "*".into()
    } else {
        ip.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nul_separated_arguments_keep_empty_ones_in_the_middle() {
        let args = |bytes: &[u8]| nul_separated(bytes);
        assert_eq!(args(b""), Vec::<String>::new());
        assert_eq!(args(b"\0"), Vec::<String>::new(), "only the end mark");
        assert_eq!(args(b"toolcrab\0mcp\0"), ["toolcrab", "mcp"]);
        assert_eq!(args(b"toolcrab\0mcp"), ["toolcrab", "mcp"], "no last NUL");
        assert_eq!(args(b"a\0\0b\0"), ["a", "", "b"]);
        assert_eq!(args(b"/Apps/T b/x\0"), ["/Apps/T b/x"], "spaces stay");
        assert_eq!(args(b"\xff\0"), ["\u{fffd}"]);
    }

    #[test]
    fn a_pid_shows_as_the_bare_number() {
        for (pid, text) in [
            (0, "0"),
            (1, "1"),
            (i32::MAX as u32, "2147483647"),
            (i32::MAX as u32 + 1, "2147483648"),
            (u32::MAX, "4294967295"),
        ] {
            assert_eq!(Pid(pid).to_string(), text);
            assert_eq!(
                format!("{:>11}", Pid(pid)),
                format!("{text:>11}"),
                "padding"
            );
            assert_eq!(serde_json::to_string(&Pid(pid)).unwrap(), text);
            assert_eq!(serde_json::from_str::<Pid>(text).unwrap(), Pid(pid));
        }
        assert!(serde_json::from_str::<Pid>("-1").is_err());
        assert!(serde_json::from_str::<Pid>("\"1\"").is_err());
    }

    #[test]
    fn pids_convert_to_i32_only_up_to_its_max() {
        assert_eq!(i32::try_from(Pid(0)), Ok(0));
        assert_eq!(i32::try_from(Pid(1)), Ok(1));
        assert_eq!(i32::try_from(Pid(i32::MAX as u32)), Ok(i32::MAX));
        assert!(i32::try_from(Pid(i32::MAX as u32 + 1)).is_err());
        assert!(i32::try_from(Pid(u32::MAX)).is_err());
    }

    #[test]
    fn only_non_negative_i32s_are_pids() {
        assert_eq!(Pid::try_from(0), Ok(Pid(0)));
        assert_eq!(Pid::try_from(1), Ok(Pid(1)));
        assert_eq!(Pid::try_from(i32::MAX), Ok(Pid(i32::MAX as u32)));
        assert!(Pid::try_from(-1).is_err());
        assert!(Pid::try_from(i32::MIN).is_err());
    }

    #[test]
    fn pids_order_by_number() {
        let mut pids = vec![
            Pid(u32::MAX),
            Pid(10),
            Pid(0),
            Pid(i32::MAX as u32 + 1),
            Pid(9),
        ];
        pids.sort();
        assert_eq!(
            pids,
            [
                Pid(0),
                Pid(9),
                Pid(10),
                Pid(i32::MAX as u32 + 1),
                Pid(u32::MAX)
            ]
        );
    }

    /// A process tree as (pid, parent); `apps` are the pids that are apps.
    fn walk(start: u32, depth: usize, tree: &[(u32, u32)], apps: &[u32]) -> (Option<u32>, usize) {
        let asked = std::cell::Cell::new(0);
        let found = walk_to_app(
            Pid(start),
            depth,
            |pid| {
                asked.set(asked.get() + 1);
                apps.contains(&pid.0).then_some(pid.0)
            },
            |pid| {
                tree.iter()
                    .find(|&&(child, _)| child == pid.0)
                    .map(|&(_, parent)| Pid(parent))
            },
        );
        (found, asked.get())
    }

    const CHAIN: &[(u32, u32)] = &[(50, 40), (40, 30), (30, 20), (20, 10), (10, 1)];

    #[test]
    fn the_walk_finds_the_start_or_a_parent() {
        assert_eq!(
            walk(50, 6, CHAIN, &[50, 40]),
            (Some(50), 1),
            "the start itself"
        );
        assert_eq!(walk(50, 6, CHAIN, &[30]), (Some(30), 3), "two parents up");
        assert_eq!(walk(50, 6, CHAIN, &[]), (None, 5), "no app below pid 1");
    }

    #[test]
    fn the_walk_asks_at_most_max_depth_processes() {
        assert_eq!(
            walk(50, 3, CHAIN, &[30]),
            (Some(30), 3),
            "exactly at the limit"
        );
        assert_eq!(walk(50, 2, CHAIN, &[30]), (None, 2), "one too many");
        assert_eq!(walk(50, 1, CHAIN, &[50]), (Some(50), 1));
        assert_eq!(walk(50, 0, CHAIN, &[50]), (None, 0));
    }

    #[test]
    fn the_walk_stops_at_pid_1_and_pid_0() {
        assert_eq!(walk(10, 6, CHAIN, &[1]), (None, 1), "pid 1 is never asked");
        assert_eq!(walk(10, 6, &[(10, 0)], &[0]), (None, 1), "nor pid 0");
        assert_eq!(
            walk(1, 6, CHAIN, &[1]),
            (Some(1), 1),
            "unless it is the start"
        );
        assert_eq!(walk(10, 6, &[], &[]), (None, 1), "no parent");
    }

    #[test]
    fn a_parent_loop_ends_at_the_depth_limit() {
        assert_eq!(walk(7, 6, &[(7, 7)], &[]), (None, 6));
        assert_eq!(walk(7, 6, &[(7, 8), (8, 7)], &[]), (None, 6));
    }

    #[test]
    fn the_label_falls_back_in_order() {
        let pid = Pid(42);
        let label = |localized: Option<&str>, process: Option<&str>, bundle: Option<&str>| {
            app_label(
                pid,
                localized.map(str::to_owned),
                || process.map(str::to_owned),
                bundle,
            )
        };
        assert_eq!(label(Some("Safari"), Some("proc"), Some("com.x")), "Safari");
        assert_eq!(label(None, Some("proc"), Some("com.x")), "proc");
        assert_eq!(label(None, None, Some("com.x")), "com.x");
        assert_eq!(label(None, None, None), "Process 42");
        assert_eq!(
            label(Some(""), Some("proc"), Some("com.x")),
            "",
            "an empty name counts"
        );
        assert_eq!(label(None, Some(""), Some("com.x")), "");
        assert_eq!(label(None, None, Some("")), "");
        assert_eq!(
            app_label(Pid(u32::MAX), None, || None, None),
            "Process 4294967295"
        );
    }

    #[test]
    fn the_process_name_is_read_only_without_a_localized_name() {
        let read = std::cell::Cell::new(0);
        let process = || {
            read.set(read.get() + 1);
            Some("proc".to_string())
        };
        assert_eq!(app_label(Pid(1), Some("App".into()), process, None), "App");
        assert_eq!(read.get(), 0);
        assert_eq!(app_label(Pid(1), None, process, None), "proc");
        assert_eq!(read.get(), 1);
    }

    #[test]
    fn any_address_shows_as_a_star() {
        use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
        assert_eq!(listen_address(IpAddr::V4(Ipv4Addr::UNSPECIFIED)), "*");
        assert_eq!(listen_address(IpAddr::V6(Ipv6Addr::UNSPECIFIED)), "*");
        assert_eq!(listen_address(IpAddr::V4(Ipv4Addr::LOCALHOST)), "127.0.0.1");
        assert_eq!(listen_address(IpAddr::V6(Ipv6Addr::LOCALHOST)), "::1");
        assert_eq!(
            listen_address("192.168.1.20".parse().unwrap()),
            "192.168.1.20"
        );
        assert_eq!(
            listen_address("255.255.255.255".parse().unwrap()),
            "255.255.255.255"
        );
        assert_eq!(listen_address("fe80::1:2".parse().unwrap()), "fe80::1:2");
        assert_eq!(
            listen_address("2001:db8::ff00:42:8329".parse().unwrap()),
            "2001:db8::ff00:42:8329"
        );
    }

    #[test]
    fn a_mapped_ipv4_address_stays_ipv6() {
        assert_eq!(
            listen_address("::ffff:127.0.0.1".parse().unwrap()),
            "::ffff:127.0.0.1"
        );
        assert_eq!(
            listen_address("::ffff:0.0.0.0".parse().unwrap()),
            "::ffff:0.0.0.0",
            "not *"
        );
    }
}
