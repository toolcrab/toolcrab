//! Portable process ids and how to stop a process.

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
