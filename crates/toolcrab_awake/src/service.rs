//! Keeping the machine awake while "keep awake" is on, through the platform's keep-awake (on
//! macOS a `caffeinate` child). No UI; must not import gpui. It is reached only through
//! [`Spawner`] / [`Child`], so the logic is tested without starting anything.

use anyhow::Result;
use toolcrab_core::fault::{Cause, Fault};

/// Starts the keep-awake process.
pub trait Spawner: Send {
    /// An error is already logged with its detail.
    fn spawn(&self) -> Result<Box<dyn Child>>;
}

/// Why keep awake did not switch on, or did not stay on, as far as a person can be told.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// This session offers nothing that keeps the machine awake.
    NoWay,
    /// The system was asked and said no, or ended it at once.
    Refused,
    NoPermission,
    TimedOut,
    /// Anything else; the log has the detail.
    Unexpected,
    /// It was on, and nobody here switched it off.
    EndedByItself,
}

impl Problem {
    pub fn of(error: &anyhow::Error) -> Self {
        if toolcrab_platform::is_unsupported(error) {
            return Self::NoWay;
        }
        if error.is::<toolcrab_platform::KeepAwakeRefused>() {
            return Self::Refused;
        }
        match Fault::of(error).cause {
            Cause::NoPermission => Self::NoPermission,
            Cause::TimedOut => Self::TimedOut,
            Cause::FileGone => Self::NoWay,
            Cause::DiskFull | Cause::Busy | Cause::Other => Self::Unexpected,
        }
    }
}

/// How a started keep-awake ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// By a switch-off: the user, a command or the module's stop.
    Asked,
    /// By itself, before its switch-on returned.
    AtOnce,
    /// By itself, after it was on.
    Later,
}

impl End {
    /// What a person is told of it; `None` for an end that was asked for.
    fn problem(self) -> Option<Problem> {
        match self {
            Self::Asked => None,
            Self::AtOnce => Some(Problem::Refused),
            Self::Later => Some(Problem::EndedByItself),
        }
    }
}

/// The last switch-on, when it failed or did not last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Failure {
    pub problem: Problem,
    /// Counts the failures of this run, so a new one differs from the one before.
    pub number: u64,
}

/// A started keep-awake process.
pub trait Child: Send {
    /// True once the process has ended (it is then reaped); an end by itself is then logged.
    fn has_exited(&mut self) -> bool;
    /// Ends the process we started and reaps it.
    fn stop(&mut self);
}

/// The system's keep-awake ([`toolcrab_platform::keep_awake`]): it also ends by itself when
/// Toolcrab ends, even after a crash.
pub struct SystemAwake;

impl Spawner for SystemAwake {
    fn spawn(&self) -> Result<Box<dyn Child>> {
        Ok(Box::new(Guard(toolcrab_platform::keep_awake()?)))
    }
}

/// A keep-awake guard of the platform.
struct Guard(Box<dyn toolcrab_platform::AwakeGuard>);

impl Child for Guard {
    fn has_exited(&mut self) -> bool {
        self.0.has_ended()
    }

    fn stop(&mut self) {
        self.0.end();
    }
}

/// Keep awake on or off. Off at every start; not saved.
pub struct Awake {
    spawner: Box<dyn Spawner>,
    child: Option<Box<dyn Child>>,
    failure: Option<Failure>,
    failures: u64,
}

impl Awake {
    pub fn new(spawner: Box<dyn Spawner>) -> Self {
        Self {
            spawner,
            child: None,
            failure: None,
            failures: 0,
        }
    }

    /// Why the last switch-on failed or did not last, until one succeeds or keep awake is
    /// switched off. An end by itself shows here once [`Self::is_on`] noticed it.
    pub fn failure(&self) -> Option<Failure> {
        self.failure
    }

    fn failed(&mut self, problem: Problem) {
        self.failures += 1;
        self.failure = Some(Failure {
            problem,
            number: self.failures,
        });
    }

