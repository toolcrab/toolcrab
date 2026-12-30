//! The system side of [`super::procfs`]: `/proc`, the clock ticks and the boot time.

use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use super::procfs::{self, Clock, Dir, ProcFs};
use crate::unix::current_uid;
use crate::{ListeningPort, Pid, ProcessSample, Support};

fn proc() -> Dir {
    Dir(PathBuf::from("/proc"))
}

/// `None` when the clock ticks or the boot time cannot be read.
fn clock() -> Option<Clock> {
    static CLOCK: OnceLock<Option<Clock>> = OnceLock::new();
    *CLOCK.get_or_init(|| {
        // SAFETY: a plain query without pointers.
        let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        Some(Clock {
            ticks_per_second: NonZeroU64::new(u64::try_from(ticks).ok()?)?,
            boot_us: procfs::boot_us(&proc().read("stat")?)?,
        })
    })
}

pub(crate) fn support() -> Support {
    if clock().is_some() && procfs::readable(&proc()) {
        Support::Available
    } else {
        Support::Absent
    }
}

pub(crate) fn user_processes() -> Vec<ProcessSample> {
    clock().map_or_else(Vec::new, |clock| {
        procfs::user_processes(&proc(), clock, current_uid())
    })
}

pub(crate) fn process(pid: Pid) -> Option<ProcessSample> {
    procfs::process(&proc(), clock()?, current_uid(), pid)
}

pub(crate) fn listening_ports(pid: Pid) -> Vec<ListeningPort> {
    procfs::listening_ports(&proc(), pid)
}

pub(crate) fn process_args(pid: Pid) -> Option<Vec<String>> {
    procfs::process_args(&proc(), pid)
}

pub(crate) fn appimage(pid: Pid) -> Option<PathBuf> {
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.into());
    procfs::appimage(&proc(), pid, real, Path::is_file).map(|file| real(&file))
}

pub(crate) fn working_dir(pid: Pid) -> Option<String> {
    procfs::working_dir(&proc(), pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn our_own_process_and_a_child_read_from_proc() {
        assert_eq!(support(), Support::Available);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let pid = Pid(std::process::id());
        let ours = process(pid).unwrap();
        assert_eq!((ours.pid, ours.uid), (pid, current_uid()));
        assert!(ours.resident > 0 && ours.cpu_ns.is_some() && ours.path.is_some());
        let now_us = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_micros() as i64;
        assert!(ours.started_us > 0 && ours.started_us <= now_us + 1_000_000);
        assert!(working_dir(pid).is_some());
        let args = process_args(pid).expect("own command line");
        assert!(!args.is_empty() && !args[0].is_empty(), "{args:?}");
        assert!(
            listening_ports(pid)
                .iter()
                .any(|listening| listening.port == port && listening.address == "127.0.0.1")
        );
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let child_pid = Pid(child.id());
        let listed = user_processes();
        let found = listed.iter().find(|process| process.pid == child_pid);
        let _ = child.kill();
        let _ = child.wait();
        let found = found.expect("the child is listed");
        assert_eq!((found.ppid, found.name.as_str()), (pid, "sleep"));
        assert!(listed.iter().all(|process| process.uid == current_uid()));
        let init = process(Pid(1)).unwrap();
        assert_eq!(init.ppid, Pid(0));
        assert!(process(Pid(u32::MAX)).is_none());
    }
}
