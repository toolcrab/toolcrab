//! Keeping the machine awake while "keep awake" is on, through the platform's keep-awake (on
//! macOS a `caffeinate` child). No UI; must not import gpui. It is reached only through
//! [`Spawner`] / [`Child`], so the logic is tested without starting anything.

use std::io;

/// Starts the keep-awake process.
pub trait Spawner: Send {
    fn spawn(&self) -> io::Result<Box<dyn Child>>;
}

/// A started keep-awake process.
pub trait Child: Send {
    /// True once the process has ended (it is then reaped).
    fn has_exited(&mut self) -> bool;
    /// Ends the process we started and reaps it.
    fn stop(&mut self);
}

/// The system's keep-awake ([`toolcrab_platform::keep_awake`]): it also ends by itself when
/// Toolcrab ends, even after a crash.
pub struct SystemAwake;

impl Spawner for SystemAwake {
    fn spawn(&self) -> io::Result<Box<dyn Child>> {
        let guard = toolcrab_platform::keep_awake().map_err(io::Error::other)?;
        Ok(Box::new(Guard(guard)))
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
}

impl Awake {
    pub fn new(spawner: Box<dyn Spawner>) -> Self {
        Self {
            spawner,
            child: None,
        }
    }

    /// True while the keep-awake process runs. A process that ended by itself is noticed here
    /// and the state goes off.
    pub fn is_on(&mut self) -> bool {
        if self.child.as_mut().is_some_and(|child| child.has_exited()) {
            self.child = None;
        }
        self.child.is_some()
    }

    /// Turns keep awake on or off (`None` toggles); returns the real state after it, which is
    /// off when the new process ended at once. On twice starts one process; off without on does
    /// nothing.
    pub fn set(&mut self, on: Option<bool>) -> io::Result<bool> {
        let current = self.is_on();
        let wanted = on.unwrap_or(!current);
        match (current, wanted) {
            (false, true) => self.child = Some(self.spawner.spawn()?),
            (true, false) => {
                if let Some(mut child) = self.child.take() {
                    child.stop();
                }
            }
            _ => {}
        }
        Ok(self.is_on())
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
    use std::sync::{Arc, Mutex};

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
        fn spawn(&self) -> io::Result<Box<dyn Child>> {
            let mut log = self.0.lock().unwrap();
            if log.fail {
                return Err(io::Error::other("the inhibitor refused"));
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
