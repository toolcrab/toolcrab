//! How often and when each item and each file was opened, saved as one JSON file.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use toolcrab_core::VersionedFile;

use super::FILE_KEY;

/// The most files whose uses are kept.
pub const MAX_FILES: usize = 500;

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

/// The opens of all items by [`crate::service::Item::key`] and of files by
/// [`crate::service::file_key`]. An app that is gone keeps its entry: it may come back. Of the
/// files only the [`MAX_FILES`] used last are kept.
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

    /// Counts one open of `key` at `now` (unix seconds). The count stops at `u32::MAX`. A new
    /// file over [`MAX_FILES`] takes the place of the one used longest ago.
    pub fn record(&mut self, key: &str, now: u64) {
        if key.starts_with(FILE_KEY) && !self.items.contains_key(key) {
            self.make_room_for_a_file();
        }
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

    /// The paths of the files that were opened, in no useful order.
    pub fn files(&self) -> impl Iterator<Item = &Path> {
        self.items
            .keys()
            .filter_map(|key| key.strip_prefix(FILE_KEY))
            .map(Path::new)
    }

    /// Drops the entry of `key`; false when there was none.
    pub fn forget(&mut self, key: &str) -> bool {
        self.items.remove(key).is_some()
    }

    /// Drops the files that are under none of `folders`; false when there were none. Compares
    /// whole path components and looks at no disk.
    pub fn forget_files_outside(&mut self, folders: &[PathBuf]) -> bool {
        let before = self.items.len();
        self.items.retain(|key, _| {
            key.strip_prefix(FILE_KEY)
                .map(Path::new)
                .is_none_or(|file| folders.iter().any(|folder| file.starts_with(folder)))
        });
        self.items.len() < before
    }

    /// Drops the files that are under one of `removed` and under none of `kept`; false when there
    /// were none. Compares as [`Usage::forget_files_outside`] does.
    pub fn forget_files_under(&mut self, removed: &[PathBuf], kept: &[PathBuf]) -> bool {
        let before = self.items.len();
        self.items.retain(|key, _| {
            let Some(file) = key.strip_prefix(FILE_KEY).map(Path::new) else {
                return true;
            };
            let is_under = |folders: &[PathBuf]| folders.iter().any(|dir| file.starts_with(dir));
            !is_under(removed) || is_under(kept)
        });
        self.items.len() < before
    }

    fn make_room_for_a_file(&mut self) {
        let mut files: Vec<(u64, String)> = self
            .items
            .iter()
            .filter(|(key, _)| key.starts_with(FILE_KEY))
            .map(|(key, used)| (used.last_used, key.clone()))
            .collect();
        let excess = (files.len() + 1).saturating_sub(MAX_FILES);
        if excess == 0 {
            return;
        }
        files.sort_unstable();
        for (_, key) in &files[..excess] {
            self.items.remove(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::{action_key, file_key};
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
    fn the_file_used_longest_ago_makes_room_and_apps_and_actions_never_go() {
        let mut usage = Usage::default();
        for n in 0..MAX_FILES + 100 {
            usage.record(&format!("app{n}"), 1);
            usage.record(&action_key(&n.to_string()), 1);
        }
        let key = |n: usize| file_key(Path::new(&format!("/d/{n}"))).unwrap();
        for n in 0..MAX_FILES {
            usage.record(&key(n), 1000 + n as u64);
        }
        usage.record(&key(0), 9000);
        assert_eq!(
            usage.files().count(),
            MAX_FILES,
            "a known file needs no room"
        );

        usage.record(&key(MAX_FILES), 9001);
        assert_eq!(usage.files().count(), MAX_FILES);
        assert_eq!(usage.get(&key(1)), None, "used longest ago");
        for kept in [0, 2, MAX_FILES] {
            assert!(usage.get(&key(kept)).is_some(), "{kept}");
        }
        usage.record(&key(1), 5);
        assert!(usage.get(&key(1)).is_some(), "the clock was moved back");
        assert_eq!(usage.get(&key(2)), None);
        assert_eq!(usage.items.len(), 2 * (MAX_FILES + 100) + MAX_FILES);
    }

    #[test]
    fn a_saved_file_with_too_many_files_shrinks_at_the_next_new_one() {
        let used = |last_used| Used {
            count: 1,
            last_used,
        };
        let mut usage = Usage {
            items: (0..MAX_FILES as u64 + 7)
                .map(|n| (format!("file:/d/{n}"), used(n)))
                .collect(),
        };
        usage.record("file:/new", 9000);
        assert_eq!(usage.files().count(), MAX_FILES);
        assert_eq!(usage.get("file:/d/7"), None);
        assert!(usage.get("file:/d/8").is_some());
    }

    #[test]
    fn the_files_outside_the_folders_are_forgotten_and_nothing_else() {
        let mut full = Usage::default();
        for key in [
            "file:/a/do/x",
            "file:/a/do/in/y",
            "file:/a/doc/z",
            "file:/b/x",
            "/a/do/app",
            "action:/a/do/x",
        ] {
            full.record(key, 1);
        }
        let left = |folders: &[&str]| {
            let mut usage = full.clone();
            let folders: Vec<_> = folders.iter().map(PathBuf::from).collect();
            let forgot = usage.forget_files_outside(&folders);
            assert_eq!(forgot, usage != full);
            assert!(usage.get("/a/do/app").is_some());
            assert!(usage.get("action:/a/do/x").is_some());
            let files = usage.files().map(|file| file.to_str().unwrap().to_string());
            files.collect::<Vec<_>>()
        };
        assert_eq!(left(&["/a", "/b"]).len(), 4);
        assert_eq!(left(&["/a/do"]), ["/a/do/in/y", "/a/do/x"]);
        assert_eq!(left(&["/a/do/in", "/b"]), ["/a/do/in/y", "/b/x"]);
        assert!(left(&["/a/d", "/c"]).is_empty());
        assert!(left(&[]).is_empty());
    }

    #[test]
    fn the_files_under_a_removed_folder_are_forgotten_unless_another_one_covers_them() {
        let all = ["/a/do/in/y", "/a/do/x", "/a/doc/z", "/real/r"];
        let mut full = Usage::default();
        for file in all {
            full.record(&format!("file:{file}"), 1);
        }
        for key in ["/a/do/app", "action:/a/do/x"] {
            full.record(key, 1);
        }
        type Paths<'a> = &'a [&'a str];
        let cases: [(&str, Paths, Paths, Paths); 8] = [
            ("removed", &["/a/do"], &[], &["/a/doc/z", "/real/r"]),
            ("nothing removed", &[], &[], &all),
            ("never opened", &["/a/d", "/c"], &[], &all),
            ("the outer one stays", &["/a/do"], &["/a"], &all),
            (
                "the inner one stays",
                &["/a"],
                &["/a/do/in"],
                &["/a/do/in/y", "/real/r"],
            ),
            ("listed again", &["/a/do/"], &["/a/do"], &all),
            ("a link and its target", &["/link", "/real"], &[], &all[..3]),
            ("a kept link", &["/real"], &["/link", "/real"], &all),
        ];
        for (case, removed, kept, left) in cases {
            let paths = |of: &[&str]| of.iter().map(PathBuf::from).collect::<Vec<_>>();
            let mut usage = full.clone();
            let forgot = usage.forget_files_under(&paths(removed), &paths(kept));
            assert_eq!(forgot, usage != full, "{case}");
            assert_eq!(usage.files().collect::<Vec<_>>(), paths(left), "{case}");
            assert!(usage.get("/a/do/app").is_some(), "{case}");
            assert!(usage.get("action:/a/do/x").is_some(), "{case}");
        }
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
