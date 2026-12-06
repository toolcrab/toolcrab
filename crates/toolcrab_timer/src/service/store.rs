//! The timers on disk: `<dir>/timers.json`, written after every change.

use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use toolcrab_core::VersionedFile;

use super::timers::Timers;

const FILE: VersionedFile = VersionedFile {
    version: 1,
    not_this_file: "not a timers file",
    unknown_version: "unknown timers version",
    invalid: "invalid timers",
};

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
    /// another version) is renamed to `timers.json.broken` (`.broken.1`, … when taken), and the
    /// error says so; the caller starts empty.
    pub fn load(&self) -> Result<Timers> {
        let timers = FILE.load(&self.path(), |file: TimersFile| Ok(file.timers))?;
        Ok(timers.unwrap_or_default())
    }

    pub fn save(&self, timers: &Timers) -> Result<()> {
        let file = TimersFile {
            version: FILE.version,
            timers: timers.clone(),
        };
        FILE.save(&self.path(), &file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::timers::tests::at;
    use std::time::Duration;
    use toolcrab_core::testing::{TempDir, assert_mode};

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

    /// A version bump of this store needs a migration path first.
    #[test]
    fn a_file_written_by_a_release_still_loads() {
        const FIXTURE: &str = include_str!("fixtures/timers_v1.json");
        let dir = TempDir::new("timer-released");
        let store = Store::new(dir.path().to_path_buf());
        std::fs::write(store.path(), FIXTURE).unwrap();
        let timers = store.load().unwrap();
        assert_eq!((timers.timers.len(), timers.next_id), (3, 4));
        assert!(timers.get(1).unwrap().is_running() && timers.get(3).unwrap().is_done());
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            1,
            "no .broken file"
        );
        store.save(&timers).unwrap();
        assert_eq!(store.load().unwrap(), timers);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(
                &std::fs::read_to_string(store.path()).unwrap()
            )
            .unwrap(),
            serde_json::from_str::<serde_json::Value>(FIXTURE).unwrap(),
            "every field of the file is read and written back"
        );
    }

    #[test]
    fn a_pin_round_trips_and_is_written_only_when_set() {
        const FIXTURE: &str = include_str!("fixtures/timers_v1.json");
        let dir = TempDir::new("timer-pinned");
        let store = Store::new(dir.path().to_path_buf());
        std::fs::write(store.path(), FIXTURE).unwrap();
        let mut timers = store.load().unwrap();
        assert!(
            timers.timers.iter().all(|timer| !timer.pinned),
            "a file without the field: none pinned"
        );
        timers.set_pinned(3, true, at(0)).unwrap();
        store.save(&timers).unwrap();
        let text = std::fs::read_to_string(store.path()).unwrap();
        assert_eq!(text.matches("\"pinned\"").count(), 1, "{text}");
        assert!(text.contains("\"version\": 1"), "the same version: {text}");
        assert_eq!(store.load().unwrap(), timers);
        timers.set_pinned(3, false, at(0)).unwrap();
        store.save(&timers).unwrap();
        assert!(
            !std::fs::read_to_string(store.path())
                .unwrap()
                .contains("pinned")
        );
    }

    #[test]
    fn a_late_end_base_round_trips_and_is_written_only_when_set() {
        const FIXTURE: &str = include_str!("fixtures/timers_v1.json");
        let dir = TempDir::new("timer-kept-from");
        let store = Store::new(dir.path().to_path_buf());
        std::fs::write(store.path(), FIXTURE).unwrap();
        let mut timers = store.load().unwrap();
        assert!(
            timers.timers.iter().all(|timer| timer.kept_from.is_none()),
            "a file without the field: no base"
        );
        let late = timers.start(Duration::from_secs(1), None, at(0)).unwrap();
        timers.refresh(at(500));
        store.save(&timers).unwrap();
        let text = std::fs::read_to_string(store.path()).unwrap();
        assert_eq!(text.matches("\"kept_from\"").count(), 1, "{text}");
        assert!(text.contains("\"version\": 1"), "the same version: {text}");
        let loaded = store.load().unwrap();
        assert_eq!(loaded, timers);
        assert_eq!(loaded.get(late).unwrap().kept_from, Some(1_000_500_000));
        timers.restart(late, at(600)).unwrap();
        store.save(&timers).unwrap();
        assert!(
            !std::fs::read_to_string(store.path())
                .unwrap()
                .contains("kept_from")
        );
    }

    /// A timer as 0.2.1 reads it: without `pinned` and `kept_from`.
    #[derive(Debug, Deserialize)]
    struct ReleasedTimer {
        id: u32,
        #[serde(flatten)]
        state: crate::service::timers::State,
    }

    #[derive(Debug, Deserialize)]
    struct ReleasedFile {
        version: u32,
        timers: Vec<ReleasedTimer>,
    }

    #[test]
    fn a_file_with_a_pin_and_a_base_still_reads_as_the_released_shape() {
        let dir = TempDir::new("timer-pinned-released");
        let store = Store::new(dir.path().to_path_buf());
        let mut timers = fixture_timers();
        timers.set_pinned(1, true, at(0)).unwrap();
        timers.set_pinned(2, true, at(0)).unwrap();
        timers.start(Duration::from_secs(1), None, at(0)).unwrap();
        timers.refresh(at(500));
        store.save(&timers).unwrap();
        assert!(
            std::fs::read_to_string(store.path())
                .unwrap()
                .contains("kept_from")
        );
        let text = std::fs::read_to_string(store.path()).unwrap();
        let released: ReleasedFile = serde_json::from_str(&text).unwrap();
        assert_eq!(released.version, 1);
        let read: Vec<_> = released
            .timers
            .iter()
            .map(|timer| (timer.id, timer.state))
            .collect();
        let saved: Vec<_> = timers
            .timers
            .iter()
            .map(|timer| (timer.id, timer.state))
            .collect();
        assert_eq!(read, saved);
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

    const FIXTURE: &str = r#"{
  "version": 1,
  "timers": [
    {
      "id": 1,
      "label": "tea",
      "total_ms": 60000,
      "state": "running",
      "ends_at": 1000060000
    },
    {
      "id": 2,
      "label": null,
      "total_ms": 90000,
      "state": "paused",
      "remaining_ms": 80000
    }
  ],
  "next_id": 3
}"#;

    fn fixture_timers() -> Timers {
        let mut timers = Timers::default();
        timers
            .start(Duration::from_secs(60), Some("tea".into()), at(0))
            .unwrap();
        let paused = timers.start(Duration::from_secs(90), None, at(0)).unwrap();
        timers.pause(paused, at(10)).unwrap();
        timers
    }

    #[test]
    fn the_file_is_written_byte_for_byte_as_before_and_is_the_owners_only() {
        let dir = TempDir::new("timer-fixture");
        let store = Store::new(dir.path().join("timer"));
        store.save(&fixture_timers()).unwrap();
        assert_eq!(std::fs::read_to_string(store.path()).unwrap(), FIXTURE);
        assert_mode(&store.path(), 0o600);
        assert_mode(&dir.path().join("timer"), 0o700);
        std::fs::write(store.path(), FIXTURE).unwrap();
        assert_eq!(store.load().unwrap(), fixture_timers());
    }

    #[test]
    fn a_newer_file_next_to_a_broken_copy_goes_to_the_next_number_with_the_whole_message() {
        let dir = TempDir::new("timer-fixture-newer");
        let store = Store::new(dir.path().to_path_buf());
        std::fs::write(dir.path().join("timers.json.broken"), b"older").unwrap();
        let newer = FIXTURE.replace("\"version\": 1", "\"version\": 2");
        std::fs::write(store.path(), &newer).unwrap();
        let path = store.path().display().to_string();
        assert_eq!(
            format!("{:#}", store.load().unwrap_err()),
            format!("moved to {path}.broken.1: broken {path}: unknown timers version 2")
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("timers.json.broken.1")).unwrap(),
            newer
        );
        std::fs::write(store.path(), b"{").unwrap();
        assert_eq!(
            format!("{:#}", store.load().unwrap_err()),
            format!(
                "moved to {path}.broken.2: broken {path}: not a timers file: EOF while parsing \
                 an object at line 1 column 1"
            )
        );
        std::fs::write(store.path(), br#"{"version":1}"#).unwrap();
        assert!(
            format!("{:#}", store.load().unwrap_err()).starts_with(&format!(
                "moved to {path}.broken.3: broken {path}: invalid timers: "
            ))
        );
        assert_eq!(store.load().unwrap(), Timers::default());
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
