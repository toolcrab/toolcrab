//! Win32's process data as the portable types: times in FILETIME units, Toolhelp's wide exe
//! names, the rows of the TCP listener tables, the owner as a user id, which windows a polite
//! stop closes, and the pids never stopped.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use anyhow::{Result, bail};

use crate::{ForceNeeded, ListeningPort, Pid, listen_address};

/// Windows has no numeric user id: the current user's processes get `OUR_UID`, which
/// `current_uid` returns, and every other or unknown owner gets `OTHER_UID`.
pub const OUR_UID: u32 = 1;
pub const OTHER_UID: u32 = u32::MAX;

/// FILETIME ticks (100 ns) from 1601-01-01 to 1970-01-01.
pub const UNIX_EPOCH_TICKS: i128 = 116_444_736_000_000_000;

/// The user id of a process the current user owns (`ours`) or not.
pub fn uid_of(ours: bool) -> u32 {
    if ours { OUR_UID } else { OTHER_UID }
}

/// The owner a process's token names, as far as we may read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenOwner {
    Ours,
    Other,
    /// The token is closed to us, as an elevated process's is to a non-elevated app.
    Unreadable,
}

/// Whether the current user owns a process: by its token, else by its logon session (`None`
/// when unknown): ours when it runs in our own session, never session 0 (the services').
pub fn owned_by_us(token: TokenOwner, session: Option<u32>, our_session: Option<u32>) -> bool {
    match token {
        TokenOwner::Ours => true,
        TokenOwner::Other => false,
        TokenOwner::Unreadable => {
            our_session.is_some_and(|ours| ours != 0 && session == Some(ours))
        }
    }
}

/// A FILETIME's two halves as one count of 100 ns ticks.
pub fn filetime_ticks(low: u32, high: u32) -> u64 {
    u64::from(high) << 32 | u64::from(low)
}

/// A creation time in FILETIME ticks as microseconds since 1970 (negative before), rounded
/// down.
pub fn started_us(ticks: u64) -> i64 {
    // |result| <= u64::MAX / 10, which fits an i64.
    (i128::from(ticks) - UNIX_EPOCH_TICKS).div_euclid(10) as i64
}

/// Whether the process a handle pins is the one a snapshot listed as `(parent pid, name)`: a
/// snapshot taken after the open lists its pid the same. Another parent or name is a pid
/// reused before the open; `None` (not listed) has exited.
pub fn still_listed(listed: (u32, &str), after_open: Option<(u32, &str)>) -> bool {
    after_open == Some(listed)
}

/// Each of `pids` with its ports from one read of the listener table (empty when it has none).
pub fn ports_by_pid(
    pids: impl IntoIterator<Item = Pid>,
    ports: Vec<ListeningPort>,
) -> HashMap<Pid, Vec<ListeningPort>> {
    let mut by_pid: HashMap<Pid, Vec<ListeningPort>> =
        pids.into_iter().map(|pid| (pid, Vec::new())).collect();
    for port in ports {
        if let Some(listed) = by_pid.get_mut(&port.pid) {
            listed.push(port);
        }
    }
    by_pid
}

/// Kernel + user time, each in 100 ns ticks, as nanoseconds (saturating).
pub fn cpu_ns(kernel_ticks: u64, user_ticks: u64) -> u64 {
    let ns = (u128::from(kernel_ticks) + u128::from(user_ticks)) * 100;
    u64::try_from(ns).unwrap_or(u64::MAX)
}

/// A NUL-terminated UTF-16 name in a fixed array (the whole array when it has no NUL).
pub fn wide_name(units: &[u16]) -> String {
    let len = units
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(units.len());
    String::from_utf16_lossy(&units[..len])
}

/// `name` as `critical` spells it when it is one of them in any case, so the exact match of
/// the stop rules finds it; else `name` unchanged.
pub fn critical_spelling(name: String, critical: &[&str]) -> String {
    critical
        .iter()
        .find(|known| known.eq_ignore_ascii_case(&name))
        .map_or(name, |known| (*known).to_owned())
}

/// A table row's port: the first two bytes in memory of the u32 field, in network order.
pub fn row_port(field: u32) -> u16 {
    let [high, low, ..] = field.to_ne_bytes();
    u16::from_be_bytes([high, low])
}

/// An IPv4 listener row: the address field holds the four bytes in network order.
pub fn tcp4_listener(address: u32, port: u32, pid: u32) -> ListeningPort {
    listener(IpAddr::V4(Ipv4Addr::from(address.to_ne_bytes())), port, pid)
}

