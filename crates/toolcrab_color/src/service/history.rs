//! The picked colours, newest first, each once, and their file `<dir>/history.json`.

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use toolcrab_core::{move_aside, write_atomically};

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

const VERSION: u32 = 1;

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
        let path = self.path();
        let loaded = match fs::read(&path) {
            Ok(bytes) => parse_file(&bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => Err(anyhow::Error::from(error).context("cannot read the file")),
        };
        let error = match loaded {
            Ok(colors) => return Ok(colors),
            Err(error) => error.context(format!("broken {}", path.display())),
        };
        match move_aside(&path) {
            Ok(broken) => Err(error.context(format!("moved to {}", broken.display()))),
            Err(rename_error) => {
                Err(error.context(format!("cannot move it aside: {rename_error}")))
            }
        }
    }

    pub fn save(&self, colors: &[Rgb]) -> Result<()> {
        let file = HistoryFile {
            version: VERSION,
            colors: colors
                .iter()
                .map(|color| print(*color, Format::Hex, Style::default()))
                .collect(),
        };
        write_atomically(&self.path(), &serde_json::to_vec_pretty(&file)?)
    }
}

fn parse_file(bytes: &[u8]) -> Result<Vec<Rgb>> {
    #[derive(Deserialize)]
    struct Version {
        version: u32,
    }
    let Version { version } = serde_json::from_slice(bytes).context("not a history file")?;
    if version != VERSION {
        bail!("unknown history version {version}");
    }
    let file: HistoryFile = serde_json::from_slice(bytes).context("invalid colours")?;
    file.colors
        .iter()
        .map(|text| parse(text).map_err(|error| anyhow::anyhow!("colour `{text}`: {error}")))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use toolcrab_core::testing::TempDir;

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
