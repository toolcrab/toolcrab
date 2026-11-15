//! The history on disk: `<dir>/history.json` plus `<dir>/images/<id>.png`.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use toolcrab_core::write_atomically;

use super::history::Entry;

/// Format version of `history.json`. A file with another version is treated as broken.
const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct HistoryFile {
    version: u32,
    entries: Vec<Entry>,
}

/// Reads and writes one history directory.
#[derive(Clone)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn history_path(&self) -> PathBuf {
        self.dir.join("history.json")
    }

    fn images_dir(&self) -> PathBuf {
        self.dir.join("images")
    }

    /// Loads the saved entries. A missing file gives an empty history, and image files no
    /// entry refers to are deleted.
    ///
    /// On error (unreadable, not JSON, unknown version) the file is renamed to
    /// `history.json.broken` so a later save cannot overwrite it, images are left alone so
    /// nothing more is lost, and the caller starts with an empty history. If even the rename
    /// fails, `history.json` stays and `has_history_file` tells the caller not to save.
    pub fn load(&self) -> Result<Vec<Entry>> {
        let path = self.history_path();
        let loaded = match fs::read(&path) {
            Ok(bytes) => parse(&bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(anyhow::Error::from(error).context("cannot read the file")),
        };
        let error = match loaded {
            Ok(entries) => {
                self.delete_orphan_images(&entries);
                return Ok(entries);
            }
            Err(error) => error.context(format!("broken {}", path.display())),
        };
        let broken = self.dir.join("history.json.broken");
        match fs::rename(&path, &broken) {
            Ok(()) => Err(error.context(format!("moved to {}", broken.display()))),
            Err(rename_error) => {
                Err(error.context(format!("cannot move it aside: {rename_error}")))
            }
        }
    }

    /// Whether `history.json` exists (after a failed `load`: it could not be moved aside).
    pub fn has_history_file(&self) -> bool {
        self.history_path().exists()
    }

    /// Replaces `history.json` with `entries` in one step.
    pub fn save(&self, entries: &[Entry]) -> Result<()> {
        let file = HistoryFile {
            version: VERSION,
            entries: entries.to_vec(),
        };
        write_atomically(&self.history_path(), &serde_json::to_vec_pretty(&file)?)
    }

    /// Path of the stored PNG `images/<file>`.
    pub fn image_path(&self, file: &str) -> PathBuf {
        self.images_dir().join(file)
    }

    /// Writes one PNG as `images/<file>`.
    pub fn write_image(&self, file: &str, png: &[u8]) -> Result<()> {
        write_atomically(&self.image_path(file), png)
    }

    /// Deletes these image files; a file that is already gone is not an error.
    pub fn delete_images(&self, files: &[String]) {
        for file in files {
            let path = self.images_dir().join(file);
            if let Err(error) = fs::remove_file(&path)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                eprintln!("toolcrab: cannot delete {}: {error}", path.display());
            }
        }
    }

    fn delete_orphan_images(&self, entries: &[Entry]) {
        let Ok(dir) = fs::read_dir(self.images_dir()) else {
            return;
        };
        let used: HashSet<&str> = entries.iter().filter_map(|e| e.kind.image_file()).collect();
        let orphans: Vec<String> = dir
            .filter_map(|item| item.ok()?.file_name().into_string().ok())
            .filter(|name| !used.contains(name.as_str()))
            .collect();
        self.delete_images(&orphans);
    }

    #[cfg(test)]
    pub(crate) fn dir(&self) -> &std::path::Path {
        &self.dir
    }
}

