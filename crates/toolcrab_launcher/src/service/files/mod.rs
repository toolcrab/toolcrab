//! The names, dates and sizes of the files in the folders the user chose. In memory only: nothing
//! here is written to the disk, and no file is opened.

mod asking;
pub mod find;
pub mod kind;
pub mod preview;
pub mod recent;
pub mod roots;
pub mod search;
pub mod service;
pub mod skip;
pub mod walk;

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use super::fold::fold;
use kind::FileKind;
use skip::SkipRule;

/// The most entries of all chosen folders together.
pub const MAX_ENTRIES: usize = 1_000_000;

/// The entries of one block, which is filled once and never moved again.
const BLOCK: usize = 4096;

/// The number of the chosen folder itself among the folders of its part.
const ROOT: u32 = 0;

/// All known files: one part for each chosen folder. Never changed; a new one shares the parts
/// that stay.
#[derive(Debug, Clone, Default)]
pub struct FileIndex {
    parts: Vec<Arc<RootFiles>>,
}

impl FileIndex {
    pub fn parts(&self) -> &[Arc<RootFiles>] {
        &self.parts
    }

    /// This index with `part` in the place of the part of the same root, or added at the end.
    pub fn with_part(&self, part: Arc<RootFiles>) -> Self {
        let mut parts = self.parts.clone();
        match parts.iter_mut().find(|old| old.root == part.root) {
            Some(old) => *old = part,
            None => parts.push(part),
        }
        Self { parts }
    }

    /// The part of the walk that started in `root`.
    pub fn part(&self, root: &Path) -> Option<&Arc<RootFiles>> {
        self.parts.iter().find(|part| part.root == root)
    }

    /// This index with only the parts whose root `keep` accepts.
    pub fn retain(&self, keep: impl Fn(&Path) -> bool) -> Self {
        let parts = self.parts.iter().filter(|part| keep(&part.root));
        Self {
            parts: parts.cloned().collect(),
        }
    }

    pub fn len(&self) -> usize {
        self.parts.iter().map(|part| part.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The most entries a new part of `root` may have, so that all parts together stay within
    /// [`MAX_ENTRIES`]. It holds only until another part is replaced: walk one root at a time.
    pub fn room_for(&self, root: &Path) -> usize {
        let others = self.parts.iter().filter(|part| part.root != root);
        MAX_ENTRIES.saturating_sub(others.map(|part| part.len()).sum())
    }

    /// Whether files are missing because there are more than [`MAX_ENTRIES`].
    pub fn is_cut(&self) -> bool {
        self.parts.iter().any(|part| part.cut)
    }
}

/// The files and folders in one chosen folder, without that folder itself.
#[derive(Debug)]
pub struct RootFiles {
    root: PathBuf,
    /// All but the last hold [`BLOCK`] entries.
    blocks: Vec<Block>,
    folders: Vec<Folder>,
    /// The exact names of the entries whose name is not valid Unicode, by entry number.
    odd_names: HashMap<u32, OsString>,
    cut: bool,
}

#[derive(Debug, Default)]
struct Block {
    rows: Vec<Row>,
    /// The names of `rows`, one after another.
    names: String,
    /// The folded names that differ from the name, one after another.
    folded: String,
}

impl Block {
    fn name(&self, place: usize) -> &str {
        piece(&self.names, &self.rows, place, |row| row.name_end)
    }

    /// The name in the form of [`fold`]; one that folds to nothing is given as it is.
    fn folded(&self, place: usize) -> &str {
        match piece(&self.folded, &self.rows, place, |row| row.folded_end) {
            "" => self.name(place),
            folded => folded,
        }
    }
}

/// The text of the row at `place` in `texts`, which holds those of all rows.
fn piece<'a>(texts: &'a str, rows: &[Row], place: usize, end: impl Fn(&Row) -> u32) -> &'a str {
    let start = place.checked_sub(1).map_or(0, |before| end(&rows[before]));
    &texts[start as usize..end(&rows[place]) as usize]
}

#[derive(Debug)]
struct Row {
    modified: i64,
    created: i64,
    size: u64,
    parent: u32,
    /// Where its name ends in `Block::names`; it starts where the one before ends.
    name_end: u32,
    /// As `name_end`, in `Block::folded`. A row without a text there folds to its name.
    folded_end: u32,
    kind: FileKind,
    is_package: bool,
    cloud_only: bool,
}

/// A folder that holds entries. The first one stands for [`ROOT`]: its fields mean nothing.
#[derive(Debug)]
struct Folder {
    parent: u32,
    name: Box<OsStr>,
}

