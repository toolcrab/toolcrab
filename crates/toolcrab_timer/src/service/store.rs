//! The timers on disk: `<dir>/timers.json`, written after every change.

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use toolcrab_core::{move_aside, write_atomically};

use super::timers::Timers;

const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct TimersFile {
    version: u32,
    #[serde(flatten)]
    timers: Timers,
}

#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn path(&self) -> PathBuf {
        self.dir.join("timers.json")
    }

    /// The saved timers. A missing file gives none. A broken file (unreadable, not JSON,
    /// another version) is renamed to `timers.json.broken` (`.broken.1`, … when taken), and the error says so; the caller
    /// starts empty.
    pub fn load(&self) -> Result<Timers> {
        let path = self.path();
        let loaded = match fs::read(&path) {
            Ok(bytes) => parse(&bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Timers::default());
            }
            Err(error) => Err(anyhow::Error::from(error).context("cannot read the file")),
        };
        let error = match loaded {
            Ok(timers) => return Ok(timers),
            Err(error) => error.context(format!("broken {}", path.display())),
        };
        match move_aside(&path) {
            Ok(broken) => Err(error.context(format!("moved to {}", broken.display()))),
            Err(rename_error) => {
                Err(error.context(format!("cannot move it aside: {rename_error}")))
            }
        }
    }

    pub fn save(&self, timers: &Timers) -> Result<()> {
        let file = TimersFile {
            version: VERSION,
            timers: timers.clone(),
        };
        write_atomically(&self.path(), &serde_json::to_vec_pretty(&file)?)
    }
}

fn parse(bytes: &[u8]) -> Result<Timers> {
    #[derive(Deserialize)]
    struct Version {
        version: u32,
    }
    let Version { version } = serde_json::from_slice(bytes).context("not a timers file")?;
    if version != VERSION {
        bail!("unknown timers version {version}");
    }
    let file: TimersFile = serde_json::from_slice(bytes).context("invalid timers")?;
    Ok(file.timers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::timers::tests::at;
    use std::time::Duration;
    use toolcrab_core::testing::TempDir;

    #[test]
    fn timers_round_trip_in_every_state() {
        let dir = TempDir::new("timer-store");
        let store = Store::new(dir.path().join("timer"));
        assert_eq!(store.load().unwrap(), Timers::default(), "no file yet");
        let mut timers = Timers::default();
        let running = timers
            .start(Duration::from_secs(60), Some("tea".into()), at(0))
            .unwrap();
        let paused = timers.start(Duration::from_secs(90), None, at(0)).unwrap();
        timers.pause(paused, at(10)).unwrap();
        let done = timers.start(Duration::from_secs(1), None, at(0)).unwrap();
        timers.refresh(at(5));
        store.save(&timers).unwrap();
        let loaded = store.load().unwrap();
        assert_eq!(loaded, timers);
        assert!(loaded.get(running).unwrap().is_running() && loaded.get(done).unwrap().is_done());
        assert_eq!(loaded.next_id, 4);
        let text = std::fs::read_to_string(store.path()).unwrap();
        assert!(text.contains("\"version\": 1"), "{text}");
    }

    #[test]
    fn broken_and_newer_files_are_moved_aside_and_give_no_timers() {
        for content in [
            b"garbage".as_slice(),
            br#"{"version":2,"timers":[],"next_id":1}"#.as_slice(),
            br#"{"version":1,"timers":[{"id":"x"}],"next_id":1}"#.as_slice(),
        ] {
            let dir = TempDir::new("timer-broken");
            let store = Store::new(dir.path().to_path_buf());
            std::fs::write(store.path(), content).unwrap();
            assert!(format!("{:#}", store.load().unwrap_err()).contains("moved to"));
            assert_eq!(
                std::fs::read(dir.path().join("timers.json.broken")).unwrap(),
                content
            );
            assert_eq!(store.load().unwrap(), Timers::default());
        }
    }

    #[test]
    fn a_later_broken_file_never_replaces_an_earlier_broken_copy() {
        let dir = TempDir::new("timer-broken-twice");
        let store = Store::new(dir.path().to_path_buf());
        for content in [b"one", b"two"] {
            std::fs::write(store.path(), content).unwrap();
            store.load().unwrap_err();
        }
        let copy = |name: &str| std::fs::read(dir.path().join(name)).unwrap();
        assert_eq!(copy("timers.json.broken"), b"one");
        assert_eq!(copy("timers.json.broken.1"), b"two");
    }
}
