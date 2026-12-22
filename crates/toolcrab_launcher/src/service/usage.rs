//! How often and when each item was opened, saved as one JSON file.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use toolcrab_core::VersionedFile;

const FILE: VersionedFile = VersionedFile {
    version: 1,
    not_this_file: "not a launcher usage file",
    unknown_version: "unknown launcher usage version",
    invalid: "invalid launcher usage",
};

#[derive(Serialize, Deserialize)]
struct UsageFile {
    version: u32,
    items: BTreeMap<String, Used>,
}

/// The opens of one item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Used {
    pub count: u32,
    /// Unix seconds.
    pub last_used: u64,
}

/// The opens of all items by `Item::key`. An item that is gone keeps its entry: it may come
/// back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Usage {
    items: BTreeMap<String, Used>,
}

impl Usage {
    /// The usage saved at `path`. A missing file gives none. A broken file (unreadable, not
    /// JSON, another version) is renamed to `<name>.broken` (`.broken.1`, … when taken), and
    /// the error says so; the caller starts with `Usage::default()`.
    pub fn load(path: &Path) -> Result<Self> {
        let usage = FILE.load(path, |file: UsageFile| Ok(Self { items: file.items }))?;
        Ok(usage.unwrap_or_default())
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let file = UsageFile {
            version: FILE.version,
            items: self.items.clone(),
        };
        FILE.save(path, &file)
    }

    /// Counts one open of `key` at `now` (unix seconds). The count stops at `u32::MAX`.
    pub fn record(&mut self, key: &str, now: u64) {
        let used = self.items.entry(key.to_string()).or_insert(Used {
            count: 0,
            last_used: now,
        });
        used.count = used.count.saturating_add(1);
        used.last_used = now;
    }

    /// `None` for an item that was never opened.
    pub fn get(&self, key: &str) -> Option<Used> {
        self.items.get(key).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use toolcrab_core::testing::{TempDir, assert_mode};

    const FIXTURE: &str = include_str!("fixtures/usage_v1.json");

    #[test]
    fn a_missing_file_is_empty_and_is_not_created() {
        let dir = TempDir::new("launcher-usage-missing");
        let path = dir.path().join("launcher/usage.json");
        assert_eq!(Usage::load(&path).unwrap(), Usage::default());
        assert!(!path.exists());
    }

    #[test]
    fn opens_are_counted_and_round_trip() {
        let dir = TempDir::new("launcher-usage-round-trip");
        let path = dir.path().join("launcher/usage.json");
        let mut usage = Usage::default();
        assert_eq!(usage.get("a"), None);
        usage.record("a", 100);
        usage.record("b", 150);
        usage.record("a", 200);
        let used = |count, last_used| Some(Used { count, last_used });
        assert_eq!(usage.get("a"), used(2, 200));
        assert_eq!(usage.get("b"), used(1, 150));
        usage.record("a", 50);
        assert_eq!(usage.get("a"), used(3, 50), "the clock was moved back");
        usage.save(&path).unwrap();
        assert_eq!(Usage::load(&path).unwrap(), usage);
        assert_mode(&path, 0o600);
    }

    #[test]
    fn the_count_stops_at_its_maximum() {
        let dir = TempDir::new("launcher-usage-max");
        let path = dir.path().join("usage.json");
        let text = r#"{"version":1,"items":{"a":{"count":4294967294,"last_used":1}}}"#;
        std::fs::write(&path, text).unwrap();
        let mut usage = Usage::load(&path).unwrap();
        for now in [2, 3] {
            usage.record("a", now);
            let expected = Used {
                count: u32::MAX,
                last_used: now,
            };
            assert_eq!(usage.get("a"), Some(expected));
        }
        usage.save(&path).unwrap();
        assert_eq!(Usage::load(&path).unwrap(), usage);
    }

    /// A version bump of this store needs a migration path first.
    #[test]
    fn a_file_written_by_a_release_still_loads() {
        let dir = TempDir::new("launcher-usage-released");
        let path = dir.path().join("usage.json");
        std::fs::write(&path, FIXTURE).unwrap();
        let usage = Usage::load(&path).unwrap();
        assert_eq!(usage.items.len(), 3);
        let expected = Used {
            count: 42,
            last_used: 1_797_811_200,
        };
        assert_eq!(usage.get("com.apple.Safari"), Some(expected));
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            1,
            "no .broken file"
        );
        usage.save(&path).unwrap();
        let json = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
        assert_eq!(
            json(&std::fs::read_to_string(&path).unwrap()),
            json(FIXTURE),
            "every field of the file is read and written back"
        );
    }

    #[test]
    fn broken_and_newer_files_are_moved_aside() {
        for content in [
            "",
            "garbage",
            r#"{"items":{}}"#,
            r#"{"version":1}"#,
            r#"{"version":2,"items":{}}"#,
            r#"{"version":1,"items":{"a":{"count":-1,"last_used":1}}}"#,
            r#"{"version":1,"items":{"a":{"count":4294967296,"last_used":1}}}"#,
        ] {
            let dir = TempDir::new("launcher-usage-broken");
            let path = dir.path().join("usage.json");
            std::fs::write(&path, content).unwrap();
            let error = format!("{:#}", Usage::load(&path).unwrap_err());
            assert!(error.contains("moved to"), "{content}: {error}");
            assert_eq!(
                std::fs::read_to_string(dir.path().join("usage.json.broken")).unwrap(),
                content
            );
            assert_eq!(Usage::load(&path).unwrap(), Usage::default(), "{content}");
        }
    }
}
