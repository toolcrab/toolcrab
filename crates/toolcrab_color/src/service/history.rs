//! The picked colours, newest first, each once, and their file `<dir>/history.json`.

use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use toolcrab_core::VersionedFile;

use super::color::Rgb;
use super::format::{Format, Style, parse, print};

/// Newest first, without duplicates, at most `limit` long.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct History {
    colors: Vec<Rgb>,
    limit: usize,
}

impl History {
    pub fn new(colors: Vec<Rgb>, limit: usize) -> Self {
        let mut history = Self {
            colors: Vec::new(),
            limit: limit.max(1),
        };
        for color in colors.into_iter().rev() {
            history.push(color);
        }
        history
    }

    pub fn colors(&self) -> &[Rgb] {
        &self.colors
    }

    /// Puts `color` on top (moving it up when it is there already) and drops the oldest
    /// beyond the limit.
    pub fn push(&mut self, color: Rgb) {
        self.colors.retain(|old| *old != color);
        self.colors.insert(0, color);
        self.colors.truncate(self.limit);
    }

    /// True when it was there.
    pub fn remove(&mut self, color: Rgb) -> bool {
        let before = self.colors.len();
        self.colors.retain(|old| *old != color);
        self.colors.len() != before
    }

    /// How many were removed.
    pub fn clear(&mut self) -> usize {
        std::mem::take(&mut self.colors).len()
    }

    /// A new limit; a lower one drops the oldest at once.
    pub fn set_limit(&mut self, limit: usize) {
        self.limit = limit.max(1);
        self.colors.truncate(self.limit);
    }
}

const FILE: VersionedFile = VersionedFile {
    version: 1,
    not_this_file: "not a history file",
    unknown_version: "unknown history version",
    invalid: "invalid colours",
};

#[derive(Serialize, Deserialize)]
struct HistoryFile {
    version: u32,
    colors: Vec<String>,
}

