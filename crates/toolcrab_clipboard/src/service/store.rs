//! The history on disk: `<dir>/history.json`, `<dir>/images/<id>.png` and the formatting of
//! text copies as `<dir>/rich/<name>.rtf` / `.html` (one file per flavour, unique per copy).

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use toolcrab_core::{MovedAside, VersionedFile, keep_bytes_as, kept_copies, write_atomically};
use toolcrab_platform::owner_only::{OLD_TEMP_SUFFIX, TEMP_SUFFIX};

use super::history::{Entry, RichFiles};

/// `history.json`; a file with another version is broken. Entries gained the optional
/// [`Entry::rich`], [`Entry::secret`] and [`Entry::origin`] fields without a version change: older
/// files load (no formatting, no marks), and serde ignores the fields in an older app.
const FILE: VersionedFile = VersionedFile {
    version: 1,
    not_this_file: "not a history file",
    unknown_version: "unknown history version",
    invalid: "invalid history entries",
};

/// The suffix of the files that keep the entries a load could not read.
const UNREAD: &str = "unread";

/// The suffix [`toolcrab_core::move_aside`] gives a file that could not be read at all.
const BROKEN: &str = "broken";

#[derive(Serialize, Deserialize)]
struct HistoryFile<E = Entry> {
    version: u32,
    entries: Vec<E>,
}

/// What [`Store::load`] read.
#[derive(Debug)]
pub struct Loaded {
    pub entries: Vec<Entry>,
    /// How many saved entries could not be read and were left out.
    pub dropped: usize,
    /// Where those entries are kept when `dropped` is not 0: a file of them alone, or
    /// `history.json` itself when that could not be written.
    pub kept: Option<PathBuf>,
}

/// What loads put aside beside `history.json` under the names they give (`history.json.broken`,
/// `history.json.unread`, and both with `.1`, `.2`, …). Each may hold a text the user deleted.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SetAside {
    /// The regular files.
    pub files: Vec<PathBuf>,
    /// How many are something else, such as a link, which is never deleted.
    pub others: usize,
}

/// An image or formatting file on disk.
struct OwnFile {
    name: String,
    path: PathBuf,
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

    fn images_dir(&self) -> PathBuf {
        images_dir(&self.dir)
    }

    fn rich_dir(&self) -> PathBuf {
        self.dir.join("rich")
    }

    /// Where an owned file lives: images (`.png`) in `images/`, formatting in `rich/`. `None`
    /// for a name that is not a plain file name (so a damaged history never reaches out).
    fn owned_path(&self, name: &str) -> Option<PathBuf> {
        if !is_plain_name(name) {
            return None;
        }
        Some(if name.ends_with(".png") {
            self.images_dir().join(name)
        } else {
            self.rich_dir().join(name)
        })
    }

    /// Loads the saved entries. A missing file gives an empty history, and the images and
    /// formatting files in `images/` and `rich/` no entry owns are deleted (also those a crash
    /// between a save and its deletes left behind, and the temp files of a write a crash cut
    /// off), except those a kept `history.json.broken*` or `history.json.unread*` file may name;
    /// while one of them cannot be read as a history file of this version, nothing is deleted.
    ///
    /// An entry never names a file that is gone: a formatting flavour without its file is left out
    /// of the entry, and an image entry without its image is left out of the history. Neither
    /// counts as [`Loaded::dropped`].
    ///
    /// Entries are read one by one: those that cannot be read are left out, and they alone are
    /// written as a history file to `history.json.unread` (`.unread.1`, … when taken) first; when
    /// even that fails, the file stays and [`Loaded::kept`] names it, so the caller must not save
    /// over it.
    ///
    /// On error (unreadable, not JSON, unknown version) the file is renamed to
    /// `history.json.broken` (or `.broken.1`, … when taken, see [`toolcrab_core::move_aside`]; the
    /// error's [`toolcrab_core::MovedAside`] context) so a later save cannot overwrite it, images
    /// are left alone so nothing more is lost, and the caller starts with an empty history. If even
    /// the rename fails, `history.json` stays and [`Store::has_history_file`] tells the caller not
    /// to save.
    pub fn load(&self) -> Result<Loaded> {
        let (mut entries, unread) = self.read_entries()?.unwrap_or_default();
        let dropped = unread.len();
        let kept = (dropped > 0).then(|| {
            self.keep_unread(&unread).unwrap_or_else(|error| {
                log::error!("the unread clipboard entries cannot be kept aside: {error:#}");
                self.history_path()
            })
        });
        if let Some(mut named) = self.kept_names() {
            unread
                .iter()
                .for_each(|value| strings_in(value, &mut named));
            self.delete_orphan_files(&entries, named);
        }
        entries.retain_mut(|entry| self.drop_gone_files(entry));
        Ok(Loaded {
            entries,
            dropped,
            kept,
        })
    }

    /// The entries of `history.json` that can be read, and the others as they stand there. `None`
    /// when there is no file. On error it is moved aside, as [`Store::load`] says.
    fn read_entries(&self) -> Result<Option<(Vec<Entry>, Vec<serde_json::Value>)>> {
        FILE.load(
            &self.history_path(),
            |file: HistoryFile<serde_json::Value>| {
                let mut entries = Vec::new();
                let mut unread = Vec::new();
                for value in file.entries {
                    match Entry::deserialize(&value) {
                        Ok(entry) => entries.push(entry),
                        Err(_) => unread.push(value),
                    }
                }
                Ok((entries, unread))
            },
        )
    }

    /// Tries again to put aside what a [`Store::load`] had to leave in `history.json`, so that a
    /// save may replace the file: the whole file when it still cannot be read, else its unread
    /// entries, `dropped` of them at that load (`None`: the whole file). Where they are kept now;
    /// `None` when the file is gone, so nothing is left to keep.
    ///
    /// On error the file stays and must not be saved over. That is also so when it reads
    /// otherwise than at that load, as it may then hold entries that load never listed.
    ///
    /// Decision record: `docs/adr/0052-clipboard-history-on-disk.md`.
    pub fn put_aside_again(&self, dropped: Option<usize>) -> Result<Option<PathBuf>> {
        let unread = match self.read_entries() {
            Ok(None) => return Ok(None),
            Ok(Some((_, unread))) => unread,
            Err(error) => {
                return match error.downcast_ref::<MovedAside>() {
                    Some(moved) => Ok(Some(moved.0.clone())),
                    None => Err(error),
                };
            }
        };
        if dropped != Some(unread.len()) {
            bail!("the file reads otherwise than at the start, so it is left for the next one");
        }
        self.keep_unread(&unread).map(Some)
    }