/// `Row::modified` and `Row::created` of a date the system does not tell.
const NO_DATE: i64 = i64::MIN;

impl RootFiles {
    /// The folder the walk started in, as given to [`RootFilesBuilder::new`].
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn len(&self) -> usize {
        entries(&self.blocks)
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// Whether entries were refused for lack of room.
    pub fn is_cut(&self) -> bool {
        self.cut
    }

    /// The entry with this number; the numbers go from 0 to `len()`.
    pub fn entry(&self, number: usize) -> Option<Entry<'_>> {
        let block = self.blocks.get(number / BLOCK)?;
        let place = number % BLOCK;
        let row = block.rows.get(place)?;
        Some(Entry {
            part: self,
            number: number as u32,
            row,
            text: block.name(place),
            folded: block.folded(place),
        })
    }

    pub fn entries(&self) -> impl Iterator<Item = Entry<'_>> {
        (0..self.len()).filter_map(|number| self.entry(number))
    }

    fn folder_path(&self, mut number: u32) -> PathBuf {
        let mut names = Vec::new();
        while number != ROOT {
            let folder = &self.folders[number as usize];
            names.push(&folder.name);
            number = folder.parent;
        }
        let mut path = self.root.clone();
        path.extend(names.into_iter().rev().map(Path::new));
        path
    }
}

fn entries(blocks: &[Block]) -> usize {
    blocks
        .last()
        .map_or(0, |last| (blocks.len() - 1) * BLOCK + last.rows.len())
}

/// One file or folder of the index.
#[derive(Debug, Clone, Copy)]
pub struct Entry<'a> {
    part: &'a RootFiles,
    number: u32,
    row: &'a Row,
    text: &'a str,
    folded: &'a str,
}

impl<'a> Entry<'a> {
    /// The name to show and to search in; not the exact one when that is not valid Unicode.
    pub fn text(&self) -> &'a str {
        self.text
    }

    /// [`Entry::text`] in the form of [`fold`].
    pub fn folded(&self) -> &'a str {
        self.folded
    }

    /// The name exactly as the system gives it.
    pub fn name(&self) -> &'a OsStr {
        match self.part.odd_names.get(&self.number) {
            Some(name) => name,
            None => OsStr::new(self.text),
        }
    }

    /// The exact path, which opens the file.
    pub fn path(&self) -> PathBuf {
        let mut path = self.folder();
        path.push(self.name());
        path
    }

    /// The path of the folder it is in.
    pub fn folder(&self) -> PathBuf {
        self.part.folder_path(self.row.parent)
    }

    /// The number of the folder it is in, the same for all entries of that folder in this part.
    pub fn folder_number(&self) -> u32 {
        self.row.parent
    }

    /// In seconds since 1970, negative before; `None` when the system does not tell it.
    pub fn modified(&self) -> Option<i64> {
        Some(self.row.modified).filter(|date| *date != NO_DATE)
    }

    /// As [`Entry::modified`].
    pub fn created(&self) -> Option<i64> {
        Some(self.row.created).filter(|date| *date != NO_DATE)
    }

    /// In bytes; `None` for a folder and a package, whose content is not counted.
    pub fn size(&self) -> Option<u64> {
        (!self.is_folder() && !self.is_package()).then_some(self.row.size)
    }

    pub fn kind(&self) -> FileKind {
        self.row.kind
    }

    /// False for a package and for a link to a folder.
    pub fn is_folder(&self) -> bool {
        self.row.kind == FileKind::Folder
    }

    /// Whether it is a macOS package: a folder that is shown and opened like one file.
    pub fn is_package(&self) -> bool {
        self.row.is_package
    }

    /// Whether its content is still in the cloud: reading it would download it.
    pub fn is_cloud_only(&self) -> bool {
        self.row.cloud_only
    }
}

/// What a walk found out about one file or folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Starts with the root of the walk.
    pub path: PathBuf,
    /// In seconds since 1970.
    pub modified: Option<i64>,
    pub created: Option<i64>,
    pub size: u64,
    pub kind: FileKind,
    pub is_package: bool,
    pub cloud_only: bool,
}

impl Found {
    /// `metadata` is that of the item itself from its folder's listing, `rule` the answer of
    /// `SkipRules::rule` for it.
    pub fn new(path: PathBuf, metadata: &Metadata, rule: Option<SkipRule>) -> Self {
        let is_package = rule.is_some_and(SkipRule::is_package);
        Self {
            modified: metadata.modified().ok().map(seconds),
            created: metadata.created().ok().map(seconds),
            size: metadata.len(),
            kind: if metadata.is_dir() && !is_package {
                FileKind::Folder
            } else {
                FileKind::of_file(&path)
            },
            is_package,
            cloud_only: toolcrab_platform::is_cloud_only(metadata),
            path,
        }
    }
}

