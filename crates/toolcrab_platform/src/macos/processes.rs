//! The current user's processes and their listening TCP ports, through libproc (no `ps` or
//! `lsof`). Another user's processes cannot be read here.

use std::ffi::{CStr, c_int, c_void};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::OnceLock;

use crate::unix::current_uid;
use crate::{ListeningPort, Pid, ProcessSample};

/// `PROC_PIDFDSOCKETINFO` (`sys/proc_info.h`).
const PROC_PIDFDSOCKETINFO: c_int = 3;
const SOCKINFO_TCP: c_int = 2;
const TSI_S_LISTEN: c_int = 1;
const INI_IPV4: u8 = 0x1;

#[repr(C)]
#[derive(Clone, Copy)]
struct VinfoStat {
    dev: u32,
    mode: u16,
    nlink: u16,
    ino: u64,
    uid: u32,
    gid: u32,
    times: [i64; 8],
    size: i64,
    blocks: i64,
    blksize: i32,
    flags: u32,
    generation: u32,
    rdev: u32,
    spare: [i64; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SockbufInfo {
    cc: u32,
    hiwat: u32,
    mbcnt: u32,
    mbmax: u32,
    lowat: u32,
    flags: i16,
    timeo: i16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct InSockinfo {
    fport: c_int,
    lport: c_int,
    gencnt: u64,
    flags: u32,
    flow: u32,
    vflag: u8,
    ip_ttl: u8,
    rfu_1: u32,
    /// `in4in6_addr` / `in6_addr`: 16 bytes; IPv4 in the last 4.
    faddr: [u32; 4],
    laddr: [u32; 4],
    v4_tos: u8,
    v6_hlim: u8,
    v6_cksum: c_int,
    v6_ifindex: u16,
    v6_hops: i16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TcpSockinfo {
    ini: InSockinfo,
    state: c_int,
    timer: [c_int; 4],
    mss: c_int,
    flags: u32,
    rfu_1: u32,
    tp: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
union SocketProto {
    tcp: TcpSockinfo,
    /// Room for the largest member of the C union (it is smaller than this).
    room: [u64; 80],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SocketInfo {
    stat: VinfoStat,
    so: u64,
    pcb: u64,
    kind_type: c_int,
    protocol: c_int,
    family: c_int,
    shorts: [i16; 7],
    error: u16,
    oobmark: u32,
    rcv: SockbufInfo,
    snd: SockbufInfo,
    kind: c_int,
    rfu_1: u32,
    proto: SocketProto,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SocketFdinfo {
    openflags: u32,
    status: u32,
    offset: i64,
    file_type: i32,
    guardflags: u32,
    psi: SocketInfo,
}

/// `proc_pidinfo` into a value of `T`; `None` unless exactly `T` was filled.
fn pid_info<T: Copy>(pid: Pid, flavor: c_int) -> Option<T> {
    let pid = i32::try_from(pid).ok()?;
    let mut value = std::mem::MaybeUninit::<T>::zeroed();
    let size = size_of::<T>() as c_int;
    // SAFETY: `value` is a writable buffer of `size` bytes.
    let filled = unsafe { libc::proc_pidinfo(pid, flavor, 0, value.as_mut_ptr().cast(), size) };
    // SAFETY: the kernel filled the whole value (it returns the bytes written).
    (filled == size).then(|| unsafe { value.assume_init() })
}

/// Every pid on the system.
fn all_pids() -> Vec<Pid> {
    // SAFETY: a null buffer asks for the count only.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if count <= 0 {
        return Vec::new();
    }
    let mut pids = vec![0i32; count as usize + 32];
    let bytes = (pids.len() * size_of::<i32>()) as c_int;
    // SAFETY: `pids` is a writable buffer of `bytes` bytes.
    let filled = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast::<c_void>(), bytes) };
    pids.truncate(filled.max(0) as usize);
    pids.into_iter()
        .filter(|&pid| pid > 0)
        .filter_map(|pid| Pid::try_from(pid).ok())
        .collect()
}

fn text(chars: &[libc::c_char]) -> String {
    // The kernel NUL-terminates these fields inside their fixed size.
    let bytes: Vec<u8> = chars
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn executable(pid: Pid) -> Option<String> {
    let pid = i32::try_from(pid).ok()?;
    let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is writable for its length.
    let length =
        unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    (length > 0).then(|| String::from_utf8_lossy(&buffer[..length as usize]).into_owned())
}

#[repr(C)]
struct Timebase {
    numer: u32,
    denom: u32,
}

unsafe extern "C" {
    /// Declared here: libc marks its copy deprecated in favour of the mach2 crate.
    fn mach_timebase_info(info: *mut Timebase) -> c_int;
}

/// Mach absolute time units to nanoseconds (1 on Intel, 125/3 on Apple silicon).
fn timebase() -> (u64, u64) {
    static TIMEBASE: OnceLock<(u64, u64)> = OnceLock::new();
    *TIMEBASE.get_or_init(|| {
        let mut info = Timebase { numer: 1, denom: 1 };
        // SAFETY: a writable struct of the C layout; the call only fills it.
        unsafe { mach_timebase_info(&mut info) };
        (u64::from(info.numer), u64::from(info.denom.max(1)))
    })
}

/// One process of any user. Another user's process comes from the short record the kernel
/// gives everyone: name, parent and owner only.
pub(crate) fn process(pid: Pid) -> Option<ProcessSample> {
    if let Some(bsd) = pid_info::<libc::proc_bsdinfo>(pid, libc::PROC_PIDTBSDINFO) {
        return Some(sample(pid, &bsd, bsd.pbi_uid == current_uid()));
    }
    let short: libc::proc_bsdshortinfo = pid_info(pid, libc::PROC_PIDT_SHORTBSDINFO)?;
    Some(ProcessSample {
        pid,
        ppid: Pid(short.pbsi_ppid),
        uid: short.pbsi_uid,
        name: text(&short.pbsi_comm),
        path: None,
        started_us: 0,
        cpu_ns: None,
        resident: 0,
    })
}

fn sample(pid: Pid, bsd: &libc::proc_bsdinfo, ours: bool) -> ProcessSample {
    let task: Option<libc::proc_taskinfo> = ours
        .then(|| pid_info(pid, libc::PROC_PIDTASKINFO))
        .flatten();
    let (numer, denom) = timebase();
    let name = Some(text(&bsd.pbi_name))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| text(&bsd.pbi_comm));
    ProcessSample {
        pid,
        ppid: Pid(bsd.pbi_ppid),
        uid: bsd.pbi_uid,
        name,
        path: ours.then(|| executable(pid)).flatten(),
        started_us: bsd.pbi_start_tvsec as i64 * 1_000_000 + bsd.pbi_start_tvusec as i64,
        cpu_ns: task.map(|task| {
            ((u128::from(task.pti_total_user) + u128::from(task.pti_total_system))
                * u128::from(numer)
                / u128::from(denom)) as u64
        }),
        resident: task.map_or(0, |task| task.pti_resident_size),
    }
}

/// Every readable process of the current user.
pub(crate) fn user_processes() -> Vec<ProcessSample> {
    let uid = current_uid();
    all_pids()
        .into_iter()
        .filter_map(|pid| {
            let bsd: libc::proc_bsdinfo = pid_info(pid, libc::PROC_PIDTBSDINFO)?;
            (bsd.pbi_uid == uid).then(|| sample(pid, &bsd, true))
        })
        .collect()
}

/// The arguments of `pid` from `KERN_PROCARGS2`, which reads only this user's processes.
pub(crate) fn process_args(pid: Pid) -> Option<Vec<String>> {
    let pid = i32::try_from(pid).ok()?;
    let mut max: c_int = 0;
    let mut size = size_of::<c_int>();
    let mut name = [libc::CTL_KERN, libc::KERN_ARGMAX];
    // SAFETY: `max` is a writable `c_int` of `size` bytes.
    let asked = unsafe {
        libc::sysctl(
            name.as_mut_ptr(),
            2,
            (&raw mut max).cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if asked != 0 || max <= 0 {
        return None;
    }
    let mut buffer = vec![0u8; max as usize];
    let mut size = buffer.len();
    let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    // SAFETY: `buffer` is writable for `size` bytes; the kernel sets `size` to what it wrote.
    let asked = unsafe {
        libc::sysctl(
            name.as_mut_ptr(),
            3,
            buffer.as_mut_ptr().cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if asked != 0 {
        return None;
    }
    buffer.truncate(size);
    procargs2(&buffer)
}

/// The arguments in a `KERN_PROCARGS2` record: the count, the executable's path and the NULs
/// that pad it, then that many arguments (the environment follows). `None` when it is short.
fn procargs2(bytes: &[u8]) -> Option<Vec<String>> {
    let count = usize::try_from(i32::from_ne_bytes(bytes.get(..4)?.try_into().ok()?)).ok()?;
    let rest = &bytes[4..];
    let rest = &rest[rest.iter().position(|&byte| byte == 0)?..];
    let rest = &rest[rest
        .iter()
        .position(|&byte| byte != 0)
        .unwrap_or(rest.len())..];
    let args: Vec<String> = rest
        .split(|&byte| byte == 0)
        .take(count)
        .map(|arg| String::from_utf8_lossy(arg).into_owned())
        .collect();
    (args.len() == count && (count == 0 || !rest.is_empty())).then_some(args)
}

/// The working directory of `pid`.
pub(crate) fn working_dir(pid: Pid) -> Option<String> {
    let info: libc::proc_vnodepathinfo = pid_info(pid, libc::PROC_PIDVNODEPATHINFO)?;
    // SAFETY: `vip_path` is a NUL-terminated C string inside its fixed buffer.
    let path = unsafe { CStr::from_ptr(info.pvi_cdir.vip_path.as_ptr().cast()) };
    Some(path.to_string_lossy().into_owned()).filter(|path| !path.is_empty())
}

/// The listening TCP sockets of `pid` (IPv4 and IPv6 separately).
pub(crate) fn listening_ports(pid: Pid) -> Vec<ListeningPort> {
    let Ok(raw) = i32::try_from(pid) else {
        return Vec::new();
    };
    // SAFETY: a null buffer asks for the size of the descriptor list.
    let size =
        unsafe { libc::proc_pidinfo(raw, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
    if size <= 0 {
        return Vec::new();
    }
    let count = size as usize / size_of::<libc::proc_fdinfo>();
    let mut fds = vec![
        libc::proc_fdinfo {
            proc_fd: 0,
            proc_fdtype: 0
        };
        count
    ];
    // SAFETY: `fds` is a writable buffer of `size` bytes.
    let filled =
        unsafe { libc::proc_pidinfo(raw, libc::PROC_PIDLISTFDS, 0, fds.as_mut_ptr().cast(), size) };
    fds.truncate(filled.max(0) as usize / size_of::<libc::proc_fdinfo>());
    fds.iter()
        .filter(|fd| fd.proc_fdtype == libc::PROX_FDTYPE_SOCKET as u32)
        .filter_map(|fd| {
            let mut info = std::mem::MaybeUninit::<SocketFdinfo>::zeroed();
            // SAFETY: `info` is a writable buffer at least as large as `socket_fdinfo`.
            let filled = unsafe {
                libc::proc_pidfdinfo(
                    raw,
                    fd.proc_fd,
                    PROC_PIDFDSOCKETINFO,
                    info.as_mut_ptr().cast(),
                    size_of::<SocketFdinfo>() as c_int,
                )
            };
            if filled <= 0 {
                return None;
            }
            // SAFETY: zero-initialised and partly filled by the kernel: every field is valid.
            let info = unsafe { info.assume_init() };
            if info.psi.kind != SOCKINFO_TCP {
                return None;
            }
            // SAFETY: `kind` says the union holds the TCP member.
            let tcp = unsafe { info.psi.proto.tcp };
            if tcp.state != TSI_S_LISTEN {
                return None;
            }
            let port = u16::from_be(tcp.ini.lport as u16);
            Some(ListeningPort {
                port,
                address: address(&tcp.ini),
                pid,
            })
        })
        .collect()
}

/// The local address of `ini` (`*` for any address).
fn address(ini: &InSockinfo) -> String {
    // The words hold the address bytes in network order, as the kernel stored them.
    let bytes: [u8; 16] = std::array::from_fn(|i| ini.laddr[i / 4].to_ne_bytes()[i % 4]);
    let ip = if ini.vflag & INI_IPV4 != 0 {
        IpAddr::V4(Ipv4Addr::new(bytes[12], bytes[13], bytes[14], bytes[15]))
    } else {
        IpAddr::V6(Ipv6Addr::from(bytes))
    };
    crate::listen_address(ip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn our_own_process_reads_with_its_listening_ports() {
        let v4 = TcpListener::bind("127.0.0.1:0").unwrap();
        let v6 = TcpListener::bind("[::1]:0").unwrap();
        let pid = Pid(std::process::id());
        let ports = listening_ports(pid);
        let find = |port: u16| ports.iter().find(|listening| listening.port == port);
        let ours = find(v4.local_addr().unwrap().port()).expect("the IPv4 listener");
        assert_eq!(ours.address, "127.0.0.1");
        assert_eq!(
            find(v6.local_addr().unwrap().port())
                .expect("the IPv6 listener")
                .address,
            "::1"
        );
        let sample = process(pid).unwrap();
        assert_eq!((sample.pid, sample.uid), (pid, current_uid()));
        assert!(sample.resident > 0 && sample.cpu_ns.is_some() && sample.started_us > 0);
        assert!(sample.path.is_some() && working_dir(pid).is_some());
        assert!(user_processes().iter().any(|process| process.pid == pid));
        let launchd = process(Pid(1)).unwrap();
        assert_eq!(launchd.uid, 0, "launchd belongs to root");
        assert!(
            launchd.path.is_none() && launchd.cpu_ns.is_none(),
            "nothing more of root's"
        );
        assert_eq!(launchd.name, "launchd");
        assert!(
            user_processes()
                .iter()
                .all(|process| process.uid == current_uid())
        );
        assert!(process(Pid(i32::MAX as u32)).is_none(), "no such pid");
        assert!(process(Pid(i32::MAX as u32 + 1)).is_none(), "no pid_t");
        assert!(process(Pid(u32::MAX)).is_none(), "no pid_t");
        assert!(listening_ports(Pid(u32::MAX)).is_empty());
        assert_eq!(working_dir(Pid(u32::MAX)), None);
        let args = process_args(pid).expect("own arguments");
        assert_eq!(args.len(), std::env::args().count());
        assert_eq!(args[1..], std::env::args().skip(1).collect::<Vec<_>>()[..]);
        assert_eq!(process_args(Pid(1)), None, "root's launchd");
        assert_eq!(process_args(Pid(i32::MAX as u32)), None, "no such pid");
    }

    #[test]
    fn a_procargs2_record_gives_its_arguments_without_the_environment() {
        let record = |count: i32, tail: &[u8]| [&count.to_ne_bytes()[..], tail].concat();
        let full = record(
            4,
            b"/A/toolcrab\0\0\0\0toolcrab\0mcp\0--agent\0claude_desktop\0HOME=/u\0",
        );
        assert_eq!(
            procargs2(&full).unwrap(),
            ["toolcrab", "mcp", "--agent", "claude_desktop"]
        );
        assert_eq!(
            procargs2(&record(2, b"/A/x\0a b\0\0HOME=/u\0")).unwrap(),
            ["a b", ""],
            "an empty argument"
        );
        assert_eq!(
            procargs2(&record(0, b"/A/x\0\0")).unwrap(),
            Vec::<String>::new()
        );
        assert_eq!(
            procargs2(&record(3, b"/A/x\0\0a\0")),
            None,
            "fewer than counted"
        );
        assert_eq!(procargs2(&record(1, b"/A/x")), None, "no end of the path");
        assert_eq!(procargs2(&record(-1, b"/A/x\0a\0")), None);
        assert_eq!(procargs2(&[1, 0]), None, "no count");
    }

    /// Prints the listening port numbers of this user (no paths), to compare with
    /// `/usr/sbin/lsof -iTCP -sTCP:LISTEN -nP`:
    /// `cargo test -p toolcrab_platform -- --ignored print_listening_ports --nocapture`.
    #[test]
    #[ignore = "prints this Mac's ports for a manual comparison"]
    fn print_listening_ports() {
        let processes = user_processes();
        let mut ports: Vec<u16> = processes
            .iter()
            .flat_map(|process| listening_ports(process.pid))
            .map(|listening| listening.port)
            .collect();
        ports.sort_unstable();
        ports.dedup();
        println!("{} processes, listening ports {ports:?}", processes.len());
    }
}