/// An IPv6 listener row.
pub fn tcp6_listener(address: [u8; 16], port: u32, pid: u32) -> ListeningPort {
    listener(IpAddr::V6(Ipv6Addr::from(address)), port, pid)
}

fn listener(ip: IpAddr, port: u32, pid: u32) -> ListeningPort {
    ListeningPort {
        port: row_port(port),
        address: listen_address(ip),
        pid: Pid(pid),
    }
}

/// A top-level window as `EnumWindows` finds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TopWindow<W> {
    pub window: W,
    pub pid: Pid,
    pub visible: bool,
    /// Has an owner window (a dialog or a tool window of another one).
    pub owned: bool,
}

/// The windows a polite stop of `pid` posts `WM_CLOSE` to: its visible, unowned top-level
/// windows, in order. `ForceNeeded` when it has none (a console or background process).
pub fn windows_to_close<W: Copy>(pid: Pid, windows: &[TopWindow<W>]) -> Result<Vec<W>> {
    let chosen: Vec<W> = windows
        .iter()
        .filter(|top| top.pid == pid && top.visible && !top.owned)
        .map(|top| top.window)
        .collect();
    if chosen.is_empty() {
        return Err(ForceNeeded.into());
    }
    Ok(chosen)
}

/// Refuses the System Idle Process (0) and System (4); every other check is the caller's.
pub fn check_stoppable(pid: Pid) -> Result<()> {
    if matches!(pid.0, 0 | 4) {
        bail!("refusing to stop pid {pid}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn our_processes_and_the_others_get_two_distinct_ids() {
        assert_eq!(uid_of(true), OUR_UID);
        assert_eq!(uid_of(false), OTHER_UID);
        assert_ne!(OUR_UID, OTHER_UID);
        assert_ne!(OUR_UID, 0, "never root's id");
    }

    #[test]
    fn a_readable_token_decides_whatever_the_session() {
        for session in [None, Some(0), Some(1), Some(2)] {
            for our_session in [None, Some(0), Some(1), Some(2)] {
                assert!(owned_by_us(TokenOwner::Ours, session, our_session));
                assert!(!owned_by_us(TokenOwner::Other, session, our_session));
            }
        }
    }

    #[test]
    fn an_unreadable_token_is_ours_only_in_our_own_desktop_session() {
        let unreadable =
            |session, our_session| owned_by_us(TokenOwner::Unreadable, session, our_session);
        assert!(unreadable(Some(1), Some(1)), "elevated, in our session");
        assert!(unreadable(Some(u32::MAX), Some(u32::MAX)), "the highest id");
        assert!(!unreadable(Some(0), Some(1)), "a service");
        assert!(!unreadable(Some(2), Some(1)), "another user's session");
        assert!(!unreadable(Some(1), Some(2)), "ours is a later one");
        assert!(
            !unreadable(Some(0), Some(0)),
            "we run as a service or over SSH"
        );
        assert!(!unreadable(Some(1), Some(0)), "we run in session 0");
        assert!(!unreadable(None, Some(1)), "its session unknown");
        assert!(!unreadable(Some(1), None), "ours unknown");
        assert!(!unreadable(None, None));
        assert!(!unreadable(None, Some(0)));
    }

    #[test]
    fn the_halves_join_into_one_tick_count() {
        assert_eq!(filetime_ticks(0, 0), 0);
        assert_eq!(filetime_ticks(u32::MAX, 0), u64::from(u32::MAX));
        assert_eq!(filetime_ticks(0, 1), 1 << 32);
        assert_eq!(filetime_ticks(1, 1), (1 << 32) + 1);
        assert_eq!(filetime_ticks(u32::MAX, u32::MAX), u64::MAX);
    }

    #[test]
    fn creation_times_count_from_1970() {
        let epoch = UNIX_EPOCH_TICKS as u64;
        assert_eq!(started_us(epoch), 0, "1970-01-01");
        assert_eq!(started_us(epoch + 9), 0, "under a microsecond");
        assert_eq!(started_us(epoch + 10), 1);
        assert_eq!(started_us(epoch - 1), -1, "rounded down before 1970");
        assert_eq!(started_us(epoch - 10), -1);
        assert_eq!(started_us(epoch - 11), -2);
        assert_eq!(started_us(0), -11_644_473_600_000_000, "1601-01-01");
        // 2024-01-01T00:00:00Z.
        assert_eq!(
            started_us(epoch + 1_704_067_200 * 10_000_000),
            1_704_067_200_000_000
        );
        assert_eq!(
            started_us(u64::MAX),
            ((i128::from(u64::MAX) - UNIX_EPOCH_TICKS) / 10) as i64,
            "the largest FILETIME fits"
        );
    }

    #[test]
    fn a_pinned_pid_is_the_listed_process_only_when_listed_the_same_again() {
        assert!(still_listed((4, "node.exe"), Some((4, "node.exe"))));
        assert!(
            still_listed((0, "System"), Some((0, "System"))),
            "no parent"
        );
        assert!(
            !still_listed((4, "node.exe"), Some((4, "cmd.exe"))),
            "reused"
        );
        assert!(
            !still_listed((4, "node.exe"), Some((5, "node.exe"))),
            "other parent"
        );
        assert!(
            !still_listed((4, "node.exe"), Some((4, "Node.exe"))),
            "exact name"
        );
        assert!(!still_listed((4, "node.exe"), None), "exited");
        assert!(!still_listed((4, ""), Some((4, "node.exe"))));
    }

    #[test]
    fn one_listener_table_is_split_by_the_listed_pids() {
        let port = |pid, number| ListeningPort {
            port: number,
            address: "127.0.0.1".into(),
            pid: Pid(pid),
        };
        let by_pid = ports_by_pid(
            [Pid(1), Pid(2), Pid(3)],
            vec![port(1, 80), port(9, 22), port(1, 443), port(3, 8080)],
        );
        assert_eq!(
            by_pid.len(),
            3,
            "only listed pids, unlisted listener dropped"
        );
        assert_eq!(by_pid[&Pid(1)], vec![port(1, 80), port(1, 443)], "in order");
        assert_eq!(by_pid[&Pid(2)], Vec::new(), "listed, listens on nothing");
        assert_eq!(by_pid[&Pid(3)], vec![port(3, 8080)]);
        assert!(ports_by_pid([], vec![port(1, 80)]).is_empty());
        assert_eq!(ports_by_pid([Pid(1)], Vec::new())[&Pid(1)], Vec::new());
    }

    #[test]
    fn cpu_time_adds_kernel_and_user_in_nanoseconds() {
        assert_eq!(cpu_ns(0, 0), 0);
        assert_eq!(cpu_ns(1, 0), 100);
        assert_eq!(cpu_ns(0, 1), 100);
        assert_eq!(cpu_ns(10_000_000, 5_000_000), 1_500_000_000, "1.5 s");
        assert_eq!(cpu_ns(u64::MAX / 100, 0), u64::MAX / 100 * 100);
        assert_eq!(cpu_ns(u64::MAX / 100 + 1, 0), u64::MAX, "saturates");
        assert_eq!(cpu_ns(u64::MAX, u64::MAX), u64::MAX);
    }

    fn wide(text: &str, len: usize) -> Vec<u16> {
        let mut units: Vec<u16> = text.encode_utf16().collect();
        units.resize(len, 0);
        units
    }

    #[test]
    fn a_wide_name_ends_at_its_nul() {
        assert_eq!(wide_name(&wide("explorer.exe", 260)), "explorer.exe");
        assert_eq!(wide_name(&wide("", 260)), "");
        assert_eq!(wide_name(&[]), "");
        let mut after = wide("a.exe", 260);
        after[6] = u16::from(b'x');
        assert_eq!(wide_name(&after), "a.exe", "text after the NUL is ignored");
        assert_eq!(wide_name(&wide("abc", 3)), "abc", "no NUL: the whole array");
        assert_eq!(wide_name(&wide("Блокнот.exe", 260)), "Блокнот.exe");
        assert_eq!(
            wide_name(&wide("🦀.exe", 260)),
            "🦀.exe",
            "a surrogate pair"
        );
        assert_eq!(wide_name(&[0xD800, 0]), "\u{FFFD}", "a lone surrogate");
    }

    #[test]
    fn a_critical_name_takes_the_lists_spelling_in_any_case() {
        let critical = crate::os_words::WINDOWS.session_critical;
        for name in [
            "explorer.exe",
            "Explorer.EXE",
            "EXPLORER.EXE",
            "SvcHost.exe",
        ] {
            let spelled = critical_spelling(name.into(), critical);
            assert!(critical.contains(&spelled.as_str()), "{name} -> {spelled}");
            assert!(spelled.eq_ignore_ascii_case(name));
        }
        for name in ["Code.exe", "explorer", "explorer.exe ", "xexplorer.exe", ""] {
            assert_eq!(critical_spelling(name.into(), critical), name, "unchanged");
        }
        assert_eq!(critical_spelling("dwm.exe".into(), &[]), "dwm.exe");
    }

    fn port_field(port: u16) -> u32 {
        let [high, low] = port.to_be_bytes();
        u32::from_ne_bytes([high, low, 0xAB, 0xCD])
    }

    #[test]
    fn the_port_is_the_first_two_bytes_in_network_order() {
        for port in [0, 1, 80, 255, 256, 3000, 8080, 49152, u16::MAX] {
            assert_eq!(row_port(port_field(port)), port, "{port}");
        }
        assert_eq!(row_port(u32::from_ne_bytes([0x1F, 0x90, 0, 0])), 8080);
        assert_eq!(row_port(0), 0);
    }

    #[test]
    fn ipv4_rows_become_listening_ports() {
        let row = |address: [u8; 4], port: u16, pid: u32| {
            tcp4_listener(u32::from_ne_bytes(address), port_field(port), pid)
        };
        assert_eq!(
            row([127, 0, 0, 1], 3000, 42),
            ListeningPort {
                port: 3000,
                address: "127.0.0.1".into(),
                pid: Pid(42),
            }
        );
        assert_eq!(row([0, 0, 0, 0], 80, 7).address, "*", "every address");
        assert_eq!(row([192, 168, 1, 20], 1, 7).address, "192.168.1.20");
        assert_eq!(row([255, 255, 255, 255], 1, 7).address, "255.255.255.255");
        assert_eq!(row([10, 0, 0, 1], u16::MAX, u32::MAX).port, u16::MAX);
        assert_eq!(row([10, 0, 0, 1], 1, u32::MAX).pid, Pid(u32::MAX));
    }

    #[test]
    fn ipv6_rows_become_listening_ports() {
        let row = |text: &str, port: u16| {
            let address: Ipv6Addr = text.parse().unwrap();
            tcp6_listener(address.octets(), port_field(port), 9)
        };
        assert_eq!(row("::", 443).address, "*");
        assert_eq!(row("::", 443).port, 443);
        assert_eq!(row("::1", 5173).address, "::1");
        assert_eq!(row("fe80::1:2", 1).address, "fe80::1:2");
        assert_eq!(row("::ffff:127.0.0.1", 1).address, "::ffff:127.0.0.1");
        assert_eq!(row("::1", 5173).pid, Pid(9));
    }

    fn top(window: u32, pid: u32, visible: bool, owned: bool) -> TopWindow<u32> {
        TopWindow {
            window,
            pid: Pid(pid),
            visible,
            owned,
        }
    }

    #[test]
    fn a_polite_stop_closes_the_visible_unowned_windows_of_the_process() {
        let windows = [
            top(1, 10, true, false),
            top(2, 10, false, false),
            top(3, 10, true, true),
            top(4, 11, true, false),
            top(5, 10, true, false),
            top(6, 10, false, true),
        ];
        assert_eq!(windows_to_close(Pid(10), &windows).unwrap(), [1, 5]);
        assert_eq!(windows_to_close(Pid(11), &windows).unwrap(), [4]);
    }

    #[test]
    fn a_process_without_such_a_window_cannot_be_asked_to_close() {
        let nothing = "it has no window to close; stop it with force";
        let hidden_or_owned = [top(1, 10, false, false), top(2, 10, true, true)];
        let others = [top(3, 11, true, false)];
        for windows in [&hidden_or_owned[..], &others[..], &[]] {
            let error = windows_to_close(Pid(10), windows).unwrap_err();
            assert_eq!(error.downcast_ref::<ForceNeeded>(), Some(&ForceNeeded));
            assert_eq!(error.to_string(), nothing);
        }
    }

    #[test]
    fn only_the_idle_process_and_system_are_refused() {
        for pid in [0, 4] {
            let error = check_stoppable(Pid(pid)).unwrap_err();
            assert_eq!(error.to_string(), format!("refusing to stop pid {pid}"));
        }
        for pid in [1, 2, 3, 5, 8, 1000, i32::MAX as u32 + 1, u32::MAX] {
            assert!(check_stoppable(Pid(pid)).is_ok(), "{pid}");
        }
    }
}
