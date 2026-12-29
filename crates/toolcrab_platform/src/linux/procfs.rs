//! The current user's processes, their listening TCP ports and working directories, read from
//! procfs through [`ProcFs`]. Plain Rust, so it builds and is tested on every OS. A process that
//! ends while it is read is left out; another user's process gives only its name, parent, owner
//! and start time.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};

use crate::{ListeningPort, Pid, ProcessSample};

/// `PF_KTHREAD` in the flags of `<pid>/stat` (`include/linux/sched.h`).
pub const PF_KTHREAD: u64 = 0x0020_0000;
/// The bytes of a name the kernel keeps in `comm` (`TASK_COMM_LEN` less the NUL).
pub const COMM_MAX: usize = 15;
/// The `st` column of a listening socket in `net/tcp` (`TCP_LISTEN`).
const TCP_LISTEN: &str = "0A";

/// Reads procfs; paths are relative to its root, such as `42/stat`.
pub trait ProcFs {
    /// The file's bytes; `None` when it cannot be read.
    fn read(&self, path: &str) -> Option<Vec<u8>>;
    /// A symbolic link's target; `None` when it cannot be read.
    fn link(&self, path: &str) -> Option<String>;
    /// The names in a directory; empty when it cannot be read.
    fn list(&self, path: &str) -> Vec<String>;
}

/// procfs mounted at a directory (`/proc`).
pub struct Dir(pub PathBuf);

impl ProcFs for Dir {
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        std::fs::read(self.0.join(path)).ok()
    }

    fn link(&self, path: &str) -> Option<String> {
        let target = std::fs::read_link(self.0.join(path)).ok()?;
        Some(target.to_string_lossy().into_owned())
    }

    fn list(&self, path: &str) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(self.0.join(path)) else {
            return Vec::new();
        };
        entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect()
    }
}

/// What turns the clock ticks of `<pid>/stat` into the units of [`ProcessSample`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clock {
    /// `sysconf(_SC_CLK_TCK)`.
    pub ticks_per_second: NonZeroU64,
    /// The boot time in microseconds since 1970 ([`boot_us`]).
    pub boot_us: i64,
}

impl Clock {
    /// `ticks` in units of which `per_second` make a second; `None` past `u64`.
    fn convert(self, ticks: u128, per_second: u64) -> Option<u64> {
        u64::try_from(ticks * u128::from(per_second) / u128::from(self.ticks_per_second.get())).ok()
    }
}

/// The fields of `<pid>/stat` the process list uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stat {
    pub pid: Pid,
    /// The kernel's name (at most [`COMM_MAX`] bytes; may hold spaces and parentheses).
    pub comm: String,
    /// `R`, `S`, `Z` and so on.
    pub state: char,
    pub ppid: Pid,
    pub flags: u64,
    /// User CPU time in clock ticks.
    pub utime: u64,
    /// System CPU time in clock ticks.
    pub stime: u64,
    /// The start in clock ticks after boot.
    pub start_ticks: u64,
}

/// Parses `<pid>/stat`. The name ends at the last `)`: it may hold `)` and spaces itself.
pub fn parse_stat(text: &[u8]) -> Option<Stat> {
    let open = text.iter().position(|&byte| byte == b'(')?;
    let close = text.iter().rposition(|&byte| byte == b')')?;
    let pid = std::str::from_utf8(text.get(..open)?).ok()?.trim();
    let comm = text.get(open + 1..close)?;
    let rest = std::str::from_utf8(&text[close + 1..]).ok()?;
    let fields: Vec<&str> = rest.split_ascii_whitespace().collect();
    let number = |index: usize| fields.get(index)?.parse::<u64>().ok();
    let mut state = fields.first()?.chars();
    let (Some(state), None) = (state.next(), state.next()) else {
        return None;
    };
    Some(Stat {
        pid: Pid(digits(pid)?),
        comm: String::from_utf8_lossy(comm).into_owned(),
        state,
        ppid: Pid(fields.get(1)?.parse().ok()?),
        flags: number(6)?,
        utime: number(11)?,
        stime: number(12)?,
        start_ticks: number(19)?,
    })
}

/// The fields of `<pid>/status` the process list uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status {
    /// The real user id.
    pub uid: u32,
    /// Resident memory in bytes; `None` without a `VmRSS` line (a kernel thread, a zombie).
    pub resident: Option<u64>,
}

/// Parses `<pid>/status`; `None` without a readable `Uid` line.
pub fn parse_status(text: &[u8]) -> Option<Status> {
    let text = String::from_utf8_lossy(text);
    let (mut uid, mut resident) = (None, None);
    for line in text.lines() {
        if let Some(ids) = line.strip_prefix("Uid:") {
            uid = ids.split_ascii_whitespace().next().and_then(digits);
        } else if let Some(size) = line.strip_prefix("VmRSS:") {
            resident = kilobytes(size);
        }
    }
    Some(Status {
        uid: uid?,
        resident,
    })
}

