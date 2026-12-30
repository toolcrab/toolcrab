//! The clipboard history list: newest first, duplicates merged, a limit on unpinned entries.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use toolcrab_platform::AppId;

/// How many unpinned entries are kept. Pinned entries do not count.
pub const MAX_UNPINNED: usize = 50;

/// How long after its latest copy an entry still marked [`SecretMark::Likely`] is deleted (when
/// enabled).
pub const LIKELY_SECRET_LIFETIME_SECS: u64 = 5 * 60;

/// One remembered copy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub kind: EntryKind,
    /// Unix time in seconds of the latest copy of this content.
    pub created_at: u64,
    /// Pinned entries are never dropped by the limit.
    pub pinned: bool,
    /// The app the copy came from, when known.
    pub source_app: Option<AppId>,
    /// The formatting of a text or link copy, stored as files beside the history (absent in
    /// files written before formatting was kept, and for plain copies).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rich: Option<RichFiles>,
    /// Set on a text copy that looks like a password or token (absent in older files; a value
    /// this version does not know reads as absent).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_mark"
    )]
    pub secret: Option<SecretMark>,
    /// How the copy was made when it is not an ordinary copy (absent in older files; a value
    /// this version does not know reads as absent).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_origin"
    )]
    pub origin: Option<Origin>,
}

/// What is known about an entry that looks secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SecretMark {
    /// Classified as a likely password or token at capture.
    Likely,
    /// The user said to keep it; it is never flagged again.
    Kept,
}

impl SecretMark {
    /// The word in `history.json` and in command output.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Likely => "likely",
            Self::Kept => "kept",
        }
    }
}

fn lenient_mark<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<SecretMark>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(match value.as_ref().and_then(serde_json::Value::as_str) {
        Some("likely") => Some(SecretMark::Likely),
        Some("kept") => Some(SecretMark::Kept),
        _ => None,
    })
}

/// How a copy was made, when it was not copied by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    /// Copy on select put the selected text on the clipboard.
    Selection,
}

impl Origin {
    /// The word in `history.json` and in command output.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Selection => "selection",
        }
    }
}

fn lenient_origin<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Origin>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(match value.as_ref().and_then(serde_json::Value::as_str) {
        Some("selection") => Some(Origin::Selection),
        _ => None,
    })
}

/// The file names of a copy's formatting flavours, in `<dir>/rich/`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RichFiles {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtf: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
}

impl RichFiles {
    fn names(&self) -> impl Iterator<Item = &str> {
        self.rtf.iter().chain(self.html.iter()).map(String::as_str)
    }
}

impl Entry {
    /// The files this entry owns beside the history: its image and its formatting flavours.
    pub fn owned_files(&self) -> Vec<String> {
        self.kind
            .image_file()
            .into_iter()
            .chain(self.rich.iter().flat_map(RichFiles::names))
            .map(str::to_string)
            .collect()
    }

    /// The app the copy came from. Only text copies name one: for an image or files the
    /// frontmost app at the copy says nothing (a screenshot over Slack is not Slack's).
    pub fn app(&self) -> Option<&AppId> {
        self.kind
            .is_text()
            .then_some(self.source_app.as_ref())
            .flatten()
    }

    /// Whether both are the same entry, or two entries of the same content.
    pub(super) fn is_same(&self, other: &Entry) -> bool {
        self.id == other.id || self.kind.same_content(&other.kind)
    }

    pub fn is_likely_secret(&self) -> bool {
        self.secret == Some(SecretMark::Likely)
    }

    /// True when it is unpinned, marked [`SecretMark::Likely`] and its latest copy is at least
    /// [`LIKELY_SECRET_LIFETIME_SECS`] before `now` (Unix seconds).
    pub fn is_expired_secret(&self, now: u64) -> bool {
        self.is_likely_secret()
            && !self.pinned
            && now.saturating_sub(self.created_at) >= LIKELY_SECRET_LIFETIME_SECS
    }

    /// True when the entry has formatting to paste.
    pub fn has_rich(&self) -> bool {
        self.rich
            .as_ref()
            .is_some_and(|rich| rich.names().next().is_some())
    }
}

/// What was copied.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum EntryKind {
    Text {
        text: String,
    },
    /// Text that is exactly one http(s) URL.
    Link {
        url: String,
    },
    /// PNG stored as `images/<file>`; `sha256` detects duplicates. Size is `None` when the
    /// PNG header could not be read.
    Image {
        file: String,
        sha256: String,
        width: Option<u32>,
        height: Option<u32>,
    },
    Files {
        paths: Vec<PathBuf>,
    },
}

impl EntryKind {
    /// True when both describe the same copied content (text compared without surrounding
    /// whitespace, images by hash, files by the exact path list).
    pub(super) fn same_content(&self, other: &EntryKind) -> bool {
        use EntryKind::*;
        match (self, other) {
            (Text { text: a } | Link { url: a }, Text { text: b } | Link { url: b }) => {
                a.trim() == b.trim()
            }
            (Image { sha256: a, .. }, Image { sha256: b, .. }) => a == b,
            (Files { paths: a }, Files { paths: b }) => a == b,
            _ => false,
        }
    }

    /// Text or a link: the kinds a source app and the app rules apply to.
    pub fn is_text(&self) -> bool {
        matches!(self, EntryKind::Text { .. } | EntryKind::Link { .. })
    }

    /// The image file name, for kinds that own one.
    pub fn image_file(&self) -> Option<&str> {
        match self {
            EntryKind::Image { file, .. } => Some(file),
            _ => None,
        }
    }
}

/// How [`History::insert`] merges a copy into the entry with the same content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Merge {
    /// The copy's formatting and origin replace the entry's.
    Copy,
    /// Toolcrab's own write: the entry keeps its formatting and origin.
    Own,
    /// Copy on select: the entry keeps its formatting and takes the copy's origin.
    Selection,
}

/// An entry taken out of the history, with its place in copy order.
#[derive(Debug, Clone, PartialEq)]
pub struct Taken {
    pub entry: Entry,
    serial: i64,
}

/// The history. Kept internally in copy order (newest first) and shown pinned-first, so an
/// unpinned entry returns to its copy-order place.
///
/// Decision record: `docs/adr/0121-clipboard-entry-put-back.md`.
#[derive(Debug, Default)]
pub struct History {
    entries: Vec<Entry>,
    /// The serial of each entry's latest copy, at the same index as in `entries`: a newer copy has
    /// a higher one, so they strictly fall. Never saved.
    serials: Vec<i64>,
    /// The highest serial given so far. Loaded entries have it or lower ones.
    last_serial: i64,
}

impl History {
    /// A history with these entries in copy order, newest first (as saved on disk).
    pub fn from_entries(entries: Vec<Entry>) -> Self {
        let serials = (0..).map(|age: i64| -age).take(entries.len()).collect();
        Self {
            entries,
            serials,
            last_serial: 0,
        }
    }

    fn next_serial(&mut self) -> i64 {
        self.last_serial += 1;
        self.last_serial
    }

    fn add_on_top(&mut self, entry: Entry) {
        let serial = self.next_serial();
        self.entries.insert(0, entry);
        self.serials.insert(0, serial);
    }

    fn remove_at(&mut self, index: usize) -> Taken {
        Taken {
            entry: self.entries.remove(index),
            serial: self.serials.remove(index),
        }
    }

    fn retain(&mut self, keep: impl FnMut(&Entry) -> bool) {
        let kept: Vec<bool> = self.entries.iter().map(keep).collect();
        let mut entry_kept = kept.iter();
        self.entries.retain(|_| entry_kept.next() == Some(&true));
        let mut serial_kept = kept.iter();
        self.serials.retain(|_| serial_kept.next() == Some(&true));
    }

    /// The entries as shown: pinned first, then the rest; each group newest first.
    pub fn entries(&self) -> Vec<Entry> {
        let (pinned, unpinned): (Vec<&Entry>, Vec<&Entry>) =
            self.entries.iter().partition(|entry| entry.pinned);
        pinned.into_iter().chain(unpinned).cloned().collect()
    }

    /// The entries in copy order, newest first: what is saved.
    pub fn in_copy_order(&self) -> &[Entry] {
        &self.entries
    }