    /// Takes the formatting whose file is gone off `entry`; whether its content is still there
    /// (false for an image whose file is gone).
    ///
    /// Decision record: `docs/adr/0052-clipboard-history-on-disk.md`.
    fn drop_gone_files(&self, entry: &mut Entry) -> bool {
        let gone = |name: &str| {
            self.owned_path(name).is_some_and(|path| {
                fs::symlink_metadata(path)
                    .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
            })
        };
        if let Some(rich) = &mut entry.rich {
            rich.rtf.take_if(|name| gone(name));
            rich.html.take_if(|name| gone(name));
        }
        entry.rich.take_if(|rich| *rich == RichFiles::default());
        !entry.kind.image_file().is_some_and(gone)
    }

    /// Writes the entries `unread` as a history file beside `history.json`; its path.
    fn keep_unread(&self, unread: &[serde_json::Value]) -> Result<PathBuf> {
        let file = HistoryFile {
            version: FILE.version,
            entries: unread.iter().collect(),
        };
        keep_bytes_as(
            &self.history_path(),
            UNREAD,
            &serde_json::to_vec_pretty(&file)?,
        )
    }

    /// Every text in the entries of the kept files, whole (`history.json.broken*`) or of
    /// unread entries (`history.json.unread*`): the file names they may own. `None` when that
    /// cannot be told: one of them cannot be read or is not a history file of this version.
    fn kept_names(&self) -> Option<HashSet<String>> {
        let path = self.history_path();
        let mut names = HashSet::new();
        let whole = kept_copies(&path, BROKEN).ok()?;
        for copy in whole.into_iter().chain(kept_copies(&path, UNREAD).ok()?) {
            let bytes = fs::read(copy).ok()?;
            let file: HistoryFile<serde_json::Value> = serde_json::from_slice(&bytes).ok()?;
            if file.version != FILE.version {
                return None;
            }
            file.entries
                .iter()
                .for_each(|value| strings_in(value, &mut names));
        }
        Some(names)
    }

    /// What is set aside beside `history.json` now; nothing when the folder cannot be read.
    pub fn set_aside(&self) -> SetAside {
        let path = self.history_path();
        let mut found = SetAside::default();
        for suffix in [BROKEN, UNREAD] {
            for copy in kept_copies(&path, suffix).unwrap_or_default() {
                if !is_set_aside_name(&path, suffix, &copy) {
                    continue;
                }
                match fs::symlink_metadata(&copy) {
                    Ok(meta) if meta.is_file() => found.files.push(copy),
                    Ok(_) => found.others += 1,
                    Err(_) => {}
                }
            }
        }
        found
    }

    /// Deletes every [`SetAside::files`] and the images and formatting it names, except the files
    /// `in_use` and those a kept file still there may name; how many of [`SetAside::files`] went.
    ///
    /// Decision record: `docs/adr/0052-clipboard-history-on-disk.md`.
    pub fn delete_set_aside(&self, in_use: &HashSet<String>) -> usize {
        let own: Vec<String> = self.own_files().into_iter().map(|own| own.name).collect();
        let mut named = HashSet::new();
        let mut deleted = 0;
        for copy in self.set_aside().files {
            let content = fs::read(&copy).unwrap_or_default();
            if let Err(error) = fs::remove_file(&copy) {
                log::warn!("cannot delete {}: {error}", copy.display());
                continue;
            }
            deleted += 1;
            let content = String::from_utf8_lossy(&content);
            let names = own.iter().filter(|name| content.contains(name.as_str()));
            named.extend(names.cloned());
        }
        named.retain(|name| !in_use.contains(name));
        self.keep_only_unnamed(&mut named);
        self.delete_files(&Vec::from_iter(named));
        deleted
    }

    /// Takes the names out of `names` that a kept file (`history.json.broken*`,
    /// `history.json.unread*`) holds anywhere in its bytes; all of them when one cannot be read.
    fn keep_only_unnamed(&self, names: &mut HashSet<String>) {
        let path = self.history_path();
        for suffix in [BROKEN, UNREAD] {
            let contents = kept_copies(&path, suffix).map_err(drop).and_then(|copies| {
                let read = copies.iter().map(|copy| fs::read(copy).map_err(drop));
                read.collect::<Result<Vec<_>, ()>>()
            });
            let Ok(contents) = contents else {
                names.clear();
                return;
            };
            for content in contents {
                let content = String::from_utf8_lossy(&content);
                names.retain(|name| !content.contains(name.as_str()));
            }
        }
    }

    pub fn history_path(&self) -> PathBuf {
        self.dir.join("history.json")
    }

    /// Whether `history.json` exists (after a failed [`Store::load`]: it could not be moved aside).
    /// True also when that cannot be told, as in a folder that may not be opened.
    pub fn has_history_file(&self) -> bool {
        self.history_path().try_exists().unwrap_or(true)
    }

    /// Replaces `history.json` with `entries` in one step.
    pub fn save(&self, entries: &[Entry]) -> Result<()> {
        let file = HistoryFile {
            version: FILE.version,
            entries: entries.to_vec(),
        };
        FILE.save(&self.history_path(), &file)
    }