/// Reads and writes `history.json` in one directory.
#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn path(&self) -> PathBuf {
        self.dir.join("history.json")
    }

    /// The saved colours, newest first. A missing file gives none. A broken file (unreadable,
    /// not JSON, another version, a colour that does not parse) is renamed to
    /// `history.json.broken` (`.broken.1`, … when taken), and the error says so; the caller
    /// starts empty.
    pub fn load(&self) -> Result<Vec<Rgb>> {
        let colors = FILE.load(&self.path(), |file: HistoryFile| {
            file.colors
                .iter()
                .map(|text| {
                    parse(text).map_err(|error| anyhow::anyhow!("colour `{text}`: {error}"))
                })
                .collect()
        })?;
        Ok(colors.unwrap_or_default())
    }

    pub fn save(&self, colors: &[Rgb]) -> Result<()> {
        let file = HistoryFile {
            version: FILE.version,
            colors: colors
                .iter()
                .map(|color| print(*color, Format::Hex, Style::default()))
                .collect(),
        };
        FILE.save(&self.path(), &file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use toolcrab_core::testing::{TempDir, assert_mode};

    fn grey(level: u8) -> Rgb {
        Rgb::new(level, level, level)
    }

    #[test]
    fn a_new_colour_goes_on_top_and_a_repeated_one_moves_up() {
        let mut history = History::new(Vec::new(), 3);
        history.push(grey(1));
        history.push(grey(2));
        history.push(grey(1));
        assert_eq!(history.colors(), [grey(1), grey(2)], "no duplicates");
        history.push(grey(3));
        history.push(grey(4));
        assert_eq!(
            history.colors(),
            [grey(4), grey(3), grey(1)],
            "the oldest went"
        );
    }

    #[test]
    fn remove_clear_and_a_lower_limit() {
        let mut history = History::new(vec![grey(3), grey(2), grey(1)], 5);
        assert!(history.remove(grey(2)));
        assert!(!history.remove(grey(9)));
        assert_eq!(history.colors(), [grey(3), grey(1)]);
        history.set_limit(1);
        assert_eq!(history.colors(), [grey(3)], "lowered below the size");
        history.set_limit(0);
        history.push(grey(5));
        assert_eq!(history.colors(), [grey(5)], "never below one");
        assert_eq!(history.clear(), 1);
        assert!(history.colors().is_empty());
        assert_eq!(history.clear(), 0);
    }

    #[test]
    fn loading_keeps_order_and_the_limit() {
        let history = History::new(vec![grey(3), grey(2), grey(3), grey(1)], 2);
        assert_eq!(history.colors(), [grey(3), grey(2)]);
    }

    #[test]
    fn the_file_round_trips_and_a_missing_one_is_empty() {
        let dir = TempDir::new("color-store");
        let store = Store::new(dir.path().join("color"));
        assert_eq!(store.load().unwrap(), []);
        let colors = vec![Rgb::new(30, 144, 255), Rgb::BLACK];
        store.save(&colors).unwrap();
        assert_eq!(store.load().unwrap(), colors);
        let text = fs::read_to_string(store.path()).unwrap();
        assert!(
            text.contains("\"#1e90ff\"") && text.contains("\"version\": 1"),
            "{text}"
        );
    }

    /// A version bump of this store needs a migration path first.
    #[test]
    fn a_file_written_by_a_release_still_loads() {
        const FIXTURE: &str = include_str!("fixtures/history_v1.json");
        let dir = TempDir::new("color-released");
        let store = Store::new(dir.path().to_path_buf());
        fs::write(store.path(), FIXTURE).unwrap();
        let colors = store.load().unwrap();
        assert_eq!(colors.len(), 5);
        assert_eq!(colors[0], Rgb::new(255, 136, 0));
        assert_eq!(
            fs::read_dir(dir.path()).unwrap().count(),
            1,
            "no .broken file"
        );
        store.save(&colors).unwrap();
        assert_eq!(store.load().unwrap(), colors);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&fs::read_to_string(store.path()).unwrap())
                .unwrap(),
            serde_json::from_str::<serde_json::Value>(FIXTURE).unwrap(),
            "every field of the file is read and written back"
        );
    }

    #[test]
    fn broken_and_newer_files_are_moved_aside_and_give_an_empty_history() {
        for (name, content) in [
            ("garbage", b"not json".as_slice()),
            (
                "future",
                br##"{"version":2,"colors":["#000000"]}"##.as_slice(),
            ),
            (
                "bad colour",
                br##"{"version":1,"colors":["#00000g"]}"##.as_slice(),
            ),
            (
                "wrong shape",
                br##"{"version":1,"colors":"#000000"}"##.as_slice(),
            ),
        ] {
            let dir = TempDir::new("color-broken");
            let store = Store::new(dir.path().to_path_buf());
            fs::write(store.path(), content).unwrap();
            let error = store.load().unwrap_err();
            assert!(
                format!("{error:#}").contains("moved to"),
                "{name}: {error:#}"
            );
            assert!(!store.path().exists(), "{name}");
            assert_eq!(
                fs::read(dir.path().join("history.json.broken")).unwrap(),
                content
            );
            assert_eq!(store.load().unwrap(), [], "{name}: empty afterwards");
        }
    }

    const FIXTURE: &str =
        "{\n  \"version\": 1,\n  \"colors\": [\n    \"#1e90ff\",\n    \"#000000\"\n  ]\n}";

    #[test]
    fn the_file_is_written_byte_for_byte_as_before_and_is_the_owners_only() {
        let dir = TempDir::new("color-fixture");
        let store = Store::new(dir.path().join("color"));
        let colors = vec![Rgb::new(30, 144, 255), Rgb::BLACK];
        store.save(&colors).unwrap();
        assert_eq!(fs::read_to_string(store.path()).unwrap(), FIXTURE);
        assert_mode(&store.path(), 0o600);
        assert_mode(&dir.path().join("color"), 0o700);
        store.save(&[]).unwrap();
        assert_eq!(
            fs::read_to_string(store.path()).unwrap(),
            "{\n  \"version\": 1,\n  \"colors\": []\n}"
        );
        fs::write(store.path(), FIXTURE).unwrap();
        assert_eq!(store.load().unwrap(), colors);
    }

    #[test]
    fn a_newer_file_next_to_a_broken_copy_goes_to_the_next_number_with_the_whole_message() {
        let dir = TempDir::new("color-fixture-newer");
        let store = Store::new(dir.path().to_path_buf());
        fs::write(dir.path().join("history.json.broken"), b"older").unwrap();
        let newer = FIXTURE.replace("\"version\": 1", "\"version\": 2");
        fs::write(store.path(), &newer).unwrap();
        let path = store.path().display().to_string();
        assert_eq!(
            format!("{:#}", store.load().unwrap_err()),
            format!("moved to {path}.broken.1: broken {path}: unknown history version 2")
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("history.json.broken.1")).unwrap(),
            newer
        );
        fs::write(store.path(), br##"{"version":1,"colors":["#00000g"]}"##).unwrap();
        let error = format!("{:#}", store.load().unwrap_err());
        assert!(
            error.starts_with(&format!(
                "moved to {path}.broken.2: broken {path}: colour `#00000g`: "
            )),
            "{error}"
        );
        fs::write(store.path(), b"[]").unwrap();
        let error = format!("{:#}", store.load().unwrap_err());
        assert!(
            error.starts_with(&format!(
                "moved to {path}.broken.3: broken {path}: not a history file: "
            )),
            "{error}"
        );
        fs::write(store.path(), br#"{"version":1}"#).unwrap();
        let error = format!("{:#}", store.load().unwrap_err());
        assert!(
            error.starts_with(&format!(
                "moved to {path}.broken.4: broken {path}: invalid colours: "
            )),
            "{error}"
        );
        assert_eq!(store.load().unwrap(), []);
    }

    #[test]
    fn a_later_broken_file_never_replaces_an_earlier_broken_copy() {
        let dir = TempDir::new("color-broken-twice");
        let store = Store::new(dir.path().to_path_buf());
        for content in [b"one", b"two"] {
            fs::write(store.path(), content).unwrap();
            store.load().unwrap_err();
        }
        assert_eq!(
            fs::read(dir.path().join("history.json.broken")).unwrap(),
            b"one"
        );
        assert_eq!(
            fs::read(dir.path().join("history.json.broken.1")).unwrap(),
            b"two"
        );
    }
}
