//! Keeping the Mac awake: a `caffeinate` child process runs while "keep awake" is on. No UI;
//! must not import gpui. The process is reached only through `Spawner` / `Child`, so the logic
//! is tested without starting anything.

use std::io;
use std::process::Command;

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

/// `/usr/bin/caffeinate -di -w <our pid>`: keeps the display and the system awake, and ends by
/// itself when Toolcrab ends (`-w`), even after a crash.
pub struct Caffeinate;

impl Spawner for Caffeinate {
    fn spawn(&self) -> io::Result<Box<dyn Child>> {
        let child = Command::new("/usr/bin/caffeinate")
            .arg("-di")
            .arg("-w")
            .arg(std::process::id().to_string())
            .spawn()?;
        Ok(Box::new(Process(child)))
    }
}

/// A process this app started; `stop` kills exactly this pid and waits for it.
struct Process(std::process::Child);

impl Child for Process {
    fn has_exited(&mut self) -> bool {
        !matches!(self.0.try_wait(), Ok(None))
    }

    fn stop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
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

    /// Turns keep awake on or off (`None` toggles); returns the new state. On twice starts
    /// one process; off without on does nothing.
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
        Ok(wanted)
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
        pub fail: bool,
    }

    #[derive(Clone, Default)]
    pub(crate) struct FakeSpawner(pub Arc<Mutex<Log>>);

    struct FakeChild(Arc<Mutex<Log>>);

    impl Spawner for FakeSpawner {
        fn spawn(&self) -> io::Result<Box<dyn Child>> {
            let mut log = self.0.lock().unwrap();
            if log.fail {
                return Err(io::Error::other("no caffeinate"));
            }
            log.spawned += 1;
            log.exit = false;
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

    /// Starts and stops the real `caffeinate` (harmless); kills only the pid it started.
    #[test]
    fn the_real_caffeinate_starts_and_stops() {
        let mut awake = Awake::new(Box::new(Caffeinate));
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