fn kilobytes(value: &str) -> Option<u64> {
    let mut words = value.split_ascii_whitespace();
    let count: u64 = words.next()?.parse().ok()?;
    (words.next() == Some("kB") && words.next().is_none()).then_some(())?;
    count.checked_mul(1024)
}

/// A number of ASCII digits only (`u32::from_str` also takes a leading `+`).
fn digits(text: &str) -> Option<u32> {
    (!text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

/// The boot time in microseconds since 1970, from the `btime` line of procfs's `stat`.
pub fn boot_us(stat: &[u8]) -> Option<i64> {
    String::from_utf8_lossy(stat)
        .lines()
        .find_map(|line| line.strip_prefix("btime ")?.trim().parse::<i64>().ok())?
        .checked_mul(1_000_000)
}

/// The name a process shows: `comm`, or where the kernel cut it to [`COMM_MAX`] bytes, the file
/// name of the command (`argv[0]` of `cmdline`), else of the executable, that goes on from it.
pub fn display_name(comm: &str, cmdline: &[u8], exe: Option<&str>) -> String {
    if comm.len() < COMM_MAX {
        return comm.to_owned();
    }
    let command = cmdline.split(|&byte| byte == 0).next().unwrap_or_default();
    let command = String::from_utf8_lossy(command);
    [Some(command.as_ref()), exe]
        .into_iter()
        .flatten()
        .filter_map(|path| path.rsplit('/').next())
        .find(|name| name.len() > comm.len() && name.starts_with(comm))
        .unwrap_or(comm)
        .to_owned()
}

/// Every pid procfs lists (its all-digit names above 0).
pub fn pids(fs: &impl ProcFs) -> Vec<Pid> {
    fs.list("")
        .iter()
        .filter_map(|name| digits(name))
        .filter(|&pid| pid > 0)
        .map(Pid)
        .collect()
}

/// Whether procfs gives this process's own `stat`.
pub fn readable(fs: &impl ProcFs) -> bool {
    fs.read("self/stat")
        .is_some_and(|stat| parse_stat(&stat).is_some())
}

/// One process of any user; `None` when it cannot be read. `me` is the current user's id.
pub fn process(fs: &impl ProcFs, clock: Clock, me: u32, pid: Pid) -> Option<ProcessSample> {
    read(fs, clock, me, pid).map(|(sample, _)| sample)
}

/// Every readable process of user `me`, without kernel threads.
pub fn user_processes(fs: &impl ProcFs, clock: Clock, me: u32) -> Vec<ProcessSample> {
    pids(fs)
        .into_iter()
        .filter_map(|pid| read(fs, clock, me, pid))
        .filter(|(sample, flags)| sample.uid == me && flags & PF_KTHREAD == 0)
        .map(|(sample, _)| sample)
        .collect()
}

/// The sample and the kernel flags of `pid`.
fn read(fs: &impl ProcFs, clock: Clock, me: u32, pid: Pid) -> Option<(ProcessSample, u64)> {
    let status = parse_status(&fs.read(&format!("{pid}/status"))?)?;
    let stat = parse_stat(&fs.read(&format!("{pid}/stat"))?)?;
    if stat.pid != pid {
        return None;
    }
    let ours = status.uid == me;
    let path = ours.then(|| fs.link(&format!("{pid}/exe"))).flatten();
    let cmdline = if stat.comm.len() < COMM_MAX {
        Vec::new()
    } else {
        fs.read(&format!("{pid}/cmdline")).unwrap_or_default()
    };
    let since_boot = clock
        .convert(u128::from(stat.start_ticks), 1_000_000)
        .and_then(|us| i64::try_from(us).ok())
        .unwrap_or(i64::MAX);
    let cpu_ticks = u128::from(stat.utime) + u128::from(stat.stime);
    let sample = ProcessSample {
        pid,
        ppid: stat.ppid,
        uid: status.uid,
        name: display_name(&stat.comm, &cmdline, path.as_deref()),
        started_us: clock.boot_us.saturating_add(since_boot),
        cpu_ns: ours
            .then(|| clock.convert(cpu_ticks, 1_000_000_000))
            .flatten(),
        resident: if ours {
            status.resident.unwrap_or(0)
        } else {
            0
        },
        path,
    };
    Some((sample, stat.flags))
}

/// The arguments of `pid` from its `cmdline`; `None` when the file cannot be read. A kernel
/// thread's is empty.
pub fn process_args(fs: &impl ProcFs, pid: Pid) -> Option<Vec<String>> {
    fs.read(&format!("{pid}/cmdline"))
        .map(|bytes| crate::nul_separated(&bytes))
}

/// The AppImage file `pid` runs from, by its environment and its program
/// ([`crate::appimage_program`]); `real` resolves the links in the mount's path.
pub fn appimage(
    fs: &impl ProcFs,
    pid: Pid,
    real: impl Fn(&Path) -> PathBuf,
    is_file: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let environment = crate::nul_separated(&fs.read(&format!("{pid}/environ"))?);
    let value = |name: &str| {
        environment
            .iter()
            .find_map(|entry| entry.strip_prefix(name))
    };
    let mount = real(Path::new(value("APPDIR=")?));
    crate::appimage_program(
        true,
        value("APPIMAGE=").map(OsStr::new),
        Some(mount.as_os_str()),
        Path::new(&fs.link(&format!("{pid}/exe"))?),
        is_file,
    )
}

pub fn working_dir(fs: &impl ProcFs, pid: Pid) -> Option<String> {
    fs.link(&format!("{pid}/cwd"))
        .filter(|path| !path.is_empty())
}

/// The listening TCP sockets of `pid`: those of its network namespace's tables whose inode it
/// holds open.
pub fn listening_ports(fs: &impl ProcFs, pid: Pid) -> Vec<ListeningPort> {
    let inodes: HashSet<u64> = fs
        .list(&format!("{pid}/fd"))
        .iter()
        .filter_map(|fd| fs.link(&format!("{pid}/fd/{fd}")))
        .filter_map(|target| socket_inode(&target))
        .collect();
    if inodes.is_empty() {
        return Vec::new();
    }
    ["tcp", "tcp6"]
        .into_iter()
        .filter_map(|table| fs.read(&format!("{pid}/net/{table}")))
        .flat_map(|table| parse_listening(&table))
        .filter(|socket| inodes.contains(&socket.inode))
        .map(|socket| ListeningPort {
            port: socket.port,
            address: crate::listen_address(socket.address),
            pid,
        })
        .collect()
}

/// The inode of a `fd` link to a socket (`socket:[12345]`).
pub fn socket_inode(target: &str) -> Option<u64> {
    let inode = target.strip_prefix("socket:[")?.strip_suffix(']')?;
    inode.parse().ok().filter(|&inode| inode != 0)
}

/// A listening socket of a `net/tcp` or `net/tcp6` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TableSocket {
    pub inode: u64,
    pub address: IpAddr,
    pub port: u16,
}

/// The listening sockets of a `net/tcp` or `net/tcp6` table; other states and unreadable lines
/// are left out.
pub fn parse_listening(table: &[u8]) -> Vec<TableSocket> {
    String::from_utf8_lossy(table)
        .lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_ascii_whitespace().collect();
            if fields.get(3) != Some(&TCP_LISTEN) {
                return None;
            }
            let (address, port) = fields.get(1)?.split_once(':')?;
            Some(TableSocket {
                inode: fields.get(9)?.parse().ok().filter(|&inode| inode != 0)?,
                address: hex_address(address)?,
                port: u16::from_str_radix(port, 16).ok()?,
            })
        })
        .collect()
}