    /// True while the keep-awake process runs. A process that ended by itself is noticed here
    /// and the state goes off, with a [`Self::failure`].
    pub fn is_on(&mut self) -> bool {
        self.still_on(End::Later)
    }

    /// [`Self::is_on`]; a process found ended has ended as `end` says.
    fn still_on(&mut self, end: End) -> bool {
        if self.child.as_mut().is_some_and(|child| child.has_exited()) {
            self.child = None;
            self.ended(end);
        }
        self.child.is_some()
    }

    fn ended(&mut self, end: End) {
        match end.problem() {
            Some(problem) => self.failed(problem),
            None => self.failure = None,
        }
    }

    /// Turns keep awake on or off (`None` toggles); returns the real state after it, which is
    /// off when the new process ended at once. On twice starts one process; off without on only
    /// clears [`Self::failure`].
    pub fn set(&mut self, on: Option<bool>) -> Result<bool> {
        let current = self.is_on();
        let wanted = on.unwrap_or(!current);
        if !wanted {
            if let Some(mut child) = self.child.take() {
                child.stop();
            }
            self.ended(End::Asked);
            return Ok(false);
        }
        if current {
            return Ok(true);
        }
        match self.spawner.spawn() {
            Ok(child) => {
                self.child = Some(child);
                self.failure = None;
                Ok(self.still_on(End::AtOnce))
            }
            Err(error) => {
                self.failed(Problem::of(&error));
                Err(error)
            }
        }
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        let _ = self.set(Some(false));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::{self, ErrorKind};
    use std::sync::{Arc, Mutex};

    use anyhow::anyhow;
    use toolcrab_platform::{KeepAwakeRefused, Unsupported};

    /// What the fake spawner saw.
    #[derive(Default)]
    pub(crate) struct Log {
        pub spawned: usize,
        pub stopped: usize,
        /// Makes the current fake process end by itself.
        pub exit: bool,
        /// Makes every new fake process end at once.
        pub exit_at_once: bool,
        pub fail: bool,
    }

    #[derive(Clone, Default)]
    pub(crate) struct FakeSpawner(pub Arc<Mutex<Log>>);

    struct FakeChild(Arc<Mutex<Log>>);

    impl Spawner for FakeSpawner {
        fn spawn(&self) -> Result<Box<dyn Child>> {
            let mut log = self.0.lock().unwrap();
            if log.fail {
                return Err(
                    anyhow!("org.example.Error: denied (os error 13)").context(KeepAwakeRefused)
                );
            }
            log.spawned += 1;
            log.exit = log.exit_at_once;
            Ok(Box::new(FakeChild(self.0.clone())))
        }
    }

    impl Child for FakeChild {
        fn has_exited(&mut self) -> bool {
            self.0.lock().unwrap().exit
        }

        fn stop(&mut self) {
            self.0.lock().unwrap().stopped += 1;
        }
    }

    fn awake() -> (Awake, FakeSpawner) {
        let spawner = FakeSpawner::default();
        (Awake::new(Box::new(spawner.clone())), spawner)
    }

    #[test]
    fn on_twice_starts_one_process_and_off_stops_it() {
        let (mut awake, spawner) = awake();
        assert!(!awake.is_on(), "off at start");
        assert!(awake.set(Some(true)).unwrap());
        assert!(awake.set(Some(true)).unwrap());
        assert_eq!(spawner.0.lock().unwrap().spawned, 1);
        assert!(!awake.set(Some(false)).unwrap());
        assert_eq!(spawner.0.lock().unwrap().stopped, 1);
        assert!(!awake.is_on());
    }

    #[test]
    fn off_without_on_does_nothing() {
        let (mut awake, spawner) = awake();
        assert!(!awake.set(Some(false)).unwrap());
        let log = spawner.0.lock().unwrap();
        assert_eq!((log.spawned, log.stopped), (0, 0));
    }

    #[test]
    fn toggling_switches_each_time() {
        let (mut awake, spawner) = awake();
        assert!(awake.set(None).unwrap());
        assert!(!awake.set(None).unwrap());
        assert!(awake.set(None).unwrap());
        let log = spawner.0.lock().unwrap();
        assert_eq!((log.spawned, log.stopped), (2, 1));
    }

    #[test]
    fn a_process_that_ends_by_itself_turns_the_state_off() {
        let (mut awake, spawner) = awake();
        awake.set(Some(true)).unwrap();
        spawner.0.lock().unwrap().exit = true;
        assert!(!awake.is_on());
        assert!(awake.set(None).unwrap(), "a toggle now starts a new one");
        assert_eq!(spawner.0.lock().unwrap().spawned, 2);
        assert_eq!(
            spawner.0.lock().unwrap().stopped,
            0,
            "the dead one is not killed"
        );
    }

    #[test]
    fn a_process_that_ends_at_once_reads_off_and_each_toggle_starts_exactly_one() {
        let (mut awake, spawner) = awake();
        spawner.0.lock().unwrap().exit_at_once = true;
        for round in 1..=3 {
            assert!(!awake.set(None).unwrap(), "round {round}: the real state");
            assert!(!awake.is_on());
            let log = spawner.0.lock().unwrap();
            assert_eq!((log.spawned, log.stopped), (round, 0));
        }
        assert!(!awake.set(Some(true)).unwrap());
        assert!(!awake.set(Some(false)).unwrap(), "off does not start one");
        let log = spawner.0.lock().unwrap();
        assert_eq!((log.spawned, log.stopped), (4, 0));
    }

    #[test]
    fn a_failed_start_stays_off_and_reports() {
        let (mut awake, spawner) = awake();
        spawner.0.lock().unwrap().fail = true;
        assert!(awake.set(Some(true)).is_err());
        assert!(!awake.is_on());
    }

    fn refused(number: u64) -> Option<Failure> {
        Some(Failure {
            problem: Problem::Refused,
            number,
        })
    }

    #[test]
    fn a_failure_stays_until_a_good_start_or_a_switch_off_and_each_has_its_number() {
        let (mut awake, spawner) = awake();
        assert_eq!(awake.failure(), None);
        spawner.0.lock().unwrap().fail = true;
        assert!(awake.set(None).is_err());
        assert_eq!(awake.failure(), refused(1));
        assert!(!awake.is_on());
        assert_eq!(awake.failure(), refused(1), "reading the state keeps it");
        assert!(awake.set(Some(true)).is_err());
        assert_eq!(awake.failure(), refused(2), "a second one is a new one");
        assert!(!awake.set(Some(false)).unwrap());
        assert_eq!(awake.failure(), None, "switched off");
        assert!(awake.set(None).is_err());
        assert_eq!(awake.failure(), refused(3));
        spawner.0.lock().unwrap().fail = false;
        assert!(awake.set(None).unwrap());
        assert_eq!(awake.failure(), None, "a good start");
        assert!(!awake.set(None).unwrap());
        assert_eq!(awake.failure(), None, "a normal switch-off is no failure");
    }

    fn ended_by_itself(number: u64) -> Option<Failure> {
        Some(Failure {
            problem: Problem::EndedByItself,
            number,
        })
    }

    #[test]
    fn only_an_end_nobody_asked_for_is_a_problem() {
        assert_eq!(End::Asked.problem(), None);
        assert_eq!(End::AtOnce.problem(), Some(Problem::Refused));
        assert_eq!(End::Later.problem(), Some(Problem::EndedByItself));
    }

    #[test]
    fn a_process_that_ends_at_once_was_refused_and_one_that_ends_later_ended_by_itself() {
        let (mut awake, spawner) = awake();
        spawner.0.lock().unwrap().exit_at_once = true;
        assert!(!awake.set(Some(true)).unwrap());
        assert_eq!(awake.failure(), refused(1));
        assert!(!awake.is_on());
        assert_eq!(awake.failure(), refused(1), "looking again keeps the cause");
        spawner.0.lock().unwrap().exit_at_once = false;
        assert!(awake.set(Some(true)).unwrap());
        assert_eq!(awake.failure(), None);
        spawner.0.lock().unwrap().exit = true;
        assert!(!awake.is_on());
        assert_eq!(awake.failure(), ended_by_itself(2));
        assert!(!awake.is_on());
        assert_eq!(awake.failure(), ended_by_itself(2), "told once");
    }

    #[test]
    fn an_end_that_was_asked_for_leaves_no_failure() {
        for off in [Some(false), None] {
            let (mut awake, spawner) = awake();
            awake.set(Some(true)).unwrap();
            assert!(!awake.set(off).unwrap());
            spawner.0.lock().unwrap().exit = true;
            assert!(!awake.is_on());
            assert_eq!(awake.failure(), None, "{off:?}");
        }
    }

    #[test]
    fn a_switch_after_an_end_nobody_noticed_leaves_no_failure() {
        for (switch, on, spawned) in [(Some(false), false, 1), (Some(true), true, 2)] {
            let (mut awake, spawner) = awake();
            awake.set(Some(true)).unwrap();
            spawner.0.lock().unwrap().exit = true;
            assert_eq!(awake.set(switch).unwrap(), on);
            assert_eq!(awake.failure(), None, "{switch:?}");
            assert_eq!(awake.is_on(), on);
            assert_eq!(awake.failure(), None, "{switch:?}, looked again");
            let log = spawner.0.lock().unwrap();
            assert_eq!((log.spawned, log.stopped), (spawned, 0), "{switch:?}");
        }
    }

    #[test]
    fn switching_on_while_on_replaces_nothing_and_is_no_failure() {
        let (mut awake, spawner) = awake();
        awake.set(Some(true)).unwrap();
        assert!(awake.set(Some(true)).unwrap());
        assert_eq!(awake.failure(), None);
        spawner.0.lock().unwrap().exit = true;
        assert!(!awake.is_on());
        assert_eq!(awake.failure(), ended_by_itself(1), "the one process ended");
    }

    #[test]
    fn each_error_is_the_problem_a_person_can_be_told() {
        let os = |kind| anyhow::Error::from(io::Error::new(kind, "raw"));
        for (error, problem) in [
            (Unsupported("keeping awake").into(), Problem::NoWay),
            (
                os(ErrorKind::Other).context(Unsupported("keeping awake")),
                Problem::NoWay,
            ),
            (KeepAwakeRefused.into(), Problem::Refused),
            (
                os(ErrorKind::PermissionDenied).context(KeepAwakeRefused),
                Problem::Refused,
            ),
            (os(ErrorKind::NotFound), Problem::NoWay),
            (os(ErrorKind::PermissionDenied), Problem::NoPermission),
            (
                os(ErrorKind::TimedOut).context("the bus"),
                Problem::TimedOut,
            ),
            (os(ErrorKind::WouldBlock), Problem::Unexpected),
            (os(ErrorKind::ResourceBusy), Problem::Unexpected),
            (anyhow!("raw"), Problem::Unexpected),
        ] {
            assert_eq!(Problem::of(&error), problem, "{error:#}");
        }
    }

    #[test]
    fn dropping_it_stops_the_process() {
        let (mut awake, spawner) = awake();
        awake.set(Some(true)).unwrap();
        drop(awake);
        assert_eq!(spawner.0.lock().unwrap().stopped, 1);
    }

    /// Starts and stops the real keep-awake (on macOS `caffeinate`, harmless); ends only what it
    /// started.
    #[test]
    #[cfg_attr(
        target_os = "linux",
        ignore = "it would hold an inhibition on the session bus"
    )]
    fn the_real_keep_awake_starts_and_stops() {
        let mut awake = Awake::new(Box::new(SystemAwake));
        match awake.set(Some(true)) {
            Ok(on) => assert!(on && awake.is_on()),
            Err(error) => return eprintln!("skipped: {error}"),
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(awake.is_on(), "still running");
        assert!(!awake.set(Some(false)).unwrap());
        assert!(!awake.is_on());
    }
}
