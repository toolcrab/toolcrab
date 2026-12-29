//! POSIX calls every Unix backend shares: the user id, signalling a process and the local
//! time's offset from UTC.

use std::ffi::c_int;

use anyhow::{Result, bail};

use crate::{Pid, StopMode};

/// The real user id of this process.
pub(crate) fn current_uid() -> u32 {
    // SAFETY: no arguments; it cannot fail.
    unsafe { libc::getuid() }
}

fn signal_of(mode: StopMode) -> c_int {
    match mode {
        StopMode::AskToClose => libc::SIGTERM,
        StopMode::Force => libc::SIGKILL,
    }
}

/// Sends the signal of `mode`. Refuses pid 0 and 1, and a pid that `pid_t` cannot hold (it would
/// turn negative: a process group). A refusal of the system comes back as its [`std::io::Error`].
pub(crate) fn stop(pid: Pid, mode: StopMode) -> Result<()> {
    let raw = i32::try_from(pid).ok().filter(|&raw| raw > 1);
    let Some(raw) = raw else {
        bail!("refusing to signal pid {pid}");
    };
    // SAFETY: a plain system call with a checked pid.
    if unsafe { libc::kill(raw, signal_of(mode)) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

/// Seconds east of UTC of local time at `unix_secs`, from the system's time zone rules; 0 when
/// the system cannot tell.
pub(crate) fn utc_offset(unix_secs: i64) -> i32 {
    let time = unix_secs as libc::time_t;
    // SAFETY: `tm` is plain data that `localtime_r` fills; both pointers live for the call.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let filled = unsafe { libc::localtime_r(&time, &mut tm) };
    if filled.is_null() {
        0
    } else {
        i32::try_from(tm.tm_gmtoff).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_offset_is_within_the_widest_time_zones() {
        for at in [0, 1_700_000_000, 1_800_000_000, -86_400] {
            let offset = utc_offset(at);
            assert!((-12 * 3600..=14 * 3600).contains(&offset), "{at}: {offset}");
            assert_eq!(offset % 60, 0, "whole minutes");
        }
    }

    #[test]
    fn a_child_we_started_can_be_stopped() {
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let pid = Pid(child.id());
        stop(pid, StopMode::AskToClose).unwrap();
        let status = child.wait().unwrap();
        assert!(!status.success());
        let raw = i32::try_from(pid).unwrap();
        // SAFETY: signal 0 only checks that the pid exists; it sends nothing.
        let alive = unsafe { libc::kill(raw, 0) } == 0;
        assert!(!alive, "reaped");
        for pid in [0, 1, i32::MAX as u32 + 1, u32::MAX] {
            for mode in [StopMode::AskToClose, StopMode::Force] {
                let error = stop(Pid(pid), mode).unwrap_err();
                assert_eq!(error.to_string(), format!("refusing to signal pid {pid}"));
            }
        }
    }

    #[test]
    fn a_pid_that_nobody_has_gives_the_errno_of_the_system() {
        let above_every_pid = Pid(i32::MAX as u32);
        for mode in [StopMode::AskToClose, StopMode::Force] {
            let error = stop(above_every_pid, mode).unwrap_err();
            let of_the_system = error.downcast_ref::<std::io::Error>().unwrap();
            assert_eq!(of_the_system.raw_os_error(), Some(libc::ESRCH));
        }
    }

    #[test]
    fn asking_to_close_is_sigterm_and_forcing_is_sigkill() {
        assert_eq!(signal_of(StopMode::AskToClose), 15);
        assert_eq!(signal_of(StopMode::Force), 9);
        assert_eq!(signal_of(StopMode::AskToClose), libc::SIGTERM);
        assert_eq!(signal_of(StopMode::Force), libc::SIGKILL);
    }
}