/// An address as the kernel prints it: 32-bit words in hex, each in the host's byte order.
fn hex_address(hex: &str) -> Option<IpAddr> {
    let word = |index: usize| -> Option<[u8; 4]> {
        let text = hex.get(index * 8..index * 8 + 8)?;
        text.bytes()
            .all(|byte| byte.is_ascii_hexdigit())
            .then_some(())?;
        Some(u32::from_str_radix(text, 16).ok()?.to_ne_bytes())
    };
    match hex.len() {
        8 => Some(IpAddr::V4(Ipv4Addr::from(word(0)?))),
        32 => {
            let mut bytes = [0u8; 16];
            for index in 0..4 {
                bytes[index * 4..index * 4 + 4].copy_from_slice(&word(index)?);
            }
            Some(Ipv6Addr::from(bytes).to_canonical())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const ME: u32 = 1000;
    const HZ: u64 = 100;
    const BOOT_US: i64 = 1_700_000_000 * 1_000_000;

    fn clock() -> Clock {
        Clock {
            ticks_per_second: NonZeroU64::new(HZ).unwrap(),
            boot_us: BOOT_US,
        }
    }

    #[derive(Default)]
    struct Fake {
        files: HashMap<String, Vec<u8>>,
        links: HashMap<String, String>,
    }

    impl Fake {
        fn file(mut self, path: &str, text: impl Into<Vec<u8>>) -> Self {
            self.files.insert(path.into(), text.into());
            self
        }

        fn link(mut self, path: &str, target: &str) -> Self {
            self.links.insert(path.into(), target.into());
            self
        }

        /// A process whose files say what a running one of `uid` says.
        fn process(self, pid: u32, comm: &str, uid: u32, rss_kb: u64) -> Self {
            self.file(
                &format!("{pid}/stat"),
                stat_line(pid, comm, 'S', 0, 250, 50, 123_456),
            )
            .file(&format!("{pid}/status"), status(comm, uid, Some(rss_kb)))
            .link(&format!("{pid}/exe"), &format!("/usr/bin/{comm}"))
        }
    }

    impl ProcFs for Fake {
        fn read(&self, path: &str) -> Option<Vec<u8>> {
            self.files.get(path).cloned()
        }

        fn link(&self, path: &str) -> Option<String> {
            self.links.get(path).cloned()
        }

        fn list(&self, path: &str) -> Vec<String> {
            let prefix = if path.is_empty() {
                String::new()
            } else {
                format!("{path}/")
            };
            let mut names: Vec<String> = self
                .files
                .keys()
                .chain(self.links.keys())
                .filter_map(|key| key.strip_prefix(&prefix))
                .map(|rest| rest.split('/').next().unwrap_or(rest).to_owned())
                .collect();
            names.sort();
            names.dedup();
            names
        }
    }

    fn stat_line(
        pid: u32,
        comm: &str,
        state: char,
        flags: u64,
        utime: u64,
        stime: u64,
        start: u64,
    ) -> String {
        format!(
            "{pid} ({comm}) {state} 1 {pid} {pid} 34816 {pid} {flags} 2456 12345 0 3 {utime} \
             {stime} 30 12 20 0 1 0 {start} 12345678 1234 18446744073709551615 1 1 0 0 0 0 0 \
             4096 1260 0 0 0 17 3 0 0 0 0 0\n"
        )
    }

    fn status(name: &str, uid: u32, rss_kb: Option<u64>) -> String {
        let rss = rss_kb.map_or(String::new(), |kb| format!("VmRSS:\t{kb:>8} kB\n"));
        format!(
            "Name:\t{name}\nUmask:\t0022\nState:\tS (sleeping)\nTgid:\t42\nPPid:\t1\n\
             Uid:\t{uid}\t{uid}\t{uid}\t{uid}\nGid:\t100\t100\t100\t100\n{rss}Threads:\t1\n"
        )
    }

    #[test]
    fn stat_reads_a_name_with_parentheses_and_spaces_up_to_the_last_bracket() {
        let line = stat_line(4242, "Web (Content)) x", 'R', 4_194_304, 250, 50, 98_765);
        assert_eq!(
            parse_stat(line.as_bytes()),
            Some(Stat {
                pid: Pid(4242),
                comm: "Web (Content)) x".into(),
                state: 'R',
                ppid: Pid(1),
                flags: 4_194_304,
                utime: 250,
                stime: 50,
                start_ticks: 98_765,
            })
        );
        let empty = parse_stat(stat_line(7, "", 'S', 0, 0, 0, 0).as_bytes()).unwrap();
        assert_eq!((empty.comm.as_str(), empty.start_ticks), ("", 0));
        let real = b"1 (systemd) S 0 1 1 0 -1 4194560 52 1 2 3 101 202 5 6 20 0 1 0 9 1 2 3\n";
        let init = parse_stat(real).unwrap();
        assert_eq!(
            (init.ppid, init.utime, init.stime, init.start_ticks),
            (Pid(0), 101, 202, 9)
        );
    }

    #[test]
    fn stat_takes_the_largest_values_and_refuses_what_overflows() {
        let max = u64::MAX;
        let line = stat_line(u32::MAX, "big", 'S', max, max, max, max);
        let stat = parse_stat(line.as_bytes()).unwrap();
        assert_eq!(
            (stat.pid, stat.utime, stat.start_ticks),
            (Pid(u32::MAX), max, max)
        );
        let too_big = stat_line(1, "x", 'S', 0, 0, 0, 0).replacen('1', "4294967296", 1);
        assert_eq!(parse_stat(too_big.as_bytes()), None, "pid past u32");
        let tick_past =
            stat_line(1, "x", 'S', 0, 0, 0, 0).replace(" 0 1 0 0 ", " 0 1 0 18446744073709551616 ");
        assert_eq!(parse_stat(tick_past.as_bytes()), None, "start past u64");
    }

    #[test]
    fn a_truncated_or_garbled_stat_is_no_stat() {
        let line = stat_line(42, "bash", 'S', 0, 1, 2, 3);
        let start = line.find(" 0 1 0 3 ").unwrap();
        for cut in [0, 3, 8, 12, start, start + 7] {
            assert_eq!(parse_stat(&line.as_bytes()[..cut]), None, "cut at {cut}");
        }
        assert!(
            parse_stat(&line.as_bytes()[..start + 9]).is_some(),
            "ends at the start field"
        );
        for garbage in [
            &b""[..],
            b"hello",
            b"42 bash S 1 2 3",
            b") 42 (bash S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20",
            b"+42 (bash) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20",
            b"x (bash) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20",
            b"42 (bash) SS 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20",
            b"42 (bash) S -1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20",
            b"42 (bash) S 1 2 3 4 5 6 7 8 9 10 11 -12 13 14 15 16 17 18 19 20",
            b"42 (bash) S 1 2 3 4 5 6 \xff 8 9 10 11 12 13 14 15 16 17 18 19 20",
        ] {
            assert_eq!(
                parse_stat(garbage),
                None,
                "{}",
                String::from_utf8_lossy(garbage)
            );
        }
        let fine = b"42 (bash) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20";
        assert_eq!(parse_stat(fine).unwrap().start_ticks, 19);
        let odd_name = b"42 (\xffo) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20";
        assert_eq!(parse_stat(odd_name).unwrap().comm, "\u{fffd}o");
    }

    #[test]
    fn status_gives_the_real_uid_and_the_resident_bytes() {
        let real = status("bash", 1000, Some(5120));
        assert_eq!(
            parse_status(real.as_bytes()),
            Some(Status {
                uid: 1000,
                resident: Some(5_242_880)
            })
        );
        let mixed = "Name:\tsu\nUid:\t1000\t0\t0\t0\nVmRSS:\t       0 kB\n";
        assert_eq!(
            parse_status(mixed.as_bytes()),
            Some(Status {
                uid: 1000,
                resident: Some(0)
            }),
            "the real id, not the effective one"
        );
        let zombie = status("defunct", 1000, None);
        assert_eq!(parse_status(zombie.as_bytes()).unwrap().resident, None);
        for size in [
            "12 MB",
            "x kB",
            "-1 kB",
            "12",
            "12 kB extra",
            "18014398509481984 kB",
        ] {
            let text = format!("Uid:\t1\t1\t1\t1\nVmRSS:\t{size}\n");
            assert_eq!(
                parse_status(text.as_bytes()).unwrap().resident,
                None,
                "{size}"
            );
        }
        let largest = format!(
            "Uid:\t{0}\t{0}\t{0}\t{0}\nVmRSS:\t18014398509481983 kB\n",
            u32::MAX
        );
        assert_eq!(
            parse_status(largest.as_bytes()),
            Some(Status {
                uid: u32::MAX,
                resident: Some(18_014_398_509_481_983 * 1024)
            })
        );
        for broken in [
            "",
            "Name:\tx\n",
            "Uid:\n",
            "Uid:\t-1\t0\n",
            "Uid:\t4294967296\n",
            "Uid:\t+5\n",
        ] {
            assert_eq!(parse_status(broken.as_bytes()), None, "{broken:?}");
        }
    }

    #[test]
    fn the_boot_time_comes_from_the_btime_line() {
        let stat = "cpu  10 0 20 300 0 0 0 0 0 0\ncpu0 10 0 20 300 0 0 0 0 0 0\nintr 1 2\n\
                    ctxt 999\nbtime 1700000000\nprocesses 4242\n";
        assert_eq!(boot_us(stat.as_bytes()), Some(BOOT_US));
        assert_eq!(boot_us(b"btime 0\n"), Some(0));
        for broken in [
            "",
            "cpu 1 2\n",
            "btime\n",
            "btime x\n",
            "btime 9223372036855\n",
            "xbtime 5\n",
        ] {
            assert_eq!(boot_us(broken.as_bytes()), None, "{broken:?}");
        }
    }

    #[test]
    fn a_cut_name_is_completed_from_the_command_or_the_executable() {
        let comm = "gnome-session-b";
        assert_eq!(comm.len(), COMM_MAX);
        let cmdline = b"/usr/libexec/gnome-session-binary\0--session=ubuntu\0";
        assert_eq!(display_name(comm, cmdline, None), "gnome-session-binary");
        assert!(
            crate::os_words::LINUX
                .session_critical
                .contains(&display_name(comm, cmdline, None).as_str()),
            "the protected name matches"
        );
        assert_eq!(
            display_name(comm, b"gnome-session-binary\0", None),
            "gnome-session-binary",
            "a bare command"
        );
        let exe = Some("/usr/libexec/gnome-session-binary");
        assert_eq!(
            display_name(comm, b"session: rewritten\0", exe),
            "gnome-session-binary"
        );
        assert_eq!(
            display_name(comm, b"", exe),
            "gnome-session-binary",
            "no command"
        );
        assert_eq!(
            display_name(comm, b"", None),
            comm,
            "nothing to complete it"
        );
        assert_eq!(
            display_name(comm, b"/usr/bin/other-long-name\0", None),
            comm
        );
        assert_eq!(
            display_name(comm, b"/bin/gnome-session-b\0", None),
            comm,
            "not cut"
        );
        assert_eq!(
            display_name("bash", b"/usr/bin/bash-other\0", None),
            "bash",
            "short"
        );
        assert_eq!(display_name("", b"/bin/sh\0", None), "");
        let fourteen = "abcdefghijklmn";
        assert_eq!(
            display_name(fourteen, b"/x/abcdefghijklmnop\0", None),
            fourteen
        );
    }

    #[test]
    fn only_all_digit_names_above_zero_are_pids() {
        let fs = Fake::default()
            .file("1/stat", "")
            .file("42/status", "")
            .file("0/stat", "")
            .file("self/stat", "")
            .file("+7/stat", "")
            .file("4294967296/stat", "")
            .file("4294967295/stat", "")
            .file("stat", "")
            .file("net/tcp", "");
        let mut found = pids(&fs);
        found.sort();
        assert_eq!(found, [Pid(1), Pid(42), Pid(u32::MAX)]);
        assert!(pids(&Fake::default()).is_empty());
    }

    #[test]
    fn our_process_reads_in_full_and_another_users_in_part() {
        let fs = Fake::default()
            .process(42, "bash", ME, 5120)
            .process(77, "Xorg", 0, 9000);
        let ours = process(&fs, clock(), ME, Pid(42)).unwrap();
        assert_eq!(
            ours,
            ProcessSample {
                pid: Pid(42),
                ppid: Pid(1),
                uid: ME,
                name: "bash".into(),
                path: Some("/usr/bin/bash".into()),
                started_us: BOOT_US + 1_234_560_000,
                cpu_ns: Some(3_000_000_000),
                resident: 5_242_880,
            }
        );
        let theirs = process(&fs, clock(), ME, Pid(77)).unwrap();
        assert_eq!(
            (theirs.uid, theirs.name.as_str(), theirs.ppid),
            (0, "Xorg", Pid(1))
        );
        assert_eq!(
            (theirs.path, theirs.cpu_ns, theirs.resident),
            (None, None, 0),
            "nothing more of another user's"
        );
        assert_eq!(theirs.started_us, ours.started_us, "the start is anyone's");
        let listed = user_processes(&fs, clock(), ME);
        assert_eq!(listed, [ours]);
        assert!(user_processes(&fs, clock(), 4242).is_empty(), "nobody's");
    }

    #[test]
    fn a_process_that_ends_while_read_is_left_out() {
        let fs = Fake::default()
            .process(10, "kept", ME, 1)
            .file("11/status", status("gone", ME, Some(1)))
            .file("12/stat", stat_line(12, "gone", 'S', 0, 1, 1, 1))
            .file("13/stat", "")
            .file("13/status", status("empty", ME, Some(1)))
            .file("14/stat", stat_line(41, "other pid", 'S', 0, 1, 1, 1))
            .file("14/status", status("other pid", ME, Some(1)))
            .file("15/stat", stat_line(15, "no uid", 'S', 0, 1, 1, 1))
            .file("15/status", "Name:\tno uid\n");
        let names: Vec<String> = user_processes(&fs, clock(), ME)
            .into_iter()
            .map(|sample| sample.name)
            .collect();
        assert_eq!(names, ["kept"]);
        for pid in [11, 12, 13, 14, 15, 99] {
            assert_eq!(process(&fs, clock(), ME, Pid(pid)), None, "pid {pid}");
        }
        let ours = process(&fs, clock(), ME, Pid(10)).unwrap();
        let no_exe = Fake::default()
            .file("10/stat", stat_line(10, "kept", 'S', 0, 250, 50, 123_456))
            .file("10/status", status("kept", ME, Some(1)));
        assert_eq!(
            process(&no_exe, clock(), ME, Pid(10)),
            Some(ProcessSample { path: None, ..ours }),
            "the executable may end first"
        );
    }

    #[test]
    fn kernel_threads_are_not_listed_and_zombies_are_without_memory() {
        let me = 0;
        let fs = Fake::default()
            .file(
                "2/stat",
                stat_line(2, "kthreadd", 'S', PF_KTHREAD | 0x40, 0, 7, 1),
            )
            .file("2/status", status("kthreadd", me, None))
            .file("3/stat", stat_line(3, "rcu_gp", 'I', 0x0420_8060, 0, 0, 1))
            .file("3/status", status("rcu_gp", me, None))
            .file(
                "9/stat",
                stat_line(9, "defunct", 'Z', 0x0040_4044, 12, 3, 500),
            )
            .file("9/status", status("defunct", me, None))
            .file("9/cmdline", "");
        let listed = user_processes(&fs, clock(), me);
        assert_eq!(listed.len(), 1, "{listed:?}");
        let zombie = &listed[0];
        assert_eq!(
            (
                zombie.name.as_str(),
                zombie.resident,
                zombie.path.as_deref()
            ),
            ("defunct", 0, None)
        );
        assert_eq!(zombie.cpu_ns, Some(150_000_000), "its time stays");
        let thread = process(&fs, clock(), me, Pid(2)).unwrap();
        assert_eq!((thread.name.as_str(), thread.ppid), ("kthreadd", Pid(1)));
    }

    #[test]
    fn times_convert_at_the_clock_rate_and_overflow_to_absent() {
        let at = |hz: u64, utime: u64, stime: u64, start: u64| {
            let fs = Fake::default()
                .file("5/stat", stat_line(5, "t", 'R', 0, utime, stime, start))
                .file("5/status", status("t", ME, Some(1)));
            let clock = Clock {
                ticks_per_second: NonZeroU64::new(hz).unwrap(),
                boot_us: BOOT_US,
            };
            let sample = process(&fs, clock, ME, Pid(5)).unwrap();
            (sample.cpu_ns, sample.started_us - BOOT_US)
        };
        assert_eq!(at(100, 0, 0, 0), (Some(0), 0), "just booted");
        assert_eq!(at(100, 1, 0, 1), (Some(10_000_000), 10_000));
        assert_eq!(at(250, 1, 1, 3), (Some(8_000_000), 12_000));
        assert_eq!(at(1, 1, 0, 1), (Some(1_000_000_000), 1_000_000));
        let year = 365 * 24 * 3600 * 100;
        assert_eq!(
            at(100, year, year, year).0,
            Some(2 * 365 * 24 * 3600 * 1_000_000_000)
        );
        let max = u64::MAX;
        assert_eq!(at(100, max, max, 0).0, None, "past u64 nanoseconds");
        assert_eq!(
            at(1, max / 1_000_000_000, 0, 0).0,
            Some(max / 1_000_000_000 * 1_000_000_000)
        );
        assert_eq!(
            at(100, 0, 0, max).1,
            i64::MAX - BOOT_US,
            "the start saturates"
        );
    }

    #[test]
    fn a_reused_pid_is_another_run_by_its_start() {
        let run = |start: u64| {
            let fs = Fake::default()
                .file("300/stat", stat_line(300, "worker", 'S', 0, 9, 9, start))
                .file("300/status", status("worker", ME, Some(1)));
            process(&fs, clock(), ME, Pid(300)).unwrap()
        };
        assert_eq!(run(5_000).started_us, run(5_000).started_us, "the same run");
        assert_ne!(
            run(5_000).started_us,
            run(5_001).started_us,
            "one tick later"
        );
        assert_ne!(run(5_000).started_us, run(90_000).started_us);
    }

    const TCP: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 00000000:0016 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 1001 1 0000000000000000 100 0 0 10 0
   1: 0100007F:0277 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 1002 1 0000000000000000 100 0 0 10 0
   2: 0100007F:A3B2 0100007F:0277 01 00000000:00000000 00:00000000 00000000  1000        0 1003 1 0000000000000000 20 4 30 10 -1
   3: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 0 1 0000000000000000 100 0 0 10 0
   4: 0100007F:1F91 00000000:0000 0A 00000000:00000000
";
    const TCP6: &str = "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 00000000000000000000000000000000:0050 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 2001 1 0000000000000000 100 0 0 10 0
   1: 00000000000000000000000001000000:1F90 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 2002 1 0000000000000000 100 0 0 10 0
   2: 0000000000000000FFFF00000100007F:FFFF 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 2003 1 0000000000000000 100 0 0 10 0
   3: 0000000000000000FFFF0000:0001 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 2004 1 0000000000000000 100 0 0 10 0
";

    #[test]
    #[cfg(target_endian = "little")]
    fn the_tables_give_listening_sockets_only() {
        let socket = |inode, address: &str, port| TableSocket {
            inode,
            address: address.parse().unwrap(),
            port,
        };
        assert_eq!(
            parse_listening(TCP.as_bytes()),
            [socket(1001, "0.0.0.0", 22), socket(1002, "127.0.0.1", 631)],
            "no connection, no inode 0, no cut line"
        );
        assert_eq!(
            parse_listening(TCP6.as_bytes()),
            [
                socket(2001, "::", 80),
                socket(2002, "::1", 8080),
                socket(2003, "127.0.0.1", 65535),
            ],
            "a mapped IPv4 address reads as IPv4"
        );
        assert!(parse_listening(b"").is_empty());
        let header_only = TCP.lines().next().unwrap();
        assert!(parse_listening(header_only.as_bytes()).is_empty());
        let garbled = "h\n 0: 0100007G:0016 0 0A 0 0 0 0 0 7\n 1: 0100007F:10000 0 0A 0 0 0 0 0 8\n \
                       2: 0100007F:0016 0 0A 0 0 0 0 0 x\n 3: 0100007F0016 0 0A 0 0 0 0 0 9\n \
                       4: +100007F:0016 0 0A 0 0 0 0 0 10\n 5: 0100007F:0016 0 0A 0 0 0 0 0 11\n";
        assert_eq!(
            parse_listening(garbled.as_bytes()),
            [socket(11, "127.0.0.1", 22)]
        );
    }

    #[test]
    fn only_socket_links_name_inodes() {
        assert_eq!(socket_inode("socket:[1001]"), Some(1001));
        assert_eq!(
            socket_inode("socket:[18446744073709551615]"),
            Some(u64::MAX)
        );
        for other in [
            "socket:[0]",
            "socket:[]",
            "socket:[x]",
            "pipe:[1001]",
            "/dev/null",
            "socket:1001",
            "",
        ] {
            assert_eq!(socket_inode(other), None, "{other}");
        }
    }

    #[test]
    #[cfg(target_endian = "little")]
    fn a_process_listens_on_the_sockets_it_holds() {
        let fs = Fake::default()
            .link("42/fd/0", "/dev/pts/0")
            .link("42/fd/3", "socket:[1002]")
            .link("42/fd/4", "pipe:[77]")
            .link("42/fd/5", "socket:[2001]")
            .link("42/fd/6", "socket:[1003]")
            .link("42/fd/7", "socket:[2003]")
            .file("42/net/tcp", TCP)
            .file("42/net/tcp6", TCP6)
            .link("43/fd/0", "/dev/null")
            .file("43/net/tcp", TCP)
            .link("44/fd/9", "socket:[1001]")
            .file("44/net/tcp", TCP);
        let ports: Vec<(u16, String)> = listening_ports(&fs, Pid(42))
            .into_iter()
            .map(|listening| {
                assert_eq!(listening.pid, Pid(42));
                (listening.port, listening.address)
            })
            .collect();
        assert_eq!(
            ports,
            [
                (631, "127.0.0.1".to_owned()),
                (80, "*".to_owned()),
                (65535, "127.0.0.1".to_owned())
            ]
        );
        assert!(listening_ports(&fs, Pid(43)).is_empty(), "no socket");
        assert_eq!(
            listening_ports(&fs, Pid(44))[0].address,
            "*",
            "no tcp6 table"
        );
        assert!(listening_ports(&fs, Pid(99)).is_empty(), "gone");
    }

    #[test]
    fn the_arguments_come_from_cmdline() {
        let fs = Fake::default()
            .file(
                "42/cmdline",
                "/opt/T/toolcrab\0mcp\0--agent\0claude_desktop\0",
            )
            .file("43/cmdline", "");
        assert_eq!(
            process_args(&fs, Pid(42)).unwrap(),
            ["/opt/T/toolcrab", "mcp", "--agent", "claude_desktop"]
        );
        assert_eq!(
            process_args(&fs, Pid(43)),
            Some(Vec::new()),
            "kernel thread"
        );
        assert_eq!(process_args(&fs, Pid(44)), None, "gone");
    }

    #[cfg(unix)]
    #[test]
    fn an_appimage_is_told_only_for_a_program_in_its_own_mount() {
        let environment = |file: &str, mount: &str| {
            format!("HOME=/home/me\0MY_APPIMAGE=/x\0APPIMAGE={file}\0APPDIR={mount}\0")
        };
        let file = "/home/me/Toolcrab.AppImage";
        let fs = Fake::default()
            .file("1/environ", environment(file, "/link/.mount_a"))
            .link("1/exe", "/tmp/.mount_a/usr/bin/toolcrab")
            .file("2/environ", environment(file, "/link/.mount_a"))
            .link("2/exe", "/usr/bin/firefox")
            .file("3/environ", "HOME=/home/me\0")
            .link("3/exe", "/usr/bin/toolcrab")
            .file("4/environ", environment(file, "/link/.mount_a"))
            .link("5/exe", "/tmp/.mount_a/usr/bin/toolcrab");
        let real = |path: &Path| Path::new("/tmp").join(path.strip_prefix("/link").unwrap());
        let told = |pid| appimage(&fs, Pid(pid), real, |path| path == Path::new(file));
        assert_eq!(told(1), Some(file.into()));
        assert_eq!(
            told(2),
            None,
            "started by the app: it inherits both variables"
        );
        assert_eq!(told(3), None, "no AppImage");
        assert_eq!(told(4), None, "no readable program");
        assert_eq!(told(5), None, "no readable environment");
        let none = appimage(&fs, Pid(1), real, |_| false);
        assert_eq!(none, None, "the file is gone");
    }

    #[test]
    fn the_working_dir_is_the_cwd_link() {
        let fs = Fake::default()
            .link("42/cwd", "/srv/project")
            .link("43/cwd", "");
        assert_eq!(working_dir(&fs, Pid(42)).as_deref(), Some("/srv/project"));
        assert_eq!(working_dir(&fs, Pid(43)), None);
        assert_eq!(working_dir(&fs, Pid(44)), None);
    }

    #[test]
    #[cfg(unix)]
    fn a_directory_reads_as_procfs() {
        let root =
            std::env::temp_dir().join(format!("toolcrab-test-{}-procfs", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("42/fd")).unwrap();
        std::fs::create_dir_all(root.join("self")).unwrap();
        std::fs::write(
            root.join("42/stat"),
            stat_line(42, "a b) c", 'S', 0, 1, 2, 3),
        )
        .unwrap();
        std::fs::write(root.join("42/status"), status("a b) c", ME, Some(4))).unwrap();
        std::os::unix::fs::symlink("socket:[1002]", root.join("42/fd/3")).unwrap();
        std::os::unix::fs::symlink("/srv", root.join("42/cwd")).unwrap();
        std::fs::write(root.join("self/stat"), stat_line(42, "me", 'R', 0, 1, 2, 3)).unwrap();
        let fs = Dir(root.clone());
        assert_eq!(pids(&fs), [Pid(42)]);
        assert!(readable(&fs));
        assert_eq!(process(&fs, clock(), ME, Pid(42)).unwrap().name, "a b) c");
        assert_eq!(working_dir(&fs, Pid(42)).as_deref(), Some("/srv"));
        assert_eq!(fs.list("42/fd"), ["3"]);
        assert!(fs.list("nothing").is_empty() && fs.link("nothing").is_none());
        std::fs::write(root.join("self/stat"), "garbage").unwrap();
        assert!(!readable(&fs));
        std::fs::remove_dir_all(&root).unwrap();
        assert!(!readable(&fs) && pids(&fs).is_empty());
    }
}