    /// Path of the stored PNG `images/<file>`. `None` when `file` is not a plain `.png` name or
    /// what it names resolves outside `images/`, so a damaged history is never read; a plain
    /// name with no file keeps its path (the image is missing).
    pub fn image_path(&self, file: &str) -> Option<PathBuf> {
        let path = self.image_file(file)?;
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(path),
            _ => is_stored_image(&self.images_dir(), &path).then_some(path),
        }
    }

    fn image_file(&self, file: &str) -> Option<PathBuf> {
        (is_plain_name(file) && file.ends_with(".png")).then(|| self.images_dir().join(file))
    }

    /// Writes one PNG as `images/<file>`.
    pub fn write_image(&self, file: &str, png: &[u8]) -> Result<()> {
        let Some(path) = self.image_file(file) else {
            bail!("not an image file name: {file}");
        };
        write_atomically(&path, png)
    }

    /// Path of the stored formatting flavour `rich/<name>`.
    pub fn rich_path(&self, name: &str) -> Option<PathBuf> {
        self.owned_path(name).filter(|_| !name.ends_with(".png"))
    }

    /// Writes one formatting flavour as `rich/<name>`.
    pub fn write_rich(&self, name: &str, bytes: &[u8]) -> Result<()> {
        let Some(path) = self.rich_path(name) else {
            bail!("not a formatting file name: {name}");
        };
        write_atomically(&path, bytes)
    }

    /// Deletes these owned files (images, formatting); one already gone is not an error.
    pub fn delete_files(&self, files: &[String]) {
        for file in files {
            if let Some(path) = self.owned_path(file) {
                remove(&path);
            }
        }
    }

    /// Deletes the [`Store::own_files`] that no entry owns and `used` does not hold. Only safe while
    /// no payload write is under way.
    fn delete_orphan_files(&self, entries: &[Entry], mut used: HashSet<String>) {
        used.extend(entries.iter().flat_map(Entry::owned_files));
        for own in self.own_files() {
            if !used.contains(&own.name) {
                remove(&own.path);
            }
        }
    }

    /// The store's own files: `.png` in `images/`, `.rtf` / `.html` in `rich/`, and the
    /// temp files a crash during a write leaves of them ([`TEMP_SUFFIX`], or [`OLD_TEMP_SUFFIX`] of
    /// an older release); any other file there is not one.
    fn own_files(&self) -> Vec<OwnFile> {
        let own: [(PathBuf, &[&str]); 2] = [
            (self.images_dir(), &[".png"]),
            (self.rich_dir(), &[".rtf", ".html"]),
        ];
        let mut files = Vec::new();
        for (dir, extensions) in own {
            let Ok(dir) = fs::read_dir(dir) else {
                continue;
            };
            for item in dir.filter_map(Result::ok) {
                let Ok(name) = item.file_name().into_string() else {
                    continue;
                };
                let target = [TEMP_SUFFIX, OLD_TEMP_SUFFIX]
                    .iter()
                    .find_map(|suffix| name.strip_suffix(suffix))
                    .unwrap_or(&name);
                if is_plain_name(target)
                    && extensions
                        .iter()
                        .any(|extension| target.ends_with(extension))
                {
                    let path = item.path();
                    files.push(OwnFile { name, path });
                }
            }
        }
        files
    }

    #[cfg(test)]
    pub(crate) fn dir(&self) -> &std::path::Path {
        &self.dir
    }
}

/// Adds every string inside `value` to `out`.
fn strings_in(value: &serde_json::Value, out: &mut HashSet<String>) {
    match value {
        serde_json::Value::String(text) => {
            out.insert(text.clone());
        }
        serde_json::Value::Array(items) => items.iter().for_each(|item| strings_in(item, out)),
        serde_json::Value::Object(map) => map.values().for_each(|item| strings_in(item, out)),
        _ => {}
    }
}

/// Where the PNGs of the history in `history_dir` are stored.
pub fn images_dir(history_dir: &Path) -> PathBuf {
    history_dir.join("images")
}

/// Whether `path` is a stored PNG of the images in `images_dir`: a plain `.png` name directly
/// in it that resolves, through any link, to a regular file directly in it.
pub fn is_stored_image(images_dir: &Path, path: &Path) -> bool {
    let named = path.parent() == Some(images_dir)
        && path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| is_plain_name(name) && name.ends_with(".png"));
    named
        && match (fs::canonicalize(images_dir), fs::canonicalize(path)) {
            (Ok(dir), Ok(file)) => file.parent() == Some(dir.as_path()) && file.is_file(),
            _ => false,
        }
}

/// Deletes the file at `path`; one already gone is not an error.
fn remove(path: &Path) {
    if let Err(error) = fs::remove_file(path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!("cannot delete {}: {error}", path.display());
    }
}

/// Whether `copy`, beside `path`, has a name a load gives what it puts aside: `<path>.<suffix>`,
/// `<path>.<suffix>.1`, `.2`, …
fn is_set_aside_name(path: &Path, suffix: &str, copy: &Path) -> bool {
    let name = |path: &Path| Some(path.file_name()?.to_str()?.to_string());
    let (Some(base), Some(copy)) = (name(path), name(copy)) else {
        return false;
    };
    let Some(rest) = copy.strip_prefix(&format!("{base}.{suffix}")) else {
        return false;
    };
    rest.is_empty()
        || rest.strip_prefix('.').is_some_and(|number| {
            !number.is_empty()
                && !number.starts_with('0')
                && number.bytes().all(|byte| byte.is_ascii_digit())
        })
}