    /// Puts `entry` on top of its group. If the same content is already present, that entry moves
    /// up instead, keeping its id, pin, image and secret mark (it takes the new copy's mark only
    /// when it had none); its time is updated, its source app too when the new copy names one, and
    /// its formatting and origin become the new copy's (also none). Then drops the oldest unpinned
    /// entries beyond [`MAX_UNPINNED`].
    ///
    /// Returns the files (images, formatting) no entry refers to any more, for the caller to
    /// delete.
    pub fn add(&mut self, entry: Entry) -> Vec<String> {
        self.insert(entry, Merge::Copy)
    }

    /// True when `kind` is the same content as the newest copy, by the rule [`History::add`] merges
    /// by: a copy of it again moves nothing and is no new copy to announce.
    pub fn is_latest(&self, kind: &EntryKind) -> bool {
        self.entries
            .first()
            .is_some_and(|latest| latest.kind.same_content(kind))
    }

    /// Like [`History::add`] for a copy Toolcrab itself wrote (choosing an entry): an existing
    /// entry keeps its formatting, so a plain paste does not lose it, and its origin. `entry`
    /// should carry no formatting.
    pub fn add_own(&mut self, entry: Entry) -> Vec<String> {
        self.insert(entry, Merge::Own)
    }

    /// Like [`History::add`] for the plain text copy on select wrote: `entry` is marked
    /// [`Origin::Selection`], and an existing entry keeps its formatting but takes the mark.
    pub fn add_selection(&mut self, entry: Entry) -> Vec<String> {
        let entry = Entry {
            origin: Some(Origin::Selection),
            ..entry
        };
        self.insert(entry, Merge::Selection)
    }

    /// Decision record: `docs/adr/0052-clipboard-history-on-disk.md`.
    fn insert(&mut self, entry: Entry, merge: Merge) -> Vec<String> {
        let mut orphans = Vec::new();
        let existing = self
            .entries
            .iter()
            .position(|old| old.kind.same_content(&entry.kind));
        match existing {
            Some(index) => {
                let mut old = self.remove_at(index).entry;
                if let Some(file) = entry.kind.image_file()
                    && old.kind.image_file() != Some(file)
                {
                    orphans.push(file.to_string());
                }
                old.created_at = entry.created_at;
                old.secret = old.secret.or(entry.secret);
                if entry.source_app.is_some() {
                    old.source_app = entry.source_app;
                }
                if merge != Merge::Own {
                    old.origin = entry.origin;
                }
                let dropped = if merge == Merge::Copy {
                    std::mem::replace(&mut old.rich, entry.rich)
                } else {
                    entry.rich
                };
                orphans.extend(
                    dropped
                        .iter()
                        .flat_map(RichFiles::names)
                        .map(str::to_string),
                );
                self.add_on_top(old);
            }
            None => self.add_on_top(entry),
        }
        orphans.extend(self.trim());
        orphans
    }

    /// Pins or unpins the entry with `id`; `None` when there is no such entry. Unpinning can push
    /// the oldest unpinned entry over the limit; its files are returned as orphans.
    pub fn set_pinned(&mut self, id: &str, pinned: bool) -> Option<Vec<String>> {
        let entry = self.entries.iter_mut().find(|entry| entry.id == id)?;
        entry.pinned = pinned;
        Some(self.trim())
    }

    /// Takes the entry with `id` out; [`History::put_back`] can bring it back. `None` when there is
    /// no such entry.
    pub fn take(&mut self, id: &str) -> Option<Taken> {
        let index = self.entries.iter().position(|entry| entry.id == id)?;
        Some(self.remove_at(index))
    }

    /// Takes out every unpinned entry, or every entry when `all`, in copy order.
    pub fn take_cleared(&mut self, all: bool) -> Vec<Taken> {
        let ids: Vec<String> = self
            .entries
            .iter()
            .filter(|entry| all || !entry.pinned)
            .map(|entry| entry.id.clone())
            .collect();
        ids.iter().filter_map(|id| self.take(id)).collect()
    }

    /// `entry`, a new copy not in the history, as if taken from the top: [`History::put_back`]
    /// adds it below every copy made after it and above every older one.
    ///
    /// Decision record: `docs/adr/0121-clipboard-entry-put-back.md`.
    pub fn taken_new(&mut self, entry: Entry) -> Taken {
        let serial = self.next_serial();
        Taken { entry, serial }
    }

    /// Removes the unpinned, unmarked entry with the same content as `kind` (an earlier copy
    /// of a password now held back) and returns it; a pinned or marked one stays.
    pub fn remove_unmarked_same(&mut self, kind: &EntryKind) -> Option<Entry> {
        let index = self
            .entries
            .iter()
            .position(|old| old.kind.same_content(kind) && old.secret.is_none() && !old.pinned)?;
        Some(self.remove_at(index).entry)
    }

    /// True when entry `id` is in the history.
    pub fn has_id(&self, id: &str) -> bool {
        self.entries.iter().any(|entry| entry.id == id)
    }

    /// True when an entry has the same content.
    pub fn has(&self, kind: &EntryKind) -> bool {
        self.entries.iter().any(|old| old.kind.same_content(kind))
    }

    /// True when an entry with the same content is marked [`SecretMark::Kept`].
    pub fn is_kept(&self, kind: &EntryKind) -> bool {
        self.mark_of(kind) == Some(SecretMark::Kept)
    }

    /// The mark of the entry with the same content; `None` also when there is no such entry.
    pub fn mark_of(&self, kind: &EntryKind) -> Option<SecretMark> {
        self.entries
            .iter()
            .find(|old| old.kind.same_content(kind))
            .and_then(|old| old.secret)
    }

    /// Marks entry `id` [`SecretMark::Kept`] when it is marked [`SecretMark::Likely`]; `None` when
    /// there is no such entry.
    pub fn keep_secret(&mut self, id: &str) -> Option<Vec<String>> {
        let entry = self.entries.iter_mut().find(|entry| entry.id == id)?;
        if entry.secret == Some(SecretMark::Likely) {
            entry.secret = Some(SecretMark::Kept);
        }
        Some(Vec::new())
    }