/// Whole seconds since 1970, rounded down.
fn seconds(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => after.as_secs() as i64,
        Err(before) => {
            let before = before.duration();
            -(before.as_secs() as i64) - i64::from(before.subsec_nanos() > 0)
        }
    }
}

/// Collects one part while its walk runs. The entries go straight to their final place.
pub struct RootFilesBuilder {
    part: RootFiles,
    /// The numbers of the known folders by path.
    numbers: HashMap<PathBuf, u32>,
    room: usize,
}

impl RootFilesBuilder {
    /// `room` is the most entries to take, from [`FileIndex::room_for`].
    pub fn new(root: PathBuf, room: usize) -> Self {
        Self {
            numbers: HashMap::from([(root.clone(), ROOT)]),
            part: RootFiles {
                root,
                blocks: Vec::new(),
                folders: vec![Folder {
                    parent: ROOT,
                    name: Box::default(),
                }],
                odd_names: HashMap::new(),
                cut: false,
            },
            room,
        }
    }

    /// Adds entries in any order: a file may come before its folder. The root itself and what is
    /// not in it are left out. False when an entry did not fit: the part is then marked as cut
    /// and the walk can stop.
    pub fn add(&mut self, batch: impl IntoIterator<Item = Found>) -> bool {
        for found in batch {
            let Some(name) = found.path.file_name() else {
                continue;
            };
            let Some(parent) = found.path.parent() else {
                continue;
            };
            if !parent.starts_with(&self.part.root) {
                continue;
            }
            if self.part.len() >= self.room {
                self.part.cut = true;
                return false;
            }
            let parent = self.folder(parent);
            self.push(name, parent, &found);
        }
        true
    }

    /// How many entries were taken so far.
    pub fn len(&self) -> usize {
        self.part.len()
    }

    pub fn is_empty(&self) -> bool {
        self.part.is_empty()
    }

    pub fn finish(mut self) -> RootFiles {
        if let Some(last) = self.part.blocks.last_mut() {
            last.rows.shrink_to_fit();
            last.names.shrink_to_fit();
            last.folded.shrink_to_fit();
        }
        self.part.blocks.shrink_to_fit();
        self.part.folders.shrink_to_fit();
        self.part
    }