/// A single file name that stays in its directory (no separator, not hidden, not `.`/`..`).
fn is_plain_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\'])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::history::tests::{delete, image, text};
    use crate::service::history::{History, Origin, SecretMark};
    use crate::test_dir;
    use std::path::Path;
    use toolcrab_core::testing::assert_mode;
    #[cfg(unix)]
    use toolcrab_core::testing::{set_mode, symlink};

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

    /// A version bump of this store needs a migration path first.
    #[test]
    fn a_file_written_by_a_release_still_loads() {
        const FIXTURE: &str = include_str!("fixtures/history_v1.json");
        let (dir, store) = store("store-released");
        fs::write(dir.join("history.json"), FIXTURE).unwrap();
        let file: HistoryFile = serde_json::from_str(FIXTURE).unwrap();
        for name in file.entries.iter().flat_map(Entry::owned_files) {
            write_atomically(&store.owned_path(&name).unwrap(), b"x").unwrap();
        }
        let entries = store.load().unwrap().entries;
        assert_eq!(entries.len(), 7);
        assert_eq!(
            names_in(&dir),
            ["history.json", "images", "rich"],
            "no .broken file"
        );
        assert!(entries.iter().any(|entry| entry.pinned));
        assert!(entries.iter().any(|entry| entry.has_rich()));
        assert!(entries.iter().any(Entry::is_likely_secret));
        assert!(
            entries
                .iter()
                .any(|entry| entry.secret == Some(SecretMark::Kept))
        );
        store.save(&entries).unwrap();
        assert_eq!(store.load().unwrap().entries, entries);
        let saved = fs::read_to_string(dir.join("history.json")).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&saved).unwrap(),
            serde_json::from_str::<serde_json::Value>(FIXTURE).unwrap(),
            "every field of the file is read and written back"
        );
    }

    #[test]
    fn missing_directory_loads_empty() {
        let tmp = test_dir("store-missing");
        let store = Store::new(tmp.join("nope"));
        assert_eq!(store.load().unwrap().entries, []);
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
        assert_eq!(store.load().unwrap().entries, entries);
        assert_eq!(names_in(&store.dir().join("images")), ["img.png"]);
    }

    #[test]
    fn every_kind_of_source_app_is_stored_as_its_text_and_reads_back() {
        use toolcrab_platform::{AppId, AppIdKind::*};
        let (_dir, store) = store("store-app-kinds");
        let apps = [
            (AppId::bundle("com.apple.Notes"), "com.apple.Notes"),
            (AppId::bundle("desktop:x"), "bundle:desktop:x"),
            (AppId::bundle(""), ""),
            (AppId::new(Desktop, "org.a"), "desktop:org.a"),
            (AppId::new(Aumid, "A!b"), "aumid:A!b"),
            (AppId::new(Exe, "/usr/bin/foot"), "exe:/usr/bin/foot"),
        ];
        let entries: Vec<Entry> = apps
            .iter()
            .enumerate()
            .map(|(index, (app, _))| {
                let mut entry = text(&index.to_string(), "x");
                entry.source_app = Some(app.clone());
                entry
            })
            .collect();
        store.save(&entries).unwrap();
        let json: serde_json::Value =
            serde_json::from_slice(&fs::read(store.history_path()).unwrap()).unwrap();
        assert_eq!(json["version"], 1);
        for (index, (_, text)) in apps.iter().enumerate() {
            assert_eq!(json["entries"][index]["source_app"], *text);
        }
        assert_eq!(store.load().unwrap().entries, entries);
    }

    fn rich(id: &str, rtf: bool, html: bool) -> Entry {
        let mut entry = text(id, "formatted");
        entry.rich = Some(crate::service::RichFiles {
            rtf: rtf.then(|| format!("{id}.rtf")),
            html: html.then(|| format!("{id}.html")),
        });
        entry
    }

    #[test]
    fn a_file_without_formatting_loads_and_plain_entries_save_as_before() {
        let (_dir, store) = store("store-old-format");
        let old = br#"{"version":1,"entries":[{"id":"a","kind":{"type":"text","text":"old"},"created_at":5,"pinned":false,"source_app":null}]}"#;
        fs::create_dir_all(store.dir()).unwrap();
        fs::write(store.history_path(), old).unwrap();
        let entries = store.load().unwrap().entries;
        assert_eq!(
            entries,
            [Entry {
                created_at: 5,
                ..text("a", "old")
            }]
        );
        assert_eq!(entries[0].rich, None);
        store.save(&entries).unwrap();
        let saved = String::from_utf8(fs::read(store.history_path()).unwrap()).unwrap();
        assert!(
            !saved.contains("rich") && !saved.contains("secret"),
            "a plain entry writes no rich or secret key: {saved}"
        );
        assert_eq!(entries[0].secret, None);
    }

    #[test]
    fn formatting_round_trips_and_its_files_live_in_rich() {
        let (_dir, store) = store("store-rich");
        let entries = vec![
            rich("a", true, true),
            rich("b", false, true),
            rich("c", true, false),
        ];
        for entry in &entries {
            for name in entry.owned_files() {
                store.write_rich(&name, b"data").unwrap();
            }
        }
        store.save(&entries).unwrap();
        assert_eq!(store.load().unwrap().entries, entries);
        assert_eq!(
            names_in(&store.dir().join("rich")),
            ["a.html", "a.rtf", "b.html", "c.rtf"]
        );
        assert_eq!(
            fs::read(store.rich_path("a.rtf").unwrap()).unwrap(),
            b"data"
        );
    }

    #[test]
    fn a_newer_entry_field_is_ignored_and_the_version_stays() {
        let (_dir, store) = store("store-forward");
        let newer = br#"{"version":1,"entries":[{"id":"a","kind":{"type":"text","text":"x"},"created_at":1,"pinned":false,"source_app":null,"rich":{"rtf":"a.rtf","future":"y"},"future":1}]}"#;
        fs::create_dir_all(store.dir()).unwrap();
        fs::write(store.history_path(), newer).unwrap();
        store.write_rich("a.rtf", b"x").unwrap();
        let entries = store.load().unwrap().entries;
        assert_eq!(
            entries[0].rich.as_ref().unwrap().rtf.as_deref(),
            Some("a.rtf")
        );
    }

    #[test]
    fn a_selection_mark_round_trips_with_version_1_and_plain_entries_write_none() {
        let (_dir, store) = store("store-origin");
        let entries = vec![
            Entry {
                origin: Some(Origin::Selection),
                ..text("a", "picked")
            },
            text("b", "typed"),
        ];
        store.save(&entries).unwrap();
        assert_eq!(store.load().unwrap().entries, entries);
        let json: serde_json::Value =
            serde_json::from_slice(&fs::read(store.history_path()).unwrap()).unwrap();
        assert_eq!(json["version"], 1, "an additive field, no new version");
        assert_eq!(json["entries"][0]["origin"], "selection");
        assert!(json["entries"][1].get("origin").is_none());
    }

    #[test]
    fn load_deletes_formatting_files_no_entry_owns() {
        let (_dir, store) = store("store-rich-orphans");
        let kept = rich("a", true, false);
        store.write_rich("a.rtf", b"x").unwrap();
        store.write_rich("gone.rtf", b"x").unwrap();
        store.write_rich("gone.html", b"x").unwrap();
        store.write_image("img.png", b"png").unwrap();
        store.save(&[kept, image("img", "h")]).unwrap();
        store.load().unwrap();
        assert_eq!(names_in(&store.dir().join("rich")), ["a.rtf"]);
        assert_eq!(names_in(&store.dir().join("images")), ["img.png"]);
    }

    #[test]
    fn owned_file_names_never_leave_their_folder() {
        let (_dir, store) = store("store-names");
        for bad in ["", "../x.rtf", "a/b.rtf", "..", ".hidden", "a\\b.rtf"] {
            assert_eq!(store.rich_path(bad), None, "{bad}");
            assert!(store.write_rich(bad, b"x").is_err(), "{bad}");
        }
        assert_eq!(
            store.rich_path("img.png"),
            None,
            "an image is not formatting"
        );
        assert!(store.rich_path("a.rtf").unwrap().ends_with("rich/a.rtf"));
        store.delete_files(&["../history.json".into()]);
        store.save(&[]).unwrap();
        store.delete_files(&["../history.json".into()]);
        assert!(store.has_history_file());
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
    fn an_entry_never_names_a_file_that_is_gone() {
        let (_dir, store) = store("store-missing-files");
        let mut pinned = image("pinned", "h1");
        pinned.pinned = true;
        store
            .save(&[
                image("gone", "h0"),
                pinned,
                image("there", "h2"),
                rich("both", true, true),
                rich("one", true, true),
                rich("none", true, true),
                text("plain", "x"),
            ])
            .unwrap();
        store.write_image("there.png", b"1").unwrap();
        for name in ["both.rtf", "both.html", "one.html"] {
            store.write_rich(name, b"1").unwrap();
        }
        let loaded = store.load().unwrap();
        assert_eq!(
            loaded.entries,
            [
                image("there", "h2"),
                rich("both", true, true),
                rich("one", false, true),
                text("none", "formatted"),
                text("plain", "x"),
            ]
        );
        assert_eq!((loaded.dropped, loaded.kept), (0, None), "no damage");
    }

    #[test]
    fn deleting_what_is_set_aside_takes_the_files_only_it_names() {
        for (name, broken, in_use, images, html) in [
            ("alone", None, vec![], vec!["other.png"], vec![]),
            (
                "used",
                None,
                vec!["bad.png"],
                vec!["bad.png", "other.png"],
                vec![],
            ),
            (
                "named by a file that stays",
                Some("{ not json \"bad.html\""),
                vec![],
                vec!["other.png"],
                vec!["bad.html"],
            ),
        ] {
            let (dir, store) = store(&format!("store-unread-files-{name}"));
            store.write_image("bad.png", b"1").unwrap();
            store.write_image("other.png", b"1").unwrap();
            store.write_rich("bad.html", b"1").unwrap();
            fs::write(
                dir.join("history.json.unread"),
                br#"{"version":1,"entries":[{"id":"b","kind":{"type":"future","f":"bad.png","t":"../history.json"},"rich":{"x":"bad.html"}}]}"#,
            )
            .unwrap();
            if let Some(broken) = broken {
                fs::write(dir.join("history.json.broken-mine"), broken).unwrap();
            }
            store.save(&[]).unwrap();
            let in_use = in_use.into_iter().map(String::from).collect();
            assert_eq!(store.delete_set_aside(&in_use), 1, "{name}");
            assert_files(&store, &images, &html, name);
            assert!(store.has_history_file(), "{name}");
        }
    }

    #[test]
    fn a_damaged_history_that_is_deleted_takes_the_files_its_bytes_name() {
        let (_dir, store) = store("store-aside-bytes");
        for image in ["named.png", "used.png", "other.png"] {
            store.write_image(image, b"1").unwrap();
        }
        store.write_rich("named.html", b"1").unwrap();
        let cut_off = br#"{"version":1,"entries":[{"file":"named.png"},{"file":"used.png"},{"html":"named.html","ty"#;
        fs::write(store.history_path(), cut_off).unwrap();
        assert!(store.load().is_err());
        let in_use = HashSet::from(["used.png".to_string()]);
        assert_eq!(store.delete_set_aside(&in_use), 1);
        assert_files(&store, &["other.png", "used.png"], &[], "deleted");
    }

    #[test]
    fn only_files_with_a_name_a_load_gives_are_set_aside() {
        let (dir, store) = store("store-aside-names");
        assert_eq!(store.set_aside(), SetAside::default(), "an empty folder");
        let ours = ["broken", "broken.1", "broken.20", "unread", "unread.3"];
        let others = [
            "broken-mine",
            "broken.",
            "broken.0",
            "broken.01",
            "broken.+1",
            "broken.1.txt",
            "broken.txt",
            "broken1",
            "unreadable",
            "unread.1 copy",
            "bak",
            "v0",
        ];
        for name in ours.iter().chain(&others) {
            fs::write(dir.join(format!("history.json.{name}")), b"x").unwrap();
        }
        for name in ["other.json.broken", "history.jsonbroken", "broken"] {
            fs::write(dir.join(name), b"x").unwrap();
        }
        let before = names_in(&dir).len();
        let mut found = store.set_aside();
        found.files.sort();
        let ours = ours.map(|name| dir.join(format!("history.json.{name}")));
        assert_eq!((found.files, found.others), (ours.to_vec(), 0));
        assert_eq!(store.delete_set_aside(&HashSet::new()), 5);
        assert_eq!(names_in(&dir).len(), before - 5, "every other file stays");
        assert!(ours.iter().all(|path| !path.exists()));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_or_a_folder_set_aside_is_counted_and_never_deleted() {
        let (dir, store) = store("store-aside-link");
        let outside = dir.join("mine.txt");
        fs::write(&outside, b"named.png").unwrap();
        store.write_image("named.png", b"1").unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("history.json.broken")).unwrap();
        std::os::unix::fs::symlink(dir.join("gone"), dir.join("history.json.unread")).unwrap();
        fs::create_dir(dir.join("history.json.broken.1")).unwrap();
        fs::write(dir.join("history.json.broken.2"), b"x").unwrap();
        let before = names_in(&dir);
        assert_eq!(store.set_aside().others, 3);
        assert_eq!(store.delete_set_aside(&HashSet::new()), 1, "the file only");
        let left = store.set_aside();
        assert_eq!((left.files.len(), left.others), (0, 3));
        assert_eq!(names_in(&dir).len(), before.len() - 1);
        assert_eq!(fs::read(&outside).unwrap(), b"named.png");
        assert!(dir.join("images/named.png").exists());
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
            "store-entries-not-a-list",
            br#"{"version":1,"entries":{"id":"a"}}"#,
            "invalid history entries",
        );
    }

    fn good(id: &str, pinned: bool) -> String {
        format!(
            r#"{{"id":"{id}","kind":{{"type":"text","text":"{id}"}},"created_at":1,"pinned":{pinned},"source_app":null}}"#
        )
    }

    #[test]
    fn bad_entries_are_left_out_and_kept_aside_alone_first() {
        let bad = [
            r#"{"id":"a"}"#,
            r#"{"id":"v","kind":{"type":"video","file":"keep.png"},"created_at":1,"pinned":false,"source_app":null}"#,
            "7",
        ];
        for (name, list, kept_ids) in [
            (
                "first",
                vec![bad[0].into(), good("x", true), good("y", false)],
                vec!["x", "y"],
            ),
            (
                "middle",
                vec![good("x", false), bad[1].into(), good("y", true)],
                vec!["x", "y"],
            ),
            ("last", vec![good("x", false), bad[2].into()], vec!["x"]),
            ("all", bad.iter().map(|b| b.to_string()).collect(), vec![]),
        ] {
            let (_dir, store) = store(&format!("store-partial-{name}"));
            store.write_image("keep.png", b"1").unwrap();
            store.write_image("old.png", b"2").unwrap();
            let content = format!(r#"{{"version":1,"entries":[{}]}}"#, list.join(","));
            fs::write(store.history_path(), &content).unwrap();
            let loaded = store.load().unwrap();
            let ids: Vec<&str> = loaded.entries.iter().map(|e| e.id.as_str()).collect();
            assert_eq!(ids, kept_ids, "{name}: the good ones in their order");
            assert_eq!(loaded.dropped, list.len() - kept_ids.len(), "{name}");
            let copy = store.dir().join("history.json.unread");
            assert_eq!(loaded.kept.as_deref(), Some(copy.as_path()), "{name}");
            let unread: Vec<serde_json::Value> = list
                .iter()
                .filter(|raw| bad.contains(&raw.as_str()))
                .map(|raw| serde_json::from_str(raw).unwrap())
                .collect();
            let want = serde_json::json!({ "version": 1, "entries": unread });
            assert_eq!(
                fs::read_to_string(&copy).unwrap(),
                serde_json::to_string_pretty(&want).unwrap(),
                "{name}: the unread entries alone"
            );
            assert_eq!(fs::read_to_string(store.history_path()).unwrap(), content);
            let named = list.contains(&bad[1].to_string());
            assert_eq!(
                names_in(&store.dir().join("images")),
                if named { vec!["keep.png"] } else { vec![] },
                "{name}: only a file a kept entry names stays"
            );
            assert!(
                loaded.entries.iter().any(|e| e.pinned) == (name != "last" && name != "all"),
                "{name}: pins survive"
            );
        }
    }

    #[test]
    fn a_kept_entry_is_written_as_its_raw_json() {
        let (_dir, store) = store("store-partial-raw");
        let content = format!(
            r#"{{"version":1,"entries":[{},{{"id":"a","kind":{{"type":"text"}}}}]}}"#,
            good("x", false)
        );
        fs::write(store.history_path(), content).unwrap();
        store.load().unwrap();
        let kept = fs::read_to_string(store.dir().join("history.json.unread")).unwrap();
        let want = r#"{
  "version": 1,
  "entries": [
    {
      "id": "a",
      "kind": {
        "type": "text"
      }
    }
  ]
}"#;
        assert_eq!(kept, want);
    }

    #[test]
    fn a_kept_file_holds_only_the_files_it_names_until_it_is_deleted() {
        let (dir, store) = store("store-partial-files");
        write_old_files(&store);
        store.write_image("named.png", b"4").unwrap();
        store.write_rich("named.html", b"5").unwrap();
        let bad = r#"{"id":"b","kind":{"type":"future","parts":[{"f":"named.png"}]},"rich":{"x":"named.html"}}"#;
        let content = format!(r#"{{"version":1,"entries":[{},{bad}]}}"#, good("x", false));
        fs::write(store.history_path(), content).unwrap();
        let loaded = store.load().unwrap();
        assert_eq!(loaded.dropped, 1);
        assert_files(
            &store,
            &["named.png"],
            &["named.html"],
            "named by the kept entry",
        );
        store.save(&loaded.entries).unwrap();
        store.load().unwrap();
        assert_files(&store, &["named.png"], &["named.html"], "a later start");

        assert_eq!(store.delete_set_aside(&HashSet::new()), 1);
        assert_eq!(
            names_in(&dir),
            ["history.json", "images", "rich"],
            "the history stays"
        );
        assert_eq!(store.delete_set_aside(&HashSet::new()), 0, "nothing left");
        store.load().unwrap();
        assert_files(&store, &[], &[], "the purge runs again");
    }

    #[test]
    fn the_same_damage_is_copied_once_and_a_whole_file_makes_no_copy() {
        let (_dir, damaged) = store("store-partial-again");
        let content = format!(r#"{{"version":1,"entries":[{},7]}}"#, good("x", false));
        fs::write(damaged.history_path(), &content).unwrap();
        let first = damaged.load().unwrap().kept;
        let again = damaged.load().unwrap();
        assert_eq!((again.dropped, again.kept), (1, first));
        assert_eq!(
            names_in(damaged.dir()),
            ["history.json", "history.json.unread"]
        );

        let (_dir, whole) = store("store-partial-none");
        let content = format!(r#"{{"version":1,"entries":[{}]}}"#, good("x", true));
        fs::write(whole.history_path(), content).unwrap();
        let loaded = whole.load().unwrap();
        assert_eq!(
            (loaded.entries.len(), loaded.dropped, loaded.kept),
            (1, 0, None)
        );
        assert_eq!(names_in(whole.dir()), ["history.json"]);
    }

    #[cfg(unix)]
    #[test]
    fn bad_entries_with_no_room_for_a_copy_name_the_file_itself() {
        let (dir, store) = store("store-partial-stuck");
        let content = format!(r#"{{"version":1,"entries":[{},7]}}"#, good("x", false));
        fs::write(store.history_path(), &content).unwrap();
        set_mode(&dir, 0o500);
        let loaded = store.load();
        set_mode(&dir, 0o700);
        let loaded = loaded.unwrap();
        assert_eq!(loaded.entries.len(), 1);
        assert_eq!(loaded.kept, Some(store.history_path()));
        assert_eq!(fs::read_to_string(store.history_path()).unwrap(), content);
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
    fn a_later_broken_file_never_replaces_an_earlier_broken_copy() {
        let (_dir, store) = store("store-broken-twice");
        for (content, copy) in [
            (b"one", "history.json.broken"),
            (b"two", "history.json.broken.1"),
            (b"six", "history.json.broken.2"),
        ] {
            fs::write(store.history_path(), content).unwrap();
            let error = format!("{:#}", store.load().unwrap_err());
            assert!(error.contains(copy), "{error}");
        }
        for (copy, content) in [("", b"one"), (".1", b"two"), (".2", b"six")] {
            let copy = store.dir().join(format!("history.json.broken{copy}"));
            assert_eq!(fs::read(copy).unwrap(), content);
        }
        assert_eq!(store.load().unwrap().entries, []);
    }

    /// Writes `images/old.png`, `rich/old.rtf` and `rich/old.html`, owned by no saved entry.
    fn write_old_files(store: &Store) {
        store.write_image("old.png", b"1").unwrap();
        store.write_rich("old.rtf", b"2").unwrap();
        store.write_rich("old.html", b"3").unwrap();
    }

    fn assert_files(store: &Store, images: &[&str], rich: &[&str], when: &str) {
        assert_eq!(names_in(&store.images_dir()), images, "{when}");
        assert_eq!(names_in(&store.rich_dir()), rich, "{when}");
    }

    #[test]
    fn the_files_of_a_broken_history_outlive_later_starts_until_its_copy_is_gone() {
        let (dir, store) = store("store-broken-keeps-files");
        write_old_files(&store);
        fs::write(store.history_path(), br#"{"version":2,"entries":[]}"#).unwrap();
        assert!(store.load().is_err());
        let old_images = ["old.png"];
        let old_rich = ["old.html", "old.rtf"];
        assert_eq!(store.load().unwrap().entries, [], "no history.json now");
        assert_files(&store, &old_images, &old_rich, "a start without a history");

        store.write_image("new.png", b"4").unwrap();
        store.save(&[image("new", "h")]).unwrap();
        assert_eq!(store.load().unwrap().entries, [image("new", "h")]);
        assert_files(&store, &["new.png", "old.png"], &old_rich, "after a copy");

        fs::remove_file(dir.join("history.json.broken")).unwrap();
        assert_eq!(store.load().unwrap().entries, [image("new", "h")]);
        assert_files(
            &store,
            &["new.png"],
            &[],
            "the copy is gone: orphans purged",
        );
    }

    #[test]
    fn any_numbered_broken_copy_keeps_the_files_and_the_last_one_gone_lets_the_purge_run() {
        let (dir, store) = store("store-broken-numbered");
        write_old_files(&store);
        store.save(&[]).unwrap();
        let copies = ["history.json.broken.1", "history.json.broken.3"];
        for copy in copies {
            fs::write(dir.join(copy), b"x").unwrap();
        }
        for copy in copies {
            store.load().unwrap();
            assert_files(&store, &["old.png"], &["old.html", "old.rtf"], copy);
            fs::remove_file(dir.join(copy)).unwrap();
        }
        store.load().unwrap();
        assert_files(&store, &[], &[], "no copy left");
    }

    #[test]
    fn an_entry_deleted_next_to_a_broken_copy_takes_its_own_files_only() {
        let (dir, store) = store("store-broken-delete");
        write_old_files(&store);
        fs::write(dir.join("history.json.broken"), b"{").unwrap();
        let entries = vec![rich("a", true, true), image("img", "h"), text("t", "x")];
        store.write_image("img.png", b"5").unwrap();
        store.write_rich("a.rtf", b"6").unwrap();
        store.write_rich("a.html", b"7").unwrap();
        store.save(&entries).unwrap();
        let mut history = History::from_entries(store.load().unwrap().entries);
        for id in ["a", "img"] {
            store.delete_files(&delete(&mut history, id).unwrap());
        }
        store.save(&history.entries()).unwrap();
        assert_files(&store, &["old.png"], &["old.html", "old.rtf"], "deleted");
        store.load().unwrap();
        assert_files(&store, &["old.png"], &["old.html", "old.rtf"], "next start");
    }

    const FIXTURE: &str = r#"{
  "version": 1,
  "entries": [
    {
      "id": "a",
      "kind": {
        "type": "text",
        "text": "formatted"
      },
      "created_at": 100,
      "pinned": true,
      "source_app": "com.example.editor",
      "rich": {
        "rtf": "a.rtf"
      }
    },
    {
      "id": "img",
      "kind": {
        "type": "image",
        "file": "img.png",
        "sha256": "h",
        "width": 1,
        "height": 1
      },
      "created_at": 100,
      "pinned": false,
      "source_app": null
    }
  ]
}"#;

    fn fixture_entries() -> Vec<Entry> {
        let mut pinned = rich("a", true, false);
        pinned.pinned = true;
        pinned.source_app = Some("com.example.editor".into());
        vec![pinned, image("img", "h")]
    }

    #[test]
    fn the_file_is_written_byte_for_byte_as_before_and_is_the_owners_only() {
        let tmp = test_dir("store-fixture");
        let store = Store::new(tmp.join("clipboard"));
        store.save(&fixture_entries()).unwrap();
        assert_eq!(fs::read_to_string(store.history_path()).unwrap(), FIXTURE);
        assert_mode(&store.history_path(), 0o600);
        assert_mode(store.dir(), 0o700);
        store.write_image("img.png", b"png").unwrap();
        store.write_rich("a.rtf", b"rtf").unwrap();
        store.write_rich("orphan.html", b"x").unwrap();
        fs::write(store.history_path(), FIXTURE).unwrap();
        assert_eq!(store.load().unwrap().entries, fixture_entries());
        assert_eq!(names_in(&store.dir().join("rich")), ["a.rtf"], "swept");
        assert_eq!(names_in(&store.images_dir()), ["img.png"]);
    }

    #[test]
    fn a_newer_file_next_to_a_broken_copy_goes_to_the_next_number_with_the_whole_message() {
        let (_dir, store) = store("store-fixture-newer");
        store.write_image("keep.png", b"1").unwrap();
        fs::write(store.dir().join("history.json.broken"), b"older").unwrap();
        let newer = FIXTURE.replace("\"version\": 1", "\"version\": 2");
        fs::write(store.history_path(), &newer).unwrap();
        let path = store.history_path().display().to_string();
        assert_eq!(
            format!("{:#}", store.load().unwrap_err()),
            format!("moved to {path}.broken.1: broken {path}: unknown history version 2")
        );
        assert_eq!(
            fs::read_to_string(store.dir().join("history.json.broken.1")).unwrap(),
            newer
        );
        assert_eq!(names_in(&store.images_dir()), ["keep.png"], "not swept");
        fs::write(store.history_path(), b"{").unwrap();
        assert_eq!(
            format!("{:#}", store.load().unwrap_err()),
            format!(
                "moved to {path}.broken.2: broken {path}: not a history file: EOF while parsing \
                 an object at line 1 column 1"
            )
        );
        fs::write(store.history_path(), br#"{"version":1}"#).unwrap();
        assert_eq!(
            format!("{:#}", store.load().unwrap_err()),
            format!(
                "moved to {path}.broken.3: broken {path}: invalid history entries: missing field \
                 `entries` at line 1 column 13"
            )
        );
        assert_eq!(store.load().unwrap().entries, []);
        assert_eq!(
            names_in(&store.images_dir()),
            ["keep.png"],
            "the broken copies may own it"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_history_that_cannot_be_moved_aside_stays_and_says_so() {
        let (_dir, store) = store("store-fixture-stuck");
        fs::write(store.history_path(), b"x").unwrap();
        let path = store.history_path().display().to_string();
        set_mode(store.dir(), 0o500);
        let loaded = store.load().map_err(|e| format!("{e:#}"));
        set_mode(store.dir(), 0o700);
        let error = loaded.unwrap_err();
        assert!(
            error.starts_with(&format!(
                "cannot move it aside: Permission denied (os error 13): broken {path}: not a \
                 history file: "
            )),
            "{error}"
        );
        assert!(store.has_history_file());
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

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_opened_counts_as_holding_a_history() {
        let (_dir, store) = store("store-closed");
        for saved in [false, true] {
            if saved {
                store.save(&[]).unwrap();
            }
            assert_eq!(store.has_history_file(), saved);
            set_mode(store.dir(), 0o000);
            let closed = store.has_history_file();
            set_mode(store.dir(), 0o700);
            assert!(closed, "saved: {saved}");
        }
    }

    #[test]
    fn what_a_load_left_in_the_file_is_put_aside_only_when_it_reads_the_same() {
        let one = format!(r#"{{"version":1,"entries":[{},7]}}"#, good("x", false));
        let whole = format!(r#"{{"version":1,"entries":[{}]}}"#, good("x", false));
        let damaged = "{ not json";
        let cases = [
            ("the unread entry", one.as_str(), Some(1), Some("unread")),
            ("fewer unread", &one, Some(2), None),
            ("none unread", &whole, Some(1), None),
            ("still damaged", damaged, None, Some("broken")),
            ("damaged since", damaged, Some(1), Some("broken")),
            ("readable whole", &whole, None, None),
            ("readable in part", &one, None, None),
        ];
        for (name, content, dropped, aside) in cases {
            let (_dir, store) = store("store-again");
            fs::write(store.history_path(), content).unwrap();
            let put = store.put_aside_again(dropped);
            let Some(suffix) = aside else {
                assert!(put.is_err(), "{name}");
                assert_eq!(names_in(store.dir()), ["history.json"], "{name}");
                let left = fs::read_to_string(store.history_path()).unwrap();
                assert_eq!(left, content, "{name}");
                continue;
            };
            let kept = store.dir().join(format!("history.json.{suffix}"));
            assert_eq!(put.unwrap(), Some(kept.clone()), "{name}");
            let moved = suffix == "broken";
            assert_eq!(store.has_history_file(), !moved, "{name}");
            if moved {
                assert_eq!(fs::read_to_string(&kept).unwrap(), content, "{name}");
            }
        }
        let (_dir, gone) = store("store-again-gone");
        assert_eq!(gone.put_aside_again(Some(1)).unwrap(), None);
        assert_eq!(gone.put_aside_again(None).unwrap(), None);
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
        store.delete_files(&["a.png".into(), "never-existed.png".into()]);
        assert_eq!(names_in(&store.images_dir()), Vec::<String>::new());
    }

    mod image_names {
        use super::*;

        /// A store with `images/a.png` and a PNG outside the images dir (`<dir>/secret.png`).
        fn store_with_outside_file(
            name: &str,
        ) -> (toolcrab_core::testing::TempDir, Store, PathBuf) {
            let (dir, store) = store(name);
            store.write_image("a.png", b"1").unwrap();
            let outside = store.dir().join("secret.png");
            fs::write(&outside, b"secret").unwrap();
            (dir, store, outside)
        }

        #[test]
        fn image_path_accepts_a_plain_png_name_stored_or_missing() {
            let (_dir, store, _) = store_with_outside_file("store-image-path-plain");
            assert_eq!(
                store.image_path("a.png"),
                Some(store.images_dir().join("a.png"))
            );
            assert_eq!(
                store.image_path("gone.png"),
                Some(store.images_dir().join("gone.png")),
                "a missing file keeps its path: the row shows it as missing"
            );
        }

        #[test]
        fn image_path_refuses_names_that_leave_the_images_dir() {
            let (_dir, store, outside) = store_with_outside_file("store-image-path-escape");
            let absolute = outside.to_str().unwrap().to_string();
            for name in [
                "../secret.png",
                "../../secret.png",
                "..",
                ".",
                "",
                &absolute,
                "sub/a.png",
                "sub\\a.png",
                "/a.png",
                "a.rtf",
                ".hidden.png",
            ] {
                assert_eq!(store.image_path(name), None, "{name:?}");
            }
        }

        #[cfg(unix)]
        #[test]
        fn image_path_refuses_a_symlink_that_resolves_outside() {
            let (_dir, store, outside) = store_with_outside_file("store-image-path-link");
            let images = store.images_dir();
            symlink(&outside, images.join("evil.png"));
            symlink(images.join("nowhere.png"), images.join("dangling.png"));
            symlink(images.join("a.png"), images.join("alias.png"));
            assert_eq!(store.image_path("evil.png"), None);
            assert_eq!(store.image_path("dangling.png"), None);
            assert_eq!(
                store.image_path("alias.png"),
                Some(images.join("alias.png")),
                "a link to a stored PNG stays inside"
            );
        }

        #[test]
        fn write_image_refuses_a_name_outside_the_images_dir() {
            let (_dir, store) = store("store-write-image-escape");
            assert!(store.write_image("../x.png", b"1").is_err());
            assert!(!store.dir().join("x.png").exists());
        }

        #[test]
        fn stored_image_is_a_file_directly_inside_the_images_dir() {
            let (_dir, store, outside) = store_with_outside_file("store-is-stored-image");
            let images = store.images_dir();
            fs::create_dir(images.join("sub")).unwrap();
            fs::write(images.join("sub").join("b.png"), b"1").unwrap();
            fs::create_dir(images.join("dir.png")).unwrap();
            assert!(is_stored_image(&images, &images.join("a.png")));
            for path in [
                images.join("gone.png"),
                images.join("..").join("secret.png"),
                outside.clone(),
                images.join("sub").join("b.png"),
                images.join("dir.png"),
                images.clone(),
                PathBuf::new(),
                PathBuf::from("a.png"),
            ] {
                assert!(!is_stored_image(&images, &path), "{}", path.display());
            }
        }

        #[cfg(unix)]
        #[test]
        fn stored_image_refuses_a_symlink_that_resolves_outside() {
            let (_dir, store, outside) = store_with_outside_file("store-is-stored-image-link");
            let images = store.images_dir();
            symlink(&outside, images.join("evil.png"));
            symlink(images.join("a.png"), images.join("alias.png"));
            assert!(!is_stored_image(&images, &images.join("evil.png")));
            assert!(is_stored_image(&images, &images.join("alias.png")));
        }
    }
}