fn parse(bytes: &[u8]) -> Result<Vec<Entry>> {
    #[derive(Deserialize)]
    struct Version {
        version: u32,
    }
    // Check the version before the entries, so a newer format is reported as such.
    let Version { version } = serde_json::from_slice(bytes).context("not a history file")?;
    if version != VERSION {
        bail!("unknown history version {version}");
    }
    let file: HistoryFile = serde_json::from_slice(bytes).context("invalid history entries")?;
    Ok(file.entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::history::tests::{image, text};
    use crate::test_dir;
    use std::path::Path;

    /// A store in a fresh directory; keep the guard alive while the store is used.
    fn store(name: &str) -> (toolcrab_core::testing::TempDir, Store) {
        let dir = test_dir(name);
        let store = Store::new(dir.to_path_buf());
        (dir, store)
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .map(|dir| {
                dir.map(|e| e.unwrap().file_name().into_string().unwrap())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    #[test]
    fn missing_directory_loads_empty() {
        let tmp = test_dir("store-missing");
        let store = Store::new(tmp.join("nope"));
        assert_eq!(store.load().unwrap(), []);
    }

    #[test]
    fn save_then_load_keeps_entries_and_order() {
        let (_dir, store) = store("store-round-trip");
        let mut pinned = text("p", "pinned 📌");
        pinned.pinned = true;
        pinned.source_app = Some("com.apple.Safari".into());
        let entries = vec![text("a", "first"), pinned, image("img", "h")];
        store.write_image("img.png", b"png").unwrap();
        store.save(&entries).unwrap();
        assert_eq!(store.load().unwrap(), entries);
        assert_eq!(names_in(&store.dir().join("images")), ["img.png"]);
    }

    #[test]
    fn saved_file_carries_version_1() {
        let (_dir, store) = store("store-version");
        store.save(&[]).unwrap();
        let json: serde_json::Value =
            serde_json::from_slice(&fs::read(store.history_path()).unwrap()).unwrap();
        assert_eq!(json, serde_json::json!({ "version": 1, "entries": [] }));
    }

    #[test]
    fn save_leaves_no_temp_file() {
        let (_dir, store) = store("store-no-temp");
        store.save(&[text("a", "x")]).unwrap();
        store.save(&[text("b", "y")]).unwrap();
        assert_eq!(names_in(store.dir()), ["history.json"]);
    }

    #[test]
    fn load_deletes_orphan_images_only() {
        let (_dir, store) = store("store-orphans");
        store.write_image("used.png", b"1").unwrap();
        store.write_image("orphan.png", b"2").unwrap();
        store.save(&[image("used", "h")]).unwrap();
        store.load().unwrap();
        assert_eq!(names_in(&store.dir().join("images")), ["used.png"]);
    }

    #[test]
    fn entry_whose_image_is_missing_is_still_loaded() {
        let (_dir, store) = store("store-missing-image");
        store.save(&[image("gone", "h")]).unwrap();
        assert_eq!(store.load().unwrap(), [image("gone", "h")]);
    }

    /// Writes `content` as `history.json`, loads it, and checks the broken-file handling.
    fn assert_broken(name: &str, content: &[u8], message: &str) {
        let (_dir, store) = store(name);
        store.write_image("keep.png", b"1").unwrap();
        fs::write(store.history_path(), content).unwrap();
        let error = store.load().unwrap_err();
        assert!(format!("{error:#}").contains(message), "{name}: {error:#}");
        assert!(
            !store.history_path().exists(),
            "{name}: original still there"
        );
        assert_eq!(
            fs::read(store.dir().join("history.json.broken")).unwrap(),
            content,
            "{name}: broken copy differs"
        );
        assert_eq!(
            names_in(&store.dir().join("images")),
            ["keep.png"],
            "{name}"
        );
    }

    #[test]
    fn broken_files_are_moved_aside_and_images_kept() {
        assert_broken("store-empty", b"", "not a history file");
        assert_broken("store-garbage", b"\xff\x00garbage", "not a history file");
        assert_broken(
            "store-half",
            br#"{"version":1,"entries":[{"id":"a","kind":{"ty"#,
            "not a history file",
        );
        assert_broken(
            "store-no-version",
            br#"{"entries":[]}"#,
            "not a history file",
        );
        assert_broken(
            "store-bad-entry",
            br#"{"version":1,"entries":[{"id":"a"}]}"#,
            "invalid history entries",
        );
        assert_broken(
            "store-bad-kind",
            br#"{"version":1,"entries":[{"id":"a","kind":{"type":"video"},"created_at":1,"pinned":false,"source_app":null}]}"#,
            "invalid history entries",
        );
    }

    #[test]
    fn unknown_version_is_broken() {
        assert_broken(
            "store-version-2",
            br#"{"version":2,"entries":[]}"#,
            "unknown history version 2",
        );
        assert_broken(
            "store-version-0",
            br#"{"version":0,"entries":[]}"#,
            "unknown history version 0",
        );
    }

    #[test]
    fn second_broken_file_replaces_the_first_broken_copy() {
        let (_dir, store) = store("store-broken-twice");
        fs::write(store.history_path(), b"one").unwrap();
        let _ = store.load();
        fs::write(store.history_path(), b"two").unwrap();
        let _ = store.load();
        assert_eq!(
            fs::read(store.dir().join("history.json.broken")).unwrap(),
            b"two"
        );
    }

    #[test]
    fn unreadable_history_is_moved_aside() {
        let (_dir, store) = store("store-unreadable");
        fs::create_dir(store.history_path()).unwrap();
        let error = store.load().unwrap_err();
        assert!(
            format!("{error:#}").contains("cannot read the file"),
            "{error:#}"
        );
        assert!(!store.has_history_file());
        assert!(store.dir().join("history.json.broken").is_dir());
    }

    #[test]
    fn has_history_file_after_save() {
        let (_dir, store) = store("store-has-file");
        assert!(!store.has_history_file());
        store.save(&[]).unwrap();
        assert!(store.has_history_file());
    }

    #[test]
    fn write_image_fails_when_images_is_a_file() {
        let (_dir, store) = store("store-image-blocked");
        fs::write(store.images_dir(), b"").unwrap();
        assert!(store.write_image("a.png", b"1").is_err());
    }

    #[test]
    fn delete_images_ignores_missing_files() {
        let (_dir, store) = store("store-delete-missing");
        store.write_image("a.png", b"1").unwrap();
        store.delete_images(&["a.png".into(), "never-existed.png".into()]);
        assert_eq!(names_in(&store.images_dir()), Vec::<String>::new());
    }
}