    /// The number of the folder at `path`, which is the root or in it.
    fn folder(&mut self, path: &Path) -> u32 {
        if let Some(number) = self.numbers.get(path) {
            return *number;
        }
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return ROOT;
        };
        let parent = self.folder(parent);
        let number = self.part.folders.len() as u32;
        self.part.folders.push(Folder {
            parent,
            name: name.into(),
        });
        self.numbers.insert(path.to_path_buf(), number);
        number
    }

    fn push(&mut self, name: &OsStr, parent: u32, found: &Found) {
        let number = self.part.len();
        if number.is_multiple_of(BLOCK) {
            if let Some(full) = self.part.blocks.last_mut() {
                full.names.shrink_to_fit();
                full.folded.shrink_to_fit();
            }
            self.part.blocks.push(Block {
                rows: Vec::with_capacity(BLOCK),
                names: String::new(),
                folded: String::new(),
            });
        }
        let text = name.to_string_lossy();
        if name.to_str().is_none() {
            self.part.odd_names.insert(number as u32, name.to_owned());
        }
        if let Some(block) = self.part.blocks.last_mut() {
            block.names.push_str(&text);
            let folded = fold(&text);
            if folded != text {
                block.folded.push_str(&folded);
            }
            block.rows.push(Row {
                modified: found.modified.unwrap_or(NO_DATE),
                created: found.created.unwrap_or(NO_DATE),
                size: found.size,
                parent,
                name_end: block.names.len() as u32,
                folded_end: block.folded.len() as u32,
                kind: found.kind,
                is_package: found.is_package,
                cloud_only: found.cloud_only,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use toolcrab_core::testing::TempDir;

    use super::skip::{Facts, Os, SkipRules};
    use super::*;

    fn found(path: &str) -> Found {
        Found {
            path: path.into(),
            modified: Some(1_700_000_000),
            created: None,
            size: 7,
            kind: FileKind::of_file(Path::new(path)),
            is_package: false,
            cloud_only: false,
        }
    }

    fn part(root: &str, room: usize, paths: &[&str]) -> RootFiles {
        let mut builder = RootFilesBuilder::new(root.into(), room);
        builder.add(paths.iter().map(|path| found(path)));
        builder.finish()
    }

    fn paths(part: &RootFiles) -> Vec<PathBuf> {
        part.entries().map(|entry| entry.path()).collect()
    }

    #[test]
    fn an_entry_gives_back_what_was_found() {
        let mut builder = RootFilesBuilder::new("/r".into(), 10);
        builder.add([
            Found {
                created: Some(-5),
                cloud_only: true,
                ..found("/r/a/Счёт.pdf")
            },
            Found {
                kind: FileKind::Folder,
                modified: None,
                ..found("/r/a")
            },
            Found {
                is_package: true,
                ..found("/r/a/Notes.rtfd")
            },
        ]);
        let part = builder.finish();
        let [file, folder, package] = [0, 1, 2].map(|number| part.entry(number).unwrap());
        assert!(part.entry(3).is_none());

        assert_eq!(file.text(), "Счёт.pdf");
        assert_eq!(file.name(), "Счёт.pdf");
        assert_eq!(file.path(), Path::new("/r/a/Счёт.pdf"));
        assert_eq!(file.folder(), Path::new("/r/a"));
        assert_eq!(file.folder_number(), package.folder_number());
        assert_ne!(file.folder_number(), folder.folder_number());
        assert_eq!(
            (file.modified(), file.created(), file.size()),
            (Some(1_700_000_000), Some(-5), Some(7))
        );
        assert_eq!(file.kind(), FileKind::Pdf);
        assert!(file.is_cloud_only() && !file.is_folder() && !file.is_package());

        assert_eq!(folder.path(), Path::new("/r/a"));
        assert!(folder.is_folder() && !folder.is_cloud_only());
        assert_eq!((folder.modified(), folder.size()), (None, None));

        assert!(package.is_package() && !package.is_folder());
        assert_eq!((package.kind(), package.size()), (FileKind::Document, None));
    }

    #[test]
    fn folded_names_stand_beside_the_names() {
        let names = ["Счёт", "plain", "\u{200e}", "Résumé", "resume", "И\u{306}"];
        let paths = names.map(|name| format!("/r/{name}"));
        let part = part("/r", 9, &paths.each_ref().map(String::as_str));
        let folded: Vec<_> = part.entries().map(|entry| entry.folded()).collect();
        assert_eq!(
            folded,
            ["счет", "plain", "\u{200e}", "resume", "resume", "й"]
        );
        assert!(part.entries().map(|entry| entry.text()).eq(names));
        assert_eq!(size_of::<Row>(), 40);
    }

    #[test]
    fn a_file_may_come_before_its_folder() {
        let all = ["/r/a/b/c.txt", "/r/a/b", "/r/z", "/r/a", "/r/a/b/d.txt"];
        assert_eq!(paths(&part("/r", 10, &all)), all.map(PathBuf::from));
    }

    #[test]
    fn the_root_and_what_is_outside_are_left_out() {
        let part = part("/r", 10, &["/r", "/", "/rr/a", "/other", "a", "/r/a"]);
        assert_eq!(paths(&part), [PathBuf::from("/r/a")]);
        assert!(!part.is_cut());
    }

    #[test]
    fn a_part_is_cut_only_when_an_entry_did_not_fit() {
        for (count, kept, cut) in [(2, 2, false), (3, 3, false), (4, 3, true)] {
            let mut builder = RootFilesBuilder::new("/r".into(), 3);
            let fits = builder.add((0..count).map(|n| found(&format!("/r/{n}"))));
            assert_eq!((fits, builder.len()), (!cut, kept));
            let part = builder.finish();
            assert_eq!((part.len(), part.is_cut()), (kept, cut));
            assert_eq!(
                FileIndex::default().with_part(Arc::new(part)).is_cut(),
                cut,
                "{count}"
            );
        }
        assert!(part("/r", 0, &["/r/a"]).is_cut());
        assert!(!part("/r", 0, &[]).is_cut());
    }

    #[test]
    fn entries_are_found_across_blocks() {
        for count in [BLOCK - 1, BLOCK, BLOCK + 1, 2 * BLOCK + 3] {
            let names: Vec<_> = (0..count)
                .map(|n| format!("/r/{}/{n}.txt", n % 7))
                .collect();
            let mut builder = RootFilesBuilder::new("/r".into(), count);
            for batch in names.chunks(100) {
                assert!(builder.add(batch.iter().map(|path| found(path))));
            }
            let part = builder.finish();
            assert_eq!(part.len(), count);
            assert!(paths(&part).iter().eq(names.iter().map(Path::new)));
            assert!(part.entry(count).is_none());
        }
    }

    #[test]
    fn replacing_one_part_keeps_the_others() {
        let [a, b] = ["/a", "/b"].map(|root| Arc::new(part(root, 9, &[&format!("{root}/x")])));
        let index = FileIndex::default().with_part(a.clone()).with_part(b);
        assert_eq!(index.len(), 2);

        let new = Arc::new(part("/b", 9, &["/b/x", "/b/y", "/b/z"]));
        let next = index.with_part(new.clone());
        assert_eq!((next.len(), next.parts().len()), (4, 2));
        assert!(Arc::ptr_eq(&next.parts()[0], &a));
        assert!(Arc::ptr_eq(&next.parts()[1], &new));
        assert_eq!(index.len(), 2, "the old index does not change");
    }

    #[test]
    fn the_room_of_a_root_does_not_count_its_old_part() {
        let index = FileIndex::default()
            .with_part(Arc::new(part("/a", 9, &["/a/x", "/a/y"])))
            .with_part(Arc::new(part("/b", 9, &["/b/x"])));
        for (root, room) in [
            ("/a", MAX_ENTRIES - 1),
            ("/b", MAX_ENTRIES - 2),
            ("/c", MAX_ENTRIES - 3),
        ] {
            assert_eq!(index.room_for(Path::new(root)), room, "{root}");
        }
        assert!(FileIndex::default().is_empty());
    }

    #[test]
    fn dates_are_whole_seconds_rounded_down() {
        for (time, expected) in [
            (UNIX_EPOCH, 0),
            (UNIX_EPOCH + Duration::from_millis(1_999), 1),
            (UNIX_EPOCH - Duration::from_millis(1_000), -1),
            (UNIX_EPOCH - Duration::from_millis(1_500), -2),
        ] {
            assert_eq!(seconds(time), expected, "{time:?}");
        }
    }

    // The bytes are given to the index directly: macOS refuses to create such a file.
    #[cfg(unix)]
    #[test]
    fn names_that_are_not_unicode_stay_exact() {
        use std::os::unix::ffi::OsStrExt;

        let bad = |bytes: &[u8]| Path::new("/r").join(OsStr::from_bytes(bytes));
        let paths_in = [
            bad(b"\xd0\xe5\xf7\xfc/\xff\xfe.txt"),
            bad(b"good.txt"),
            bad(b"\xff\xfd.txt"),
        ];
        let mut builder = RootFilesBuilder::new("/r".into(), 9);
        builder.add(paths_in.iter().map(|path| Found {
            path: path.clone(),
            ..found("")
        }));
        let part = builder.finish();
        assert_eq!(paths(&part), paths_in);
        assert_eq!(part.entry(0).unwrap().text(), "\u{fffd}\u{fffd}.txt");
        assert_eq!(part.entry(0).unwrap().name().as_bytes(), b"\xff\xfe.txt");
        assert_eq!(part.entry(1).unwrap().text(), "good.txt");
    }

    #[test]
    fn a_real_tree_gives_paths_that_open() {
        let dir = TempDir::new("files-real-tree");
        std::fs::create_dir_all(dir.join("a/Notes.rtfd")).unwrap();
        // A decomposed `й`: the index must not compose it.
        let file = dir.join("a/и\u{306}.txt");
        std::fs::write(&file, "12345").unwrap();

        let rules = SkipRules::new(Os::Mac, None);
        let mut builder = RootFilesBuilder::new(dir.to_path_buf(), 9);
        for folder in [dir.join("a"), dir.to_path_buf()] {
            builder.add(std::fs::read_dir(folder).unwrap().map(|entry| {
                let entry = entry.unwrap();
                let metadata = entry.metadata().unwrap();
                let rule = rules.rule(&Facts::listed(&entry.path(), &metadata));
                Found::new(entry.path(), &metadata, rule)
            }));
        }
        let part = builder.finish();
        assert_eq!(part.len(), 3);
        for entry in part.entries() {
            assert!(entry.path().exists());
            assert!(entry.modified().is_some());
            match entry.text() {
                "a" => assert!(entry.is_folder()),
                "Notes.rtfd" => assert!(entry.is_package() && !entry.is_folder()),
                _ => {
                    assert_eq!(entry.path(), file);
                    assert_eq!(entry.size(), Some(5));
                }
            }
        }
    }
}