    /// Marks the entry with the same content as `kind` [`SecretMark::Kept`], whatever its mark was.
    pub fn keep_same(&mut self, kind: &EntryKind) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|old| old.kind.same_content(kind))
        {
            entry.secret = Some(SecretMark::Kept);
        }
    }

    /// True when any entry is marked [`SecretMark::Likely`].
    pub fn has_likely_secret(&self) -> bool {
        self.entries.iter().any(Entry::is_likely_secret)
    }

    /// Removes and returns the unpinned entries still marked [`SecretMark::Likely`] whose latest
    /// copy is at least [`LIKELY_SECRET_LIFETIME_SECS`] before `now` (Unix seconds).
    pub fn remove_expired_secrets(&mut self, now: u64) -> Vec<Entry> {
        let mut gone = Vec::new();
        self.retain(|entry| {
            let expired = entry.is_expired_secret(now);
            if expired {
                gone.push(entry.clone());
            }
            !expired
        });
        gone
    }

    /// Puts a taken entry back in its place in copy order: below every entry copied after it and
    /// above every entry copied before it, whatever their [`Entry::created_at`] says.
    /// Returns the files the limit dropped, or the entry itself when the same content was copied
    /// again meanwhile.
    ///
    /// Decision record: `docs/adr/0121-clipboard-entry-put-back.md`.
    pub fn put_back(&mut self, taken: Taken) -> Result<Vec<String>, Box<Entry>> {
        self.insert_back(taken)?;
        Ok(self.trim())
    }

    /// Puts back entries taken in this order, last first as [`History::put_back`] does, then
    /// applies the limit once. Returns the files of the entries refused or dropped by the limit.
    pub fn put_back_all(&mut self, taken: Vec<Taken>) -> Vec<String> {
        let mut orphans: Vec<String> = taken
            .into_iter()
            .rev()
            .filter_map(|taken| self.insert_back(taken).err())
            .flat_map(|entry| entry.owned_files())
            .collect();
        orphans.extend(self.trim());
        orphans
    }

    fn insert_back(&mut self, taken: Taken) -> Result<(), Box<Entry>> {
        let Taken { entry, serial } = taken;
        if self
            .entries
            .iter()
            .any(|old| old.kind.same_content(&entry.kind))
        {
            return Err(Box::new(entry));
        }
        let place = self.serials.partition_point(|&newer| newer > serial);
        self.entries.insert(place, entry);
        self.serials.insert(place, serial);
        Ok(())
    }

    /// Drops unpinned entries beyond the limit (oldest first) and returns their files.
    fn trim(&mut self) -> Vec<String> {
        let mut orphans = Vec::new();
        let mut unpinned = 0;
        self.retain(|entry| {
            if entry.pinned {
                return true;
            }
            unpinned += 1;
            if unpinned <= MAX_UNPINNED {
                return true;
            }
            orphans.extend(entry.owned_files());
            false
        });
        orphans
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn text(id: &str, text: &str) -> Entry {
        Entry {
            id: id.to_string(),
            kind: EntryKind::Text {
                text: text.to_string(),
            },
            created_at: 100,
            pinned: false,
            source_app: None,
            rich: None,
            secret: None,
            origin: None,
        }
    }

    /// Takes entry `id` out for good; the files it owned.
    pub(crate) fn delete(history: &mut History, id: &str) -> Option<Vec<String>> {
        history.take(id).map(|taken| taken.entry.owned_files())
    }

    /// [`History::take_cleared`] for good: how many went and the files they owned.
    fn clear(history: &mut History, all: bool) -> (usize, Vec<String>) {
        let taken = history.take_cleared(all);
        let files = taken.iter().flat_map(|taken| taken.entry.owned_files());
        (taken.len(), files.collect())
    }

    fn pinned(mut entry: Entry) -> Entry {
        entry.pinned = true;
        entry
    }

    pub(crate) fn image(id: &str, sha256: &str) -> Entry {
        Entry {
            id: id.to_string(),
            kind: EntryKind::Image {
                file: format!("{id}.png"),
                sha256: sha256.to_string(),
                width: Some(1),
                height: Some(1),
            },
            created_at: 100,
            pinned: false,
            source_app: None,
            rich: None,
            secret: None,
            origin: None,
        }
    }

    fn files(id: &str, paths: &[&str]) -> Entry {
        Entry {
            id: id.to_string(),
            kind: EntryKind::Files {
                paths: paths.iter().map(PathBuf::from).collect(),
            },
            created_at: 100,
            pinned: false,
            source_app: None,
            rich: None,
            secret: None,
            origin: None,
        }
    }

    fn formatted(id: &str, body: &str, stem: &str, rtf: bool, html: bool) -> Entry {
        Entry {
            rich: Some(RichFiles {
                rtf: rtf.then(|| format!("{stem}.rtf")),
                html: html.then(|| format!("{stem}.html")),
            }),
            ..text(id, body)
        }
    }

    #[test]
    fn owned_files_list_the_image_and_the_formatting() {
        assert_eq!(text("a", "x").owned_files(), Vec::<String>::new());
        assert_eq!(image("i", "h").owned_files(), ["i.png"]);
        assert_eq!(
            formatted("a", "x", "s", true, true).owned_files(),
            ["s.rtf", "s.html"]
        );
        assert!(formatted("a", "x", "s", false, true).has_rich());
        assert!(
            !formatted("a", "x", "s", false, false).has_rich(),
            "an empty set"
        );
        assert!(!text("a", "x").has_rich());
    }

    #[test]
    fn only_text_and_links_name_the_app_they_came_from() {
        let link = Entry {
            kind: EntryKind::Link {
                url: "https://example.com".into(),
            },
            ..text("l", "")
        };
        for (entry, named) in [
            (text("t", "x"), true),
            (link, true),
            (image("i", "h"), false),
            (files("f", &["/a"]), false),
        ] {
            assert_eq!(entry.kind.is_text(), named, "{}", entry.id);
            assert_eq!(entry.app(), None, "{}: no app known", entry.id);
            let slack = AppId::from("com.tinyspeck.slackmacgap");
            let entry = Entry {
                source_app: Some(slack.clone()),
                ..entry
            };
            assert_eq!(entry.app(), named.then_some(&slack), "{}", entry.id);
        }
    }

    #[test]
    fn the_words_of_command_output_are_the_ones_in_the_file() {
        for (mark, word) in [(SecretMark::Likely, "likely"), (SecretMark::Kept, "kept")] {
            assert_eq!(mark.as_str(), word);
            assert_eq!(serde_json::to_value(mark).unwrap(), word);
        }
        assert_eq!(Origin::Selection.as_str(), "selection");
        assert_eq!(
            serde_json::to_value(Origin::Selection).unwrap(),
            "selection"
        );
    }

    #[test]
    fn the_same_text_again_takes_the_newest_formatting_and_orphans_the_old() {
        let mut history = History::default();
        history.add(formatted("a", "same", "one", true, true));
        history.add(text("b", "other"));
        let orphans = history.add(formatted("c", "  same ", "two", false, true));
        assert_eq!(orphans, ["one.rtf", "one.html"]);
        let top = &history.entries()[0];
        assert_eq!(top.id, "a", "one entry, moved to the top");
        assert_eq!(top.owned_files(), ["two.html"]);
        let orphans = history.add(text("d", "same"));
        assert_eq!(orphans, ["two.html"], "a plain copy makes it plain");
        assert_eq!(history.entries()[0].rich, None);
        assert_eq!(history.entries().len(), 2);
    }

    #[test]
    fn our_own_copy_keeps_the_formatting() {
        let mut history = History::default();
        history.add(formatted("a", "same", "one", true, true));
        history.add(text("b", "other"));
        assert_eq!(history.add_own(text("c", "same")), Vec::<String>::new());
        let top = &history.entries()[0];
        assert_eq!(
            (top.id.as_str(), top.owned_files()),
            ("a", vec!["one.rtf".to_string(), "one.html".to_string()])
        );
        let orphans = history.add_own(formatted("d", "same", "stray", true, false));
        assert_eq!(
            orphans,
            ["stray.rtf"],
            "formatting that came with it is not kept"
        );
        let orphans = history.add_own(text("e", "new text"));
        assert!(orphans.is_empty());
        assert_eq!(history.entries()[0].id, "e", "a new text is added as usual");
    }

    #[test]
    fn delete_clear_and_the_limit_hand_back_the_formatting_files() {
        let mut history = History::default();
        history.add(formatted("a", "x", "a", true, true));
        assert_eq!(delete(&mut history, "a").unwrap(), ["a.rtf", "a.html"]);
        history.add(formatted("p", "pinned", "p", true, false));
        history.set_pinned("p", true);
        history.add(formatted("u", "unpinned", "u", false, true));
        assert_eq!(clear(&mut history, false), (1, vec!["u.html".to_string()]));
        assert_eq!(clear(&mut history, true), (1, vec!["p.rtf".to_string()]));
        history.add(formatted("old", "oldest", "old", true, false));
        let mut orphans = Vec::new();
        for i in 0..MAX_UNPINNED {
            orphans.extend(history.add(text(&format!("n{i}"), &format!("new {i}"))));
        }
        assert_eq!(
            orphans,
            ["old.rtf"],
            "at the limit + 1 the oldest goes with its files"
        );
    }

    fn ids(history: &History) -> Vec<String> {
        history.entries().into_iter().map(|e| e.id).collect()
    }

    fn has(ids: &[String], id: &str) -> bool {
        ids.iter().any(|candidate| candidate == id)
    }

    /// History holding unpinned text entries `e0` (newest) .. `e{n-1}` (oldest).
    fn at(created_at: u64, entry: Entry) -> Entry {
        Entry {
            created_at,
            ..entry
        }
    }

    /// `e0` (copied at 100) to `e<n - 1>`, each copied one second before the one above it.
    fn history_of(n: usize) -> History {
        History::from_entries(
            (0..n)
                .map(|i| at(100 - i as u64, text(&format!("e{i}"), &format!("t{i}"))))
                .collect(),
        )
    }

    #[test]
    fn add_to_empty_history() {
        let mut history = History::default();
        assert!(history.add(text("a", "hello")).is_empty());
        assert_eq!(history.entries(), [text("a", "hello")]);
    }

    #[test]
    fn new_entries_go_on_top() {
        let mut history = History::default();
        history.add(text("a", "1"));
        history.add(text("b", "2"));
        history.add(text("c", "3"));
        assert_eq!(ids(&history), ["c", "b", "a"]);
    }

    #[test]
    fn duplicate_from_the_middle_moves_to_top_keeping_id_and_original_text() {
        let mut history = history_of(5);
        let mut again = text("new-id", "  t2\n");
        again.created_at = 999;
        again.source_app = Some("com.apple.TextEdit".into());
        history.add(again);
        assert_eq!(ids(&history), ["e2", "e0", "e1", "e3", "e4"]);
        let top = &history.entries()[0];
        assert_eq!(top.kind, EntryKind::Text { text: "t2".into() });
        assert_eq!(top.created_at, 999);
        assert_eq!(
            top.source_app.as_ref().and_then(AppId::as_bundle),
            Some("com.apple.TextEdit")
        );
    }

    #[test]
    fn duplicate_of_top_entry_keeps_order() {
        let mut history = history_of(3);
        history.add(text("x", "t0"));
        assert_eq!(ids(&history), ["e0", "e1", "e2"]);
    }

    #[test]
    fn duplicate_of_last_entry_moves_to_top() {
        let mut history = history_of(3);
        history.add(text("x", "t2"));
        assert_eq!(ids(&history), ["e2", "e0", "e1"]);
    }

    #[test]
    fn texts_differing_inside_are_not_duplicates() {
        let mut history = History::default();
        history.add(text("a", "hello world"));
        history.add(text("b", "hello  world"));
        history.add(text("c", "Hello world"));
        assert_eq!(ids(&history), ["c", "b", "a"]);
    }

    #[test]
    fn text_and_link_with_same_content_are_duplicates() {
        let mut history = History::default();
        history.add(Entry {
            kind: EntryKind::Link {
                url: "https://a.b".into(),
            },
            ..text("link", "")
        });
        history.add(text("t", " https://a.b "));
        assert_eq!(ids(&history), ["link"]);
    }

    #[test]
    fn duplicate_of_pinned_entry_stays_pinned() {
        let mut history = History::from_entries(vec![text("a", "1"), pinned(text("p", "2"))]);
        history.add(text("x", "2"));
        assert_eq!(ids(&history), ["p", "a"]);
        assert!(history.entries()[0].pinned);
        assert!(!history.entries()[1].pinned);
    }

    #[test]
    fn duplicate_image_moves_to_top_and_new_file_is_orphan() {
        let mut history = History::from_entries(vec![image("a", "h1"), image("b", "h2")]);
        let orphans = history.add(image("c", "h2"));
        assert_eq!(ids(&history), ["b", "a"]);
        assert_eq!(history.entries()[0].kind.image_file(), Some("b.png"));
        assert_eq!(orphans, ["c.png"]);
    }

    #[test]
    fn images_with_different_hash_are_kept_apart() {
        let mut history = History::from_entries(vec![image("a", "h1")]);
        assert!(history.add(image("b", "h2")).is_empty());
        assert_eq!(ids(&history), ["b", "a"]);
    }

    #[test]
    fn same_files_are_duplicates_but_other_order_or_subset_is_not() {
        let mut history = History::from_entries(vec![files("ab", &["/a", "/b"])]);
        history.add(files("ba", &["/b", "/a"]));
        history.add(files("a", &["/a"]));
        history.add(files("ab2", &["/a", "/b"]));
        assert_eq!(ids(&history), ["ab", "a", "ba"]);
    }

    #[test]
    fn only_the_newest_copys_content_is_the_latest() {
        assert!(!History::default().is_latest(&text("x", "a").kind), "empty");
        let mut history = History::default();
        history.add(text("old", "b"));
        history.add(text("new", "a"));
        assert!(history.is_latest(&text("x", "a").kind));
        assert!(
            history.is_latest(&text("x", "  a\n").kind),
            "by the merge rule"
        );
        let link = EntryKind::Link { url: "a".into() };
        assert!(history.is_latest(&link), "text and link compare alike");
        assert!(!history.is_latest(&text("x", "b").kind), "the second entry");
        assert!(!history.is_latest(&text("x", "c").kind));
        assert!(!history.is_latest(&files("f", &["a"]).kind), "another kind");
        history.add(text("again", "b"));
        assert!(history.is_latest(&text("x", "b").kind), "moved up");
        assert!(!history.is_latest(&text("x", "a").kind));
        let mut pins = History::from_entries(vec![text("n", "n"), pinned(text("p", "p"))]);
        assert!(pins.is_latest(&text("x", "n").kind));
        assert!(!pins.is_latest(&text("x", "p").kind));
        pins.add(text("p2", "p"));
        assert!(pins.is_latest(&text("x", "p").kind));
    }

    #[test]
    fn different_kinds_are_never_duplicates() {
        let mut history = History::default();
        history.add(text("t", "/a"));
        history.add(files("f", &["/a"]));
        assert_eq!(ids(&history), ["f", "t"]);
    }

    #[test]
    fn limit_keeps_exactly_max_unpinned() {
        let mut history = history_of(MAX_UNPINNED - 1);
        assert!(history.add(text("new", "new")).is_empty());
        assert_eq!(history.entries().len(), MAX_UNPINNED);
        assert_eq!(
            history.entries().last().unwrap().id,
            format!("e{}", MAX_UNPINNED - 2)
        );
    }

    #[test]
    fn one_over_the_limit_drops_the_oldest_unpinned() {
        let mut history = history_of(MAX_UNPINNED);
        history.add(text("new", "new"));
        assert_eq!(history.entries().len(), MAX_UNPINNED);
        assert_eq!(history.entries()[0].id, "new");
        assert_eq!(
            history.entries().last().unwrap().id,
            format!("e{}", MAX_UNPINNED - 2)
        );
        assert!(!has(&ids(&history), &format!("e{}", MAX_UNPINNED - 1)));
    }

    #[test]
    fn duplicate_at_the_limit_drops_nothing() {
        let mut history = history_of(MAX_UNPINNED);
        history.add(text("x", &format!("t{}", MAX_UNPINNED - 1)));
        assert_eq!(history.entries().len(), MAX_UNPINNED);
        assert_eq!(history.entries()[0].id, format!("e{}", MAX_UNPINNED - 1));
    }

    #[test]
    fn pinned_entries_do_not_count_are_never_dropped_and_come_first() {
        let mut entries: Vec<Entry> = (0..MAX_UNPINNED)
            .map(|i| text(&format!("e{i}"), &format!("t{i}")))
            .collect();
        entries.insert(0, pinned(text("p-top", "pt")));
        entries.insert(25, pinned(text("p-mid", "pm")));
        entries.push(pinned(text("p-end", "pe")));
        let mut history = History::from_entries(entries);
        assert_eq!(&ids(&history)[..4], ["p-top", "p-mid", "p-end", "e0"]);

        history.add(text("new1", "n1"));
        history.add(text("new2", "n2"));

        let ids = ids(&history);
        assert_eq!(ids.len(), MAX_UNPINNED + 3);
        assert_eq!(&ids[..5], ["p-top", "p-mid", "p-end", "new2", "new1"]);
        assert_eq!(ids.last().map(String::as_str), Some("e47"));
        assert!(!has(&ids, "e49") && !has(&ids, "e48"));
    }

    #[test]
    fn interleaved_pin_add_unpin_keeps_pinned_first_newest_first() {
        let mut history = History::default();
        for (id, text_) in [("a", "1"), ("b", "2"), ("c", "3"), ("d", "4")] {
            history.add(text(id, text_));
        }
        assert_eq!(ids(&history), ["d", "c", "b", "a"]);
        history.set_pinned("b", true);
        assert_eq!(ids(&history), ["b", "d", "c", "a"]);
        history.set_pinned("a", true);
        assert_eq!(ids(&history), ["b", "a", "d", "c"]);
        history.add(text("e", "5"));
        assert_eq!(ids(&history), ["b", "a", "e", "d", "c"]);
        history.add(text("x", "1"));
        assert_eq!(ids(&history), ["a", "b", "e", "d", "c"]);
        history.set_pinned("a", false);
        assert_eq!(ids(&history), ["b", "a", "e", "d", "c"]);
        history.set_pinned("b", false);
        assert_eq!(ids(&history), ["a", "e", "d", "c", "b"]);
    }

    #[test]
    fn unpinned_entry_returns_to_its_place_in_copy_order() {
        let mut history = History::from_entries(vec![
            text("n1", "newest"),
            pinned(text("p", "middle")),
            text("n2", "oldest"),
        ]);
        assert_eq!(ids(&history), ["p", "n1", "n2"]);
        history.set_pinned("p", false);
        assert_eq!(ids(&history), ["n1", "p", "n2"]);
        assert_eq!(
            history
                .in_copy_order()
                .iter()
                .map(|e| e.id.as_str())
                .collect::<Vec<_>>(),
            ["n1", "p", "n2"]
        );
    }

    #[test]
    fn set_pinned_unknown_id_is_none_and_changes_nothing() {
        let mut history = history_of(3);
        assert_eq!(history.set_pinned("nope", true), None);
        assert_eq!(ids(&history), ["e0", "e1", "e2"]);
    }

    #[test]
    fn pinning_at_the_limit_frees_a_slot_unpinning_drops_the_oldest() {
        let mut history = history_of(MAX_UNPINNED);
        assert_eq!(history.set_pinned("e10", true), Some(vec![]));
        history.add(text("new", "new"));
        assert_eq!(
            history.entries().len(),
            MAX_UNPINNED + 1,
            "e10 no longer counts"
        );
        assert!(has(&ids(&history), "e49"));
        assert_eq!(history.set_pinned("e10", false), Some(vec![]));
        assert_eq!(history.entries().len(), MAX_UNPINNED);
        assert!(!has(&ids(&history), "e49"));
    }

    #[test]
    fn unpinning_over_the_limit_returns_the_dropped_image() {
        let mut entries: Vec<Entry> = vec![pinned(text("p", "pinned"))];
        entries.extend((0..MAX_UNPINNED - 1).map(|i| text(&format!("e{i}"), &format!("t{i}"))));
        entries.push(image("old-img", "h"));
        let mut history = History::from_entries(entries);
        assert_eq!(
            history.set_pinned("p", false),
            Some(vec!["old-img.png".to_string()])
        );
    }

    #[test]
    fn delete_from_the_middle_keeps_the_rest_in_order() {
        let mut history = history_of(5);
        assert_eq!(delete(&mut history, "e2"), Some(vec![]));
        assert_eq!(ids(&history), ["e0", "e1", "e3", "e4"]);
    }

    #[test]
    fn delete_the_last_remaining_entry() {
        let mut history = history_of(1);
        assert_eq!(delete(&mut history, "e0"), Some(vec![]));
        assert!(history.entries().is_empty());
        assert_eq!(delete(&mut history, "e0"), None);
    }

    #[test]
    fn delete_pinned_and_image_entries() {
        let mut history = History::from_entries(vec![pinned(image("img", "h")), text("t", "x")]);
        assert_eq!(
            delete(&mut history, "img"),
            Some(vec!["img.png".to_string()])
        );
        assert_eq!(ids(&history), ["t"]);
    }

    #[test]
    fn delete_unknown_id_is_none() {
        let mut history = history_of(2);
        assert_eq!(delete(&mut history, "nope"), None);
        assert_eq!(delete(&mut history, ""), None);
        assert_eq!(ids(&history), ["e0", "e1"]);
    }

    #[test]
    fn clear_removes_unpinned_only_and_reports_their_images() {
        let mut history = History::from_entries(vec![
            pinned(text("p", "keep")),
            pinned(image("pi", "h1")),
            image("i", "h2"),
            text("t", "x"),
        ]);
        assert_eq!(clear(&mut history, false), (2, vec!["i.png".to_string()]));
        assert_eq!(ids(&history), ["p", "pi"]);
    }

    #[test]
    fn clear_all_removes_pinned_too() {
        let mut history = History::from_entries(vec![
            pinned(image("pi", "h1")),
            image("i", "h2"),
            text("t", "x"),
        ]);
        assert_eq!(
            clear(&mut history, true),
            (3, vec!["pi.png".to_string(), "i.png".to_string()])
        );
        assert!(history.entries().is_empty());
    }

    #[test]
    fn clear_on_empty_or_all_pinned_history_removes_nothing() {
        assert_eq!(clear(&mut History::default(), false), (0, vec![]));
        assert_eq!(clear(&mut History::default(), true), (0, vec![]));
        let mut history = History::from_entries(vec![pinned(text("p", "x"))]);
        assert_eq!(clear(&mut history, false), (0, vec![]));
        assert_eq!(ids(&history), ["p"]);
    }

    #[test]
    fn duplicate_without_source_app_keeps_the_old_one() {
        let mut first = text("a", "same");
        first.source_app = Some("com.apple.Notes".into());
        let mut history = History::from_entries(vec![first]);
        history.add(text("b", "same"));
        assert_eq!(
            history.entries()[0]
                .source_app
                .as_ref()
                .and_then(AppId::as_bundle),
            Some("com.apple.Notes")
        );
        let mut again = text("c", "same");
        again.source_app = Some("com.apple.Safari".into());
        history.add(again);
        assert_eq!(
            history.entries()[0]
                .source_app
                .as_ref()
                .and_then(AppId::as_bundle),
            Some("com.apple.Safari")
        );
    }

    fn copy_order(history: &History) -> Vec<&str> {
        history
            .in_copy_order()
            .iter()
            .map(|e| e.id.as_str())
            .collect()
    }

    #[test]
    fn take_and_put_back_restores_the_exact_entry_in_its_place() {
        for id in ["e0", "e2", "e4"] {
            let mut history = history_of(5);
            let before = history.in_copy_order().to_vec();
            let taken = history.take(id).unwrap();
            assert_eq!(history.in_copy_order().len(), 4);
            assert_eq!(history.put_back(taken), Ok(vec![]));
            assert_eq!(
                history.in_copy_order(),
                before,
                "{id}: same place, same entry"
            );
        }
        assert_eq!(History::default().take("nope"), None);
    }

    #[test]
    fn put_back_keeps_pin_time_and_files_and_goes_between_newer_and_older() {
        let mut entry = formatted("f", "styled", "s", true, true);
        entry.pinned = true;
        entry.created_at = 4242;
        entry.source_app = Some("com.x".into());
        let mut history =
            History::from_entries(vec![text("a", "1"), entry.clone(), text("b", "2")]);
        let taken = history.take("f").unwrap();
        history.add(text("new", "newer copy"));
        delete(&mut history, "a");
        assert_eq!(history.put_back(taken), Ok(vec![]));
        assert_eq!(
            copy_order(&history),
            ["new", "f", "b"],
            "below the newer copy, above the older one"
        );
        assert_eq!(history.entries()[0], entry, "pinned first, unchanged");
    }

    #[test]
    fn put_back_without_its_neighbour_keeps_the_copy_order_and_the_oldest_goes_last() {
        let mut history = history_of(4);
        let taken = history.take("e1").unwrap();
        delete(&mut history, "e2");
        history.put_back(taken).unwrap();
        assert_eq!(copy_order(&history), ["e0", "e1", "e3"]);

        let mut history = history_of(3);
        let taken = history.take("e2").unwrap();
        history.add(text("n", "new"));
        history.put_back(taken).unwrap();
        assert_eq!(copy_order(&history), ["n", "e0", "e1", "e2"]);

        let mut history = history_of(3);
        let taken = history.take("e1").unwrap();
        clear(&mut history, true);
        history.put_back(taken).unwrap();
        assert_eq!(copy_order(&history), ["e1"], "an emptied history");
    }

    #[test]
    fn put_back_of_content_copied_again_meanwhile_hands_the_entry_back() {
        let mut history = history_of(3);
        let taken = history.take("e1").unwrap();
        history.add(text("again", " t1 "));
        let refused = history.put_back(taken).unwrap_err();
        assert_eq!(refused.id, "e1");
        assert_eq!(copy_order(&history), ["again", "e0", "e2"]);
    }

    #[test]
    fn put_back_at_the_limit_drops_the_oldest_unpinned() {
        let mut history = history_of(MAX_UNPINNED);
        let taken = history.take("e0").unwrap();
        history.add(text("new", "new"));
        let mut entries = history.in_copy_order().to_vec();
        entries.last_mut().unwrap().kind = EntryKind::Image {
            file: "last.png".into(),
            sha256: "h".into(),
            width: None,
            height: None,
        };
        let mut history = History::from_entries(entries);
        assert_eq!(history.put_back(taken), Ok(vec!["last.png".to_string()]));
        assert_eq!(history.entries().len(), MAX_UNPINNED);
    }

    #[test]
    fn many_pinned_entries_beyond_the_limit_are_all_kept() {
        let mut history = History::from_entries(
            (0..MAX_UNPINNED + 5)
                .map(|i| pinned(text(&format!("p{i}"), &format!("t{i}"))))
                .collect(),
        );
        history.add(text("new", "new"));
        assert_eq!(history.entries().len(), MAX_UNPINNED + 6);
    }

    #[test]
    fn dropped_image_entry_is_reported_as_orphan() {
        let mut entries = vec![image("img-new", "h-new")];
        entries.extend((1..MAX_UNPINNED - 1).map(|i| text(&format!("e{i}"), &format!("t{i}"))));
        entries.push(image("img-old", "h-old"));
        let mut history = History::from_entries(entries);
        assert_eq!(history.entries().len(), MAX_UNPINNED);

        let orphans = history.add(text("new", "new"));
        assert_eq!(orphans, ["img-old.png"]);
        assert_eq!(history.entries()[1].id, "img-new");
    }

    #[test]
    fn clearing_and_putting_all_back_restores_the_copy_order() {
        let entries = vec![
            text("a", "1"),
            pinned(image("p", "h")),
            formatted("b", "2", "b", true, true),
            pinned(text("q", "3")),
            text("c", "4"),
        ];
        for (all, taken_ids, left) in [
            (false, vec!["a", "b", "c"], vec!["p", "q"]),
            (true, vec!["a", "p", "b", "q", "c"], vec![]),
        ] {
            let mut history = History::from_entries(entries.clone());
            let taken = history.take_cleared(all);
            let got: Vec<&str> = taken.iter().map(|taken| taken.entry.id.as_str()).collect();
            assert_eq!(got, taken_ids, "all: {all}");
            assert_eq!(copy_order(&history), left, "all: {all}");
            assert_eq!(history.put_back_all(taken), Vec::<String>::new());
            assert_eq!(history.in_copy_order(), entries, "all: {all}");
        }
        assert_eq!(History::default().take_cleared(true), []);
        let mut only_pinned = History::from_entries(vec![pinned(text("p", "x"))]);
        assert_eq!(only_pinned.take_cleared(false), []);
        assert_eq!(copy_order(&only_pinned), ["p"]);
    }

    #[test]
    fn putting_all_back_reports_the_files_refused_and_those_over_the_limit() {
        let mut entries = vec![formatted("again", "same", "old", true, false)];
        entries.extend((2..MAX_UNPINNED).map(|i| text(&format!("e{i}"), &format!("t{i}"))));
        entries.push(image("last", "h"));
        let mut history = History::from_entries(entries);
        let taken = history.take_cleared(false);
        assert_eq!(taken.len(), MAX_UNPINNED);
        history.add(text("new", "same"));
        assert_eq!(
            history.put_back_all(taken),
            ["old.rtf"],
            "copied again meanwhile; exactly at the limit nothing else goes"
        );
        assert_eq!(history.entries().len(), MAX_UNPINNED);

        let taken = history.take_cleared(false);
        history.add(text("newer", "one more"));
        assert_eq!(
            history.put_back_all(taken),
            ["last.png"],
            "one over the limit: the oldest goes"
        );
        assert_eq!(history.entries().len(), MAX_UNPINNED);
        assert_eq!(copy_order(&history)[..3], ["newer", "new", "e2"]);
    }

    fn marked(id: &str, body: &str, mark: Option<SecretMark>, created_at: u64) -> Entry {
        Entry {
            secret: mark,
            created_at,
            ..text(id, body)
        }
    }

    #[test]
    fn a_copy_again_keeps_the_mark_and_takes_one_only_when_it_had_none() {
        use SecretMark::{Kept, Likely};
        for (old, new, expected) in [
            (Some(Likely), None, Some(Likely)),
            (Some(Kept), Some(Likely), Some(Kept)),
            (Some(Kept), None, Some(Kept)),
            (None, Some(Likely), Some(Likely)),
            (None, None, None),
        ] {
            let mut history = History::from_entries(vec![marked("a", "pw", old, 1)]);
            history.add(marked("b", " pw ", new, 2));
            history.add_own(marked("c", "pw", None, 3));
            let entries = history.entries();
            assert_eq!(entries.len(), 1);
            assert_eq!(
                (entries[0].id.as_str(), entries[0].secret),
                ("a", expected),
                "{old:?} + {new:?}"
            );
        }
    }

    #[test]
    fn expired_likely_entries_go_at_exactly_the_lifetime() {
        let created = 1_000;
        let lifetime = LIKELY_SECRET_LIFETIME_SECS;
        assert_eq!(lifetime, 300, "five minutes");
        let history = || {
            let mut likely = marked("likely", "a", Some(SecretMark::Likely), created);
            likely.rich = Some(RichFiles {
                rtf: Some("l.rtf".into()),
                html: None,
            });
            let mut pinned = marked("pinned", "b", Some(SecretMark::Likely), created);
            pinned.pinned = true;
            History::from_entries(vec![
                likely,
                pinned,
                marked("kept", "c", Some(SecretMark::Kept), created),
                marked("plain", "d", None, created),
            ])
        };
        let mut early = history();
        assert_eq!(
            early.remove_expired_secrets(created + lifetime - 1),
            [],
            "5 min - 1 s"
        );
        assert_eq!(early.entries().len(), 4);
        assert_eq!(history().remove_expired_secrets(created), []);
        assert_eq!(
            history().remove_expired_secrets(0),
            [],
            "a clock before the copy"
        );
        let mut due = history();
        assert!(due.has_likely_secret());
        let gone = due.remove_expired_secrets(created + lifetime);
        assert_eq!(gone.len(), 1);
        assert_eq!(gone[0].owned_files(), ["l.rtf"]);
        assert_eq!(
            ids(&due),
            ["pinned", "kept", "plain"],
            "pinned, kept and plain stay"
        );
        assert!(due.has_likely_secret(), "the pinned one");
        assert_eq!(due.remove_expired_secrets(created + 10 * lifetime), []);
        assert!(
            !History::from_entries(vec![marked("k", "x", Some(SecretMark::Kept), 1)])
                .has_likely_secret()
        );
    }

    #[test]
    fn keep_marks_only_a_likely_entry_kept() {
        let mut history = History::from_entries(vec![
            marked("l", "a", Some(SecretMark::Likely), 1),
            marked("p", "b", None, 1),
        ]);
        assert_eq!(history.keep_secret("l"), Some(vec![]));
        assert_eq!(history.keep_secret("p"), Some(vec![]));
        assert_eq!(history.keep_secret("nope"), None);
        let marks: Vec<_> = history.entries().into_iter().map(|e| e.secret).collect();
        assert_eq!(marks, [Some(SecretMark::Kept), None]);
        assert!(history.is_kept(&EntryKind::Text { text: " a ".into() }));
        assert!(!history.is_kept(&EntryKind::Text { text: "b".into() }));
    }

    #[test]
    fn keeping_the_same_content_marks_that_entry_whatever_its_mark() {
        let kind = |text: &str| EntryKind::Text { text: text.into() };
        for mark in [None, Some(SecretMark::Likely), Some(SecretMark::Kept)] {
            let mut history = History::from_entries(vec![
                marked("other", "other", Some(SecretMark::Likely), 1),
                marked("a", "pw", mark, 1),
            ]);
            let before = history.in_copy_order().to_vec();
            history.keep_same(&kind("unknown"));
            assert_eq!(history.in_copy_order(), before, "{mark:?}: no such content");
            history.keep_same(&kind(" pw\n"));
            assert_eq!(
                history.mark_of(&kind("pw")),
                Some(SecretMark::Kept),
                "{mark:?}"
            );
            assert_eq!(
                history.mark_of(&kind("other")),
                Some(SecretMark::Likely),
                "{mark:?}: the other entry stays marked"
            );
        }
    }

    #[test]
    fn the_history_has_a_content_at_any_place() {
        let kind = |text: &str| EntryKind::Text { text: text.into() };
        let history = history_of(3);
        for content in ["t0", " t1 ", "t2\n"] {
            assert!(history.has(&kind(content)), "{content:?}");
        }
        assert!(!history.has(&kind("t")));
        assert!(!history.has(&files("f", &["t0"]).kind), "another kind");
        assert!(!History::default().has(&kind("t0")));
    }

    #[test]
    fn only_an_unpinned_unmarked_entry_of_a_held_password_goes() {
        let kind = |text: &str| EntryKind::Text { text: text.into() };
        let mut history = History::from_entries(vec![
            text("other", "other"),
            formatted("plain", "Xk9mP2vL", "s", true, true),
            pinned(marked("pin", "Pinned9#", None, 1)),
            marked("likely", "Likely9#", Some(SecretMark::Likely), 1),
            marked("kept", "Kept9#xy", Some(SecretMark::Kept), 1),
        ]);
        assert_eq!(
            history
                .remove_unmarked_same(&kind("  Xk9mP2vL\n"))
                .map(|entry| entry.owned_files()),
            Some(vec!["s.rtf".to_string(), "s.html".to_string()]),
            "same content after trimming, its files go"
        );
        for (content, why) in [
            ("Xk9mP2vL", "already gone"),
            ("Pinned9#", "a pin stays"),
            ("Likely9#", "already marked"),
            ("Kept9#xy", "kept by the user"),
            ("Xk9mP2v", "only the same content"),
        ] {
            assert_eq!(history.remove_unmarked_same(&kind(content)), None, "{why}");
        }
        assert_eq!(ids(&history), ["pin", "other", "likely", "kept"]);
        assert_eq!(History::default().remove_unmarked_same(&kind("x")), None);
    }

    #[test]
    fn a_new_entry_taken_aside_goes_back_on_top() {
        let mut history = history_of(3);
        let taken = history.taken_new(text("new", "fresh"));
        history.add(text("later", "later"));
        assert_eq!(history.put_back(taken), Ok(vec![]));
        assert_eq!(ids(&history), ["later", "new", "e0", "e1", "e2"]);
        let mut empty = History::default();
        let taken = empty.taken_new(text("only", "x"));
        empty.put_back(taken).unwrap();
        assert_eq!(ids(&empty), ["only"]);
    }

    #[test]
    fn an_entry_put_back_goes_below_every_newer_copy_and_above_every_older_one() {
        type Meanwhile = fn(&mut History);
        let cases: [(&str, u64, Meanwhile, &[&str]); 9] = [
            ("nothing happened", 200, |_| {}, &["held", "e0", "e1", "e2"]),
            (
                "the newest was copied again",
                200,
                |history| {
                    history.add(at(300, text("again", "t0")));
                },
                &["e0", "held", "e1", "e2"],
            ),
            (
                "the newest was copied again in the second of the hold",
                200,
                |history| {
                    history.add(at(200, text("again", "t0")));
                },
                &["e0", "held", "e1", "e2"],
            ),
            (
                "the newest went, one newer copy came",
                200,
                |history| {
                    history.add(at(300, text("n", "new")));
                    delete(history, "e0");
                },
                &["n", "held", "e1", "e2"],
            ),
            (
                "newer copies came and an older entry was copied again",
                200,
                |history| {
                    history.add(at(300, text("n", "new")));
                    history.add(at(301, text("again", "t1")));
                    history.add(at(302, text("again", "t0")));
                },
                &["e0", "e1", "n", "held", "e2"],
            ),
            (
                "every older entry was copied again",
                200,
                |history| {
                    for (i, text_again) in ["t2", "t1", "t0"].into_iter().enumerate() {
                        history.add(at(300 + i as u64, text("again", text_again)));
                    }
                },
                &["e0", "e1", "e2", "held"],
            ),
            (
                "all went",
                200,
                |history| {
                    clear(history, true);
                },
                &["held"],
            ),
            (
                "all went, newer copies came",
                200,
                |history| {
                    clear(history, true);
                    history.add(at(200, text("n", "same second")));
                    history.add(at(300, text("m", "new")));
                },
                &["m", "n", "held"],
            ),
            (
                "the clock was set back before the hold",
                50,
                |history| {
                    history.add(at(51, text("n", "new")));
                },
                &["n", "held", "e0", "e1", "e2"],
            ),
        ];
        for (name, held_at, meanwhile, expected) in cases {
            let mut history = history_of(3);
            let taken = history.taken_new(at(held_at, text("held", "held")));
            meanwhile(&mut history);
            assert_eq!(history.put_back(taken), Ok(vec![]), "{name}");
            assert_eq!(copy_order(&history), expected, "{name}");
        }
    }

    #[test]
    fn a_taken_entry_returns_to_its_place_whatever_the_clock_said() {
        type Meanwhile = fn(&mut History);
        let clocks: [(&str, [u64; 4]); 5] = [
            ("falling", [400, 300, 200, 100]),
            ("ahead, then corrected", [50, 60, 200, 190]),
            ("rising", [100, 200, 300, 400]),
            ("one second", [100; 4]),
            ("mixed", [150, 400, 50, 300]),
        ];
        let cases: [(&str, &str, Meanwhile, &[&str]); 12] = [
            ("the newest", "a", |_| {}, &["a", "b", "c", "d"]),
            ("a middle one", "b", |_| {}, &["a", "b", "c", "d"]),
            ("the oldest", "d", |_| {}, &["a", "b", "c", "d"]),
            (
                "the oldest, a newer copy came",
                "d",
                |history| {
                    history.add(at(1, text("n", "new")));
                },
                &["n", "a", "b", "c", "d"],
            ),
            (
                "the older neighbour went",
                "b",
                |history| {
                    delete(history, "c");
                },
                &["a", "b", "d"],
            ),
            (
                "both neighbours went",
                "b",
                |history| {
                    delete(history, "a");
                    delete(history, "c");
                },
                &["b", "d"],
            ),
            (
                "the older neighbour was copied again, clock ahead",
                "b",
                |history| {
                    history.add(at(900, text("again", "tc")));
                },
                &["c", "a", "b", "d"],
            ),
            (
                "the older neighbour was copied again, clock behind",
                "b",
                |history| {
                    history.add(at(1, text("again", "tc")));
                },
                &["c", "a", "b", "d"],
            ),
            (
                "the older neighbour was copied again within its second",
                "b",
                |history| {
                    let time = history.in_copy_order()[1].created_at;
                    history.add(at(time, text("again", "tc")));
                },
                &["c", "a", "b", "d"],
            ),
            (
                "the newer neighbour was copied again and the older one went",
                "b",
                |history| {
                    history.add(at(1, text("again", "ta")));
                    delete(history, "c");
                },
                &["a", "b", "d"],
            ),
            (
                "all went",
                "c",
                |history| {
                    clear(history, true);
                },
                &["c"],
            ),
            (
                "all went, a copy came with the clock behind",
                "c",
                |history| {
                    clear(history, true);
                    history.add(at(1, text("n", "new")));
                },
                &["n", "c"],
            ),
        ];
        for (clock, times) in clocks {
            for (name, id, meanwhile, expected) in cases {
                let mut history = clocked(times);
                let taken = history.take(id).unwrap();
                meanwhile(&mut history);
                assert_eq!(history.put_back(taken), Ok(vec![]), "{clock}: {name}");
                assert_eq!(copy_order(&history), expected, "{clock}: {name}");
            }
        }
    }

    /// `a` (the newest) to `d` with the contents `ta` to `td`, copied at `times`.
    fn clocked(times: [u64; 4]) -> History {
        let entries = ["a", "b", "c", "d"]
            .into_iter()
            .zip(times)
            .map(|(id, time)| at(time, text(id, &format!("t{id}"))));
        History::from_entries(entries.collect())
    }

    #[test]
    fn two_taken_entries_put_back_in_either_order_restore_the_copy_order() {
        for times in [[400, 300, 200, 100], [50, 60, 200, 190], [100; 4]] {
            for first in ["a", "b", "c", "d"] {
                for second in ["a", "b", "c", "d"] {
                    if first == second {
                        continue;
                    }
                    for swapped in [false, true] {
                        let mut history = clocked(times);
                        let mut taken =
                            vec![history.take(first).unwrap(), history.take(second).unwrap()];
                        history.add(at(1, text("n", "new")));
                        if swapped {
                            taken.reverse();
                        }
                        for one in taken {
                            assert_eq!(history.put_back(one), Ok(vec![]));
                        }
                        assert_eq!(
                            copy_order(&history),
                            ["n", "a", "b", "c", "d"],
                            "{first} then {second} at {times:?}, swapped: {swapped}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_clear_undone_between_pins_restores_the_copy_order_whatever_the_clock_said() {
        for times in [[400, 300, 200, 100], [50, 60, 200, 190], [100; 4]] {
            for pins in [["a", "b"], ["b", "d"], ["c", "d"], ["a", "d"]] {
                let mut history = clocked(times);
                for pin in pins {
                    history.set_pinned(pin, true).unwrap();
                }
                let before = history.in_copy_order().to_vec();
                let taken = history.take_cleared(false);
                assert_eq!(copy_order(&history), pins);
                assert_eq!(history.put_back_all(taken), Vec::<String>::new());
                assert_eq!(history.in_copy_order(), before, "{pins:?} at {times:?}");
            }
        }
    }

    #[test]
    fn the_place_holds_after_expired_and_evicted_entries_went() {
        let mut history = History::from_entries(vec![
            text("a", "ta"),
            marked("s", "ts", Some(SecretMark::Likely), 1),
            text("b", "tb"),
            text("c", "tc"),
        ]);
        let taken = history.take("b").unwrap();
        assert!(!history.remove_expired_secrets(1000).is_empty());
        assert_eq!(history.put_back(taken), Ok(vec![]));
        assert_eq!(copy_order(&history), ["a", "b", "c"]);

        let mut history = history_of(MAX_UNPINNED);
        let taken = history.take("e1").unwrap();
        for i in 0..3 {
            history.add(text(&format!("n{i}"), &format!("new{i}")));
        }
        assert_eq!(history.put_back(taken), Ok(vec![]));
        assert_eq!(copy_order(&history)[..5], ["n2", "n1", "n0", "e0", "e1"]);
        assert_eq!(copy_order(&history).last(), Some(&"e46"));
    }

    #[test]
    fn an_entry_held_over_an_empty_history_goes_between_newer_copies_and_older_ones_put_back() {
        let mut history = history_of(2);
        let older = history.take_cleared(true);
        let held = history.taken_new(at(200, text("held", "held")));
        history.add(at(300, text("n", "new")));
        assert_eq!(history.put_back_all(older), Vec::<String>::new());
        assert_eq!(copy_order(&history), ["n", "e0", "e1"]);
        history.put_back(held).unwrap();
        assert_eq!(copy_order(&history), ["n", "held", "e0", "e1"]);
    }

    #[test]
    fn an_undone_delete_goes_below_its_neighbour_copied_again_meanwhile() {
        let mut history = history_of(4);
        let taken = history.take("e1").unwrap();
        history.add(at(300, text("again", "t2")));
        history.put_back(taken).unwrap();
        assert_eq!(copy_order(&history), ["e2", "e0", "e1", "e3"]);
    }

    #[test]
    fn the_mark_reads_known_words_and_tolerates_the_rest() {
        let entry = |secret: &str| -> Entry {
            serde_json::from_str(&format!(
                r#"{{"id":"a","kind":{{"type":"text","text":"x"}},"created_at":1,"pinned":false,"source_app":null{secret}}}"#
            ))
            .unwrap()
        };
        assert_eq!(entry("").secret, None, "an older file");
        assert_eq!(
            entry(r#","secret":"likely""#).secret,
            Some(SecretMark::Likely)
        );
        assert_eq!(entry(r#","secret":"kept""#).secret, Some(SecretMark::Kept));
        for unknown in [
            r#","secret":"later""#,
            r#","secret":"Likely""#,
            r#","secret":null"#,
            r#","secret":5"#,
            r#","secret":{}"#,
        ] {
            assert_eq!(entry(unknown).secret, None, "{unknown}");
        }
        let json = serde_json::to_string(&marked("a", "x", Some(SecretMark::Likely), 1)).unwrap();
        assert!(json.contains(r#""secret":"likely""#), "{json}");
        let json = serde_json::to_string(&text("a", "x")).unwrap();
        assert!(!json.contains("secret"), "{json}");
    }

    fn selected(id: &str, body: &str) -> Entry {
        Entry {
            origin: Some(Origin::Selection),
            ..text(id, body)
        }
    }

    fn origins(history: &History) -> Vec<(String, Option<Origin>)> {
        history
            .entries()
            .into_iter()
            .map(|entry| (entry.id, entry.origin))
            .collect()
    }

    #[test]
    fn the_origin_reads_known_words_tolerates_the_rest_and_is_written_only_when_set() {
        let entry = |origin: &str| -> Entry {
            serde_json::from_str(&format!(
                r#"{{"id":"a","kind":{{"type":"text","text":"x"}},"created_at":1,"pinned":false,"source_app":null{origin}}}"#
            ))
            .unwrap()
        };
        assert_eq!(entry("").origin, None, "an older file");
        assert_eq!(
            entry(r#","origin":"selection""#).origin,
            Some(Origin::Selection)
        );
        for unknown in [
            r#","origin":"drag""#,
            r#","origin":"Selection""#,
            r#","origin":"""#,
            r#","origin":null"#,
            r#","origin":1"#,
            r#","origin":["selection"]"#,
        ] {
            assert_eq!(entry(unknown).origin, None, "{unknown}");
        }
        let both = entry(r#","secret":"kept","origin":"selection""#);
        assert_eq!(
            (both.secret, both.origin),
            (Some(SecretMark::Kept), Some(Origin::Selection))
        );
        let json = serde_json::to_string(&selected("a", "x")).unwrap();
        assert!(json.contains(r#""origin":"selection""#), "{json}");
        assert_eq!(
            serde_json::from_str::<Entry>(&json).unwrap(),
            selected("a", "x")
        );
        let json = serde_json::to_string(&text("a", "x")).unwrap();
        assert!(!json.contains("origin"), "{json}");
    }

    #[test]
    fn a_selection_is_marked_and_the_newest_copys_origin_wins() {
        let mut history = History::default();
        history.add_selection(text("a", "picked"));
        assert_eq!(origins(&history), [("a".into(), Some(Origin::Selection))]);
        history.add(text("b", " picked "));
        assert_eq!(
            origins(&history),
            [("a".into(), None)],
            "a normal copy of it clears the mark"
        );
        history.add_selection(text("c", "picked"));
        assert_eq!(
            origins(&history),
            [("a".into(), Some(Origin::Selection))],
            "selected again: marked again, one entry"
        );
        history.add(text("d", "other"));
        history.add_selection(text("e", "second"));
        assert_eq!(
            origins(&history),
            [
                ("e".into(), Some(Origin::Selection)),
                ("d".into(), None),
                ("a".into(), Some(Origin::Selection)),
            ]
        );
    }

    #[test]
    fn our_own_copy_keeps_the_origin_either_way() {
        let mut history = History::default();
        history.add_selection(text("a", "picked"));
        history.add(text("b", "typed"));
        history.add_own(text("c", "picked"));
        history.add_own(text("d", "typed"));
        assert_eq!(
            origins(&history),
            [("b".into(), None), ("a".into(), Some(Origin::Selection))]
        );
        history.add_own(selected("e", "typed"));
        assert_eq!(
            history.entries()[0].origin,
            None,
            "the entry's origin stays"
        );
    }

    #[test]
    fn a_selection_keeps_the_formatting_pin_and_secret_mark_of_the_entry() {
        let mut history = History::default();
        history.add(formatted("a", "same", "one", true, true));
        history.set_pinned("a", true);
        history.add(marked("m", "kept text", Some(SecretMark::Kept), 1));
        history.add(text("b", "other"));
        let orphans = history.add_selection(formatted("c", "same", "stray", false, true));
        assert_eq!(
            orphans,
            ["stray.html"],
            "the selection brings no formatting"
        );
        let top = &history.entries()[0];
        assert_eq!(
            (top.id.as_str(), top.pinned, top.origin, top.owned_files()),
            (
                "a",
                true,
                Some(Origin::Selection),
                vec!["one.rtf".to_string(), "one.html".to_string()]
            )
        );
        history.add_selection(text("d", "kept text"));
        let kept = history.entries().into_iter().find(|e| e.id == "m").unwrap();
        assert_eq!(
            (kept.secret, kept.origin),
            (Some(SecretMark::Kept), Some(Origin::Selection))
        );
        history.add(text("e", "same"));
        let top = &history.entries()[0];
        assert_eq!((top.id.as_str(), top.pinned, top.origin), ("a", true, None));
    }
}
