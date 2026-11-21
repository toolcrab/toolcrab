//! The portable rules of the Linux clipboard (the X11 CLIPBOARD selection): which targets are
//! read and how their bytes become the values the macOS pasteboard gives, how the owner changes
//! of one copy fold into one, and how an incremental (INCR) transfer is put together. Pure, so it
//! builds and is tested on every OS; `clipboard.rs` does the X11 calls.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::pasteboard_kind::{Kinds, MAX_RICH_BYTES, marker};
use crate::{PasteboardContent, PasteboardRead};

pub const TARGETS: &str = "TARGETS";
pub const UTF8_STRING: &str = "UTF8_STRING";
pub const TEXT_PLAIN_UTF8: &str = "text/plain;charset=utf-8";
/// Latin-1 by ICCCM.
pub const STRING: &str = "STRING";
/// No charset named: UTF-8 when it is valid UTF-8, else Latin-1.
pub const TEXT_PLAIN: &str = "text/plain";
pub const HTML: &str = "text/html";
pub const RTF: [&str; 2] = ["text/rtf", "application/rtf"];
pub const PNG: &str = "image/png";
pub const URI_LIST: &str = "text/uri-list";
/// Nautilus' file copy: `copy` or `cut` on the first line, then one URI per line.
pub const GNOME_FILES: &str = "x-special/gnome-copied-files";
/// KDE's marker of a password manager's copy (KeePassXC writes it too).
pub const PASSWORD_HINT: &str = "x-kde-passwordManagerHint";

/// The text targets, best first.
pub const TEXT: [&str; 4] = [UTF8_STRING, TEXT_PLAIN_UTF8, TEXT_PLAIN, STRING];

/// The X selection target names for each decision of `read_offer`.
pub const KINDS: Kinds = Kinds {
    file_url: &[URI_LIST, GNOME_FILES],
    other_files: &[],
    image: &[PNG],
    text: &TEXT,
    concealed: &[PASSWORD_HINT],
    transient: &[],
};

/// The largest transfer read for each form; a larger one reads as absent. The image limit is the
/// history's own; text allows 4 bytes for each of the history's 1 000 000 characters.
pub const MAX_TEXT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_FILE_LIST_BYTES: usize = 1024 * 1024;
pub const MAX_TARGETS_BYTES: usize = 64 * 1024;

/// Targets that say nothing about the content.
const META_TARGETS: [&str; 7] = [
    TARGETS,
    "TIMESTAMP",
    "MULTIPLE",
    "SAVE_TARGETS",
    "DELETE",
    "INSERT_SELECTION",
    "INSERT_PROPERTY",
];

/// The first of `wanted` that `offered` lists.
pub fn first_offered<'a>(offered: &[String], wanted: &[&'a str]) -> Option<&'a str> {
    wanted
        .iter()
        .copied()
        .find(|kind| offered.iter().any(|offer| offer == kind))
}

/// Whether to ask for the targets once more after a short pause: mutter's bridge can answer the
/// first ask after a copy with no targets, or refuse it (`None`).
pub fn retry_targets(targets: Option<&[String]>) -> bool {
    targets.is_none_or(|targets| {
        targets
            .iter()
            .all(|target| META_TARGETS.contains(&target.as_str()))
    })
}

/// The text of a `target` transfer; trailing NULs some apps add are dropped.
pub fn decode_text(target: &str, mut bytes: Vec<u8>) -> String {
    while bytes.last() == Some(&0) {
        bytes.pop();
    }
    match target {
        STRING => latin1(&bytes),
        TEXT_PLAIN => String::from_utf8(bytes).unwrap_or_else(|error| latin1(error.as_bytes())),
        _ => String::from_utf8_lossy(&bytes).into_owned(),
    }
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&byte| char::from(byte)).collect()
}

/// HTML as UTF-8 bytes, like macOS' `public.html`: Firefox writes `text/html` as UTF-16 with a
/// byte-order mark.
pub fn decode_html(bytes: Vec<u8>) -> Vec<u8> {
    let units = |rest: &[u8], unit: fn([u8; 2]) -> u16| -> Vec<u16> {
        rest.as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| unit(pair))
            .collect()
    };
    let utf16 = match bytes.as_slice() {
        [0xFF, 0xFE, rest @ ..] => units(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => units(rest, u16::from_be_bytes),
        _ => return bytes,
    };
    String::from_utf16_lossy(&utf16).into_bytes()
}

/// The local files a `target` transfer names; `None` when it names none, or anything that is
/// not a local file (a copied link).
pub fn file_paths(target: &str, bytes: &[u8]) -> Option<Vec<PathBuf>> {
    let text = std::str::from_utf8(bytes).ok()?;
    match target {
        URI_LIST => uri_list(text),
        GNOME_FILES => {
            let (action, uris) = text.split_once('\n').unwrap_or((text, ""));
            matches!(action.trim(), "copy" | "cut")
                .then(|| uri_list(uris))
                .flatten()
        }
        _ => None,
    }
}

/// RFC 2483: one URI per line, `#` starts a comment line.
fn uri_list(text: &str) -> Option<Vec<PathBuf>> {
    let paths = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(file_uri_path)
        .collect::<Option<Vec<_>>>()?;
    (!paths.is_empty()).then_some(paths)
}

/// The path of a `file:` URI on this machine (no host, or `localhost`).
fn file_uri_path(uri: &str) -> Option<PathBuf> {
    let scheme = uri.get(..7)?;
    if !scheme.eq_ignore_ascii_case("file://") {
        return None;
    }
    let rest = &uri[7..];
    let path = if rest.starts_with('/') {
        rest
    } else {
        rest.strip_prefix("localhost")
            .filter(|path| path.starts_with('/'))?
    };
    let bytes = percent_decode(path)?;
    if bytes.contains(&0) {
        return None;
    }
    path_from_bytes(bytes)
}

/// The `file://` URI of an absolute `path`, every byte but unreserved ones and `/` escaped, so
/// [`file_uri_path`] gives the path back.
pub fn file_uri(path: &Path) -> String {
    format!("file://{}", percent_encode(&path_bytes(path)))
}

/// The raw bytes of `path`: any bytes on Unix; its UTF-8 form, lossy, elsewhere.
fn path_bytes(path: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    }
    #[cfg(not(unix))]
    {
        path.to_string_lossy().into_owned().into_bytes()
    }
}

/// `bytes` with each byte but RFC 3986's unreserved ones and `/` as an uppercase `%XX` escape.
pub fn percent_encode(bytes: &[u8]) -> String {
    let mut encoded = String::with_capacity(bytes.len());
    for &byte in bytes {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// A path from its raw bytes: any bytes on Unix, where file names need not be UTF-8; valid
/// UTF-8 elsewhere.
fn path_from_bytes(bytes: Vec<u8>) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Some(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
    }
    #[cfg(not(unix))]
    {
        String::from_utf8(bytes).ok().map(PathBuf::from)
    }
}

/// `%XX` escapes as bytes; `None` for a broken escape.
pub fn percent_decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = std::str::from_utf8(bytes.get(index + 1..index + 3)?).ok()?;
            if !hex.bytes().all(|digit| digit.is_ascii_hexdigit()) {
                return None;
            }
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    Some(decoded)
}

/// The targets `read_offer` decides on, and the files they name. A file target that does not
/// name local files only (a copied link) is dropped, so the copy reads as the text or image it
/// also offers. `fetch` reads one target's bytes; a marked copy fetches nothing.
pub fn file_offer(
    mut targets: Vec<String>,
    fetch: impl Fn(&str) -> Option<Vec<u8>>,
) -> (Vec<String>, Option<Vec<PathBuf>>) {
    if marker(targets.iter().map(String::as_str), &KINDS).is_some() {
        return (targets, None);
    }
    let mut files = None;
    for kind in KINDS.file_url {
        if files.is_some() || !targets.iter().any(|target| target == kind) {
            continue;
        }
        files = fetch(kind).and_then(|bytes| file_paths(kind, &bytes));
        if files.is_none() {
            targets.retain(|target| target != kind);
        }
    }
    (targets, files)
}

/// Folds the owner changes of one copy into one change: mutter sets the owner twice per
/// Wayland copy, close together.
#[derive(Debug, Default)]
pub struct Burst {
    last: Option<Instant>,
}

impl Burst {
    /// How long the owner stays put before a burst counts as one copy.
    pub const QUIET: Duration = Duration::from_millis(150);

    pub fn owner_changed(&mut self, now: Instant) {
        self.last = Some(now);
    }

    /// How long until the current burst may settle; `None` while there is none.
    pub fn wait(&self, now: Instant) -> Option<Duration> {
        self.last
            .map(|last| (last + Self::QUIET).saturating_duration_since(now))
    }

    /// True once per burst, when `QUIET` has passed since its last change.
    pub fn settled(&mut self, now: Instant) -> bool {
        let done = self.wait(now) == Some(Duration::ZERO);
        if done {
            self.last = None;
        }
        done
    }
}

/// How many times one read is done again when the owner changed while it ran.
pub const MAX_REREADS: u32 = 2;

/// What to do with a finished read.
#[derive(Debug, PartialEq, Eq)]
pub enum Reread {
    Keep,
    Again,
    /// The owner kept changing: read as nothing, so the settled change count reads it later.
    GiveUp,
}

/// `before` and `after`: the raw owner-change sequence when the read started and after its last
/// fetch. A change in between may have answered part of the read with the newer copy.
pub fn reread(before: u64, after: u64, rereads: u32, deadline_reached: bool) -> Reread {
    if before == after {
        Reread::Keep
    } else if rereads < MAX_REREADS && !deadline_reached {
        Reread::Again
    } else {
        Reread::GiveUp
    }
}

/// Whether `targets` are what mutter's clipboard manager offers when it puts back the text of an
/// app that quit: no data target but `text/plain;charset=utf-8` and `UTF8_STRING`. It drops
/// every other target, a password manager's marker included.
pub fn is_restore(targets: &[String]) -> bool {
    let mut data = targets
        .iter()
        .map(String::as_str)
        .filter(|target| !META_TARGETS.contains(target));
    let mut seen = [false; 2];
    let only_restored = data.all(|target| match target {
        TEXT_PLAIN_UTF8 => !std::mem::replace(&mut seen[0], true),
        UTF8_STRING => !std::mem::replace(&mut seen[1], true),
        _ => false,
    });
    only_restored && seen == [true, true]
}

/// Whether `targets` offer anything but meta targets; an offer without any (no owner, or an
/// owner that answers nothing) neither replaces nor clears `LastRead`.
fn has_data(targets: &[String]) -> bool {
    targets
        .iter()
        .any(|target| !META_TARGETS.contains(&target.as_str()))
}

/// The largest text copy, formatting included, that `LastRead` keeps; a larger one is not kept,
/// so its restore reads as plain text.
pub const MAX_REMEMBERED_BYTES: usize = MAX_RICH_BYTES;

/// What the previous read gave, as far as a restore needs it (see [`is_restore`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub enum LastRead {
    /// Nothing read yet, or a read a restore cannot repeat (an image, files, a large text).
    #[default]
    Unknown,
    /// A password manager's copy, never fetched: its restore is not fetched either.
    Concealed,
    /// A text copy at most `MAX_REMEMBERED_BYTES`: its restore reads as this same read.
    Text(PasteboardRead),
}

impl LastRead {
    /// What an offer of `targets` reads as, `fetch` reading it the usual way: a restore of a
    /// concealed copy stays concealed unfetched, and a restore of the remembered text gives the
    /// remembered read, formatting and all.
    pub fn read(
        &self,
        targets: &[String],
        fetch: impl FnOnce() -> anyhow::Result<PasteboardRead>,
    ) -> anyhow::Result<PasteboardRead> {
        if !is_restore(targets) {
            return fetch();
        }
        match self {
            Self::Unknown => fetch(),
            Self::Concealed => Ok(PasteboardRead::Concealed),
            Self::Text(previous) => {
                let read = fetch()?;
                Ok(if plain_text(&read) == plain_text(previous) {
                    previous.clone()
                } else {
                    read
                })
            }
        }
    }

    /// The memory at the watcher's start, from the targets offered then (`None`: the ask
    /// failed): a password manager's copy made before the start keeps its restore concealed.
    pub fn at_start(targets: Option<&[String]>) -> Self {
        let concealed = targets.is_some_and(|targets| {
            targets
                .iter()
                .any(|target| KINDS.concealed.contains(&target.as_str()))
        });
        if concealed {
            Self::Concealed
        } else {
            Self::Unknown
        }
    }

    /// Takes in a kept `read` of an offer of `targets`.
    pub fn update(&mut self, targets: &[String], read: &PasteboardRead) {
        if has_data(targets) {
            *self = Self::of(read);
        }
    }

    fn of(read: &PasteboardRead) -> Self {
        match read {
            PasteboardRead::Concealed => Self::Concealed,
            PasteboardRead::Content {
                content: PasteboardContent::Text(text),
                rich,
                ..
            } => {
                let size = text.len()
                    + rich.rtf.as_ref().map_or(0, Vec::len)
                    + rich.html.as_ref().map_or(0, Vec::len);
                if size <= MAX_REMEMBERED_BYTES {
                    Self::Text(read.clone())
                } else {
                    Self::Unknown
                }
            }
            _ => Self::Unknown,
        }
    }
}

fn plain_text(read: &PasteboardRead) -> Option<&str> {
    match read {
        PasteboardRead::Content {
            content: PasteboardContent::Text(text),
            ..
        } => Some(text),
        _ => None,
    }
}

/// Transfer properties per read, more than the fetches one read makes, so a transfer the read
/// gave up on can never answer a later fetch.
pub const TRANSFER_SLOTS: usize = 8;
// The most fetches one read makes: two target asks, the file targets, text, RTF and HTML.
const _: () = assert!(2 + KINDS.file_url.len() + 3 <= TRANSFER_SLOTS);

/// The transfer property of the read's `fetch`-th fetch (counted from 0).
pub fn transfer_slot(fetch: usize) -> usize {
    fetch % TRANSFER_SLOTS
}

/// An incremental transfer being put together, chunk by chunk.
#[derive(Debug)]
pub struct Transfer {
    data: Vec<u8>,
    limit: usize,
}

/// What a chunk did to a `Transfer`.
#[derive(Debug, PartialEq, Eq)]
pub enum Chunk {
    More,
    /// The empty chunk that ends the transfer came; the whole data.
    Done(Vec<u8>),
    /// The data passed the limit; the rest is not read.
    TooLarge,
}

impl Transfer {
    pub fn new(limit: usize) -> Self {
        Self {
            data: Vec::new(),
            limit,
        }
    }

    pub fn push(&mut self, chunk: &[u8]) -> Chunk {
        if chunk.is_empty() {
            return Chunk::Done(std::mem::take(&mut self.data));
        }
        if self.data.len() + chunk.len() > self.limit {
            self.data = Vec::new();
            return Chunk::TooLarge;
        }
        self.data.extend_from_slice(chunk);
        Chunk::More
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pasteboard_kind::{RawPasteboard, ReadAs, read_as, read_offer};
    use crate::{AppId, RichText};
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;

    fn strings(kinds: &[&str]) -> Vec<String> {
        kinds.iter().map(|kind| kind.to_string()).collect()
    }

    #[test]
    fn every_kind_is_decided_by_its_targets() {
        let read = |kinds: &[&str]| read_as(kinds.iter().copied(), &KINDS);
        for text in TEXT {
            assert_eq!(read(&[TARGETS, "TIMESTAMP", text]), ReadAs::Text, "{text}");
        }
        assert_eq!(read(&[PNG]), ReadAs::Image);
        assert_eq!(read(&[URI_LIST]), ReadAs::Files);
        assert_eq!(read(&[GNOME_FILES]), ReadAs::Files);
        assert_eq!(
            read(&[HTML, RTF[0], RTF[1]]),
            ReadAs::Nothing,
            "formatting alone"
        );
        assert_eq!(
            read(&["image/jpeg", "image/bmp"]),
            ReadAs::Nothing,
            "PNG only"
        );
        assert_eq!(read(&[TARGETS, "TIMESTAMP"]), ReadAs::Nothing);
        assert_eq!(read(&[]), ReadAs::Nothing);
    }

    #[test]
    fn mixed_offers_put_files_then_the_image_then_text() {
        let read = |kinds: &[&str]| read_as(kinds.iter().copied(), &KINDS);
        // Nautilus: files, their names as text and the icon.
        assert_eq!(
            read(&[UTF8_STRING, PNG, GNOME_FILES, URI_LIST]),
            ReadAs::Files
        );
        // A browser's "Copy Image" with its HTML.
        assert_eq!(read(&[HTML, UTF8_STRING, PNG]), ReadAs::Image);
        // A rich text copy as measured: text, formatting and the meta targets.
        assert_eq!(
            read(&[
                TARGETS,
                "TIMESTAMP",
                TEXT_PLAIN,
                TEXT_PLAIN_UTF8,
                UTF8_STRING,
                STRING,
                HTML
            ]),
            ReadAs::Text
        );
    }

    #[test]
    fn the_best_text_target_is_picked() {
        let offered = strings(&[STRING, TEXT_PLAIN, TEXT_PLAIN_UTF8, UTF8_STRING]);
        assert_eq!(first_offered(&offered, &TEXT), Some(UTF8_STRING));
        let measured = strings(&[TEXT_PLAIN_UTF8, UTF8_STRING]);
        assert_eq!(first_offered(&measured, &TEXT), Some(UTF8_STRING));
        assert_eq!(
            first_offered(&strings(&[TEXT_PLAIN_UTF8]), &TEXT),
            Some(TEXT_PLAIN_UTF8)
        );
        assert_eq!(
            first_offered(&strings(&[STRING, TEXT_PLAIN]), &TEXT),
            Some(TEXT_PLAIN),
            "the last resorts"
        );
        assert_eq!(first_offered(&strings(&[STRING]), &TEXT), Some(STRING));
        assert_eq!(
            first_offered(&strings(&["text/plain;charset=UTF-16"]), &TEXT),
            None
        );
        assert_eq!(first_offered(&[], &TEXT), None);
        assert_eq!(
            first_offered(&strings(&[RTF[1], HTML]), &RTF),
            Some(RTF[1]),
            "either RTF name"
        );
    }

    #[test]
    fn empty_or_refused_targets_are_asked_once_more() {
        assert!(retry_targets(None), "refused");
        assert!(retry_targets(Some(&[])), "empty");
        assert!(
            retry_targets(Some(&strings(&[
                TARGETS,
                "TIMESTAMP",
                "MULTIPLE",
                "SAVE_TARGETS"
            ]))),
            "meta targets only"
        );
        assert!(!retry_targets(Some(&strings(&[TARGETS, UTF8_STRING]))));
        assert!(!retry_targets(Some(&strings(&["application/x-unknown"]))));
    }

    #[test]
    fn string_is_latin1_and_plain_text_falls_back_to_it() {
        assert_eq!(decode_text(STRING, vec![b'c', b'a', b'f', 0xE9]), "café");
        assert_eq!(decode_text(STRING, vec![0xFF, 0x80]), "\u{FF}\u{80}");
        assert_eq!(
            decode_text(STRING, "é".as_bytes().to_vec()),
            "Ã©",
            "UTF-8 bytes are not guessed in STRING"
        );
        assert_eq!(decode_text(TEXT_PLAIN, "é".as_bytes().to_vec()), "é");
        assert_eq!(decode_text(TEXT_PLAIN, vec![b'a', 0xE9]), "aé", "not UTF-8");
        assert_eq!(
            decode_text(UTF8_STRING, "naïve ✓".as_bytes().to_vec()),
            "naïve ✓"
        );
        assert_eq!(
            decode_text(TEXT_PLAIN_UTF8, vec![b'a', 0xFF]),
            "a\u{FFFD}",
            "broken UTF-8 is replaced"
        );
        assert_eq!(decode_text(UTF8_STRING, b"line\n\0\0".to_vec()), "line\n");
        assert_eq!(
            decode_text(UTF8_STRING, b"a\0b".to_vec()),
            "a\0b",
            "inner NUL stays"
        );
        assert_eq!(decode_text(STRING, Vec::new()), "");
    }

    #[test]
    fn utf16_html_becomes_utf8() {
        let mut le = vec![0xFF, 0xFE];
        le.extend("<b>é</b>".encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(decode_html(le), "<b>é</b>".as_bytes());
        let mut be = vec![0xFE, 0xFF];
        be.extend("<i>x</i>".encode_utf16().flat_map(u16::to_be_bytes));
        assert_eq!(decode_html(be), b"<i>x</i>");
        assert_eq!(
            decode_html(b"<p>a</p>".to_vec()),
            b"<p>a</p>",
            "UTF-8 stays"
        );
        assert_eq!(decode_html(vec![0xFF, 0xFE]), b"", "the mark alone");
        assert_eq!(decode_html(Vec::new()), b"");
    }

    #[test]
    fn percent_escapes_decode_and_broken_ones_fail() {
        assert_eq!(percent_decode("/a%20b").unwrap(), b"/a b");
        assert_eq!(percent_decode("%2f%2F").unwrap(), b"//", "either case");
        assert_eq!(percent_decode("%C3%A9").unwrap(), "é".as_bytes());
        assert_eq!(percent_decode("").unwrap(), b"");
        assert_eq!(percent_decode("plain").unwrap(), b"plain");
        assert_eq!(percent_decode("%"), None);
        assert_eq!(percent_decode("a%2"), None, "cut short");
        assert_eq!(percent_decode("%zz"), None);
        assert_eq!(percent_decode("%+1"), None, "a sign is no hex digit");
        assert_eq!(percent_decode("%%41"), None);
    }

    fn paths(list: &[&str]) -> Option<Vec<PathBuf>> {
        Some(list.iter().map(PathBuf::from).collect())
    }

    #[test]
    fn a_uri_list_names_local_files_only() {
        let list = |text: &str| file_paths(URI_LIST, text.as_bytes());
        assert_eq!(list("file:///home/u/a.txt"), paths(&["/home/u/a.txt"]));
        assert_eq!(
            list("# from a file manager\r\nfile:///a%20b.png\r\n\r\nfile://localhost/c/%C3%A9\r\n"),
            paths(&["/a b.png", "/c/é"]),
            "CRLF, a comment, an empty line"
        );
        assert_eq!(list("FILE:///x"), paths(&["/x"]), "the scheme in any case");
        assert_eq!(list("https://example.com/"), None, "a copied link");
        assert_eq!(
            list("file:///a\nhttps://example.com/"),
            None,
            "one link spoils it"
        );
        assert_eq!(list("file://server/share/a"), None, "another host");
        assert_eq!(list("file://localhostfoo/a"), None);
        assert_eq!(list("file:relative"), None);
        assert_eq!(list("file:///bad%zz"), None, "a broken escape");
        assert_eq!(list("file:///nul%00"), None);
        assert_eq!(list(""), None);
        assert_eq!(list("# only a comment\n\n"), None);
        assert_eq!(file_paths(URI_LIST, &[0xFF]), None);
        assert_eq!(file_paths(PNG, b"file:///a"), None, "not a file target");
    }

    #[cfg(unix)]
    #[test]
    fn a_file_name_that_is_not_utf8_is_kept_as_its_bytes() {
        use std::os::unix::ffi::OsStrExt;
        let list = |text: &str| file_paths(URI_LIST, text.as_bytes());
        let raw = |bytes: &[u8]| PathBuf::from(std::ffi::OsStr::from_bytes(bytes));
        assert_eq!(list("file:///%FF"), Some(vec![raw(b"/\xFF")]));
        assert_eq!(
            list("file:///a\nfile:///caf%E9.txt"),
            Some(vec![PathBuf::from("/a"), raw(b"/caf\xE9.txt")]),
            "a Latin-1 name beside a UTF-8 one"
        );
        assert_eq!(
            file_paths(GNOME_FILES, b"cut\nfile:///%80"),
            Some(vec![raw(b"/\x80")])
        );
        assert_eq!(list("file:///%FF%00"), None, "a NUL still fails");
    }

    #[cfg(not(unix))]
    #[test]
    fn a_file_name_that_is_not_utf8_is_refused_where_paths_are_unicode() {
        assert_eq!(file_paths(URI_LIST, b"file:///%FF"), None);
    }

    #[test]
    fn gnome_copied_files_start_with_copy_or_cut() {
        let gnome = |text: &str| file_paths(GNOME_FILES, text.as_bytes());
        assert_eq!(gnome("copy\nfile:///a\nfile:///b"), paths(&["/a", "/b"]));
        assert_eq!(gnome("cut\nfile:///a\n"), paths(&["/a"]));
        assert_eq!(gnome("copy\r\nfile:///a"), paths(&["/a"]));
        assert_eq!(gnome("move\nfile:///a"), None);
        assert_eq!(gnome("file:///a"), None, "no action line");
        assert_eq!(gnome("copy\n"), None, "no files");
        assert_eq!(gnome("copy"), None);
        assert_eq!(gnome("copy\nhttps://example.com/"), None);
    }

    /// Bytes per target; every fetch is recorded.
    #[derive(Default)]
    struct Fake {
        held: HashMap<&'static str, Vec<u8>>,
        calls: RefCell<Vec<String>>,
    }

    impl Fake {
        fn with(held: &[(&'static str, &str)]) -> Self {
            Self {
                held: held
                    .iter()
                    .map(|(kind, bytes)| (*kind, bytes.as_bytes().to_vec()))
                    .collect(),
                ..Self::default()
            }
        }

        fn fetch(&self, kind: &str) -> Option<Vec<u8>> {
            self.calls.borrow_mut().push(kind.to_string());
            self.held.get(kind).cloned()
        }

        fn offer(&self, kinds: &[&str]) -> (Vec<String>, Option<Vec<PathBuf>>) {
            file_offer(strings(kinds), |kind| self.fetch(kind))
        }
    }

    #[test]
    fn a_copied_link_drops_the_uri_list_and_reads_as_text() {
        let fake = Fake::with(&[(URI_LIST, "https://example.com/\r\n")]);
        let (types, files) = fake.offer(&[URI_LIST, UTF8_STRING]);
        assert_eq!(types, strings(&[UTF8_STRING]));
        assert_eq!(files, None);
        assert_eq!(
            read_as(types.iter().map(String::as_str), &KINDS),
            ReadAs::Text
        );
    }

    #[test]
    fn files_are_read_from_the_first_file_target_that_names_them() {
        let both = Fake::with(&[(URI_LIST, "file:///a"), (GNOME_FILES, "copy\nfile:///b")]);
        let (types, files) = both.offer(&[GNOME_FILES, URI_LIST, UTF8_STRING]);
        assert_eq!(files, paths(&["/a"]));
        assert_eq!(types.len(), 3, "nothing dropped");
        assert_eq!(*both.calls.borrow(), [URI_LIST], "one fetch");

        let gnome_only = Fake::with(&[(URI_LIST, "https://x/"), (GNOME_FILES, "cut\nfile:///b")]);
        let (types, files) = gnome_only.offer(&[URI_LIST, GNOME_FILES]);
        assert_eq!(files, paths(&["/b"]));
        assert_eq!(types, strings(&[GNOME_FILES]));

        let unreadable = Fake::default();
        let (types, files) = unreadable.offer(&[URI_LIST, GNOME_FILES, PNG]);
        assert_eq!((types, files), (strings(&[PNG]), None), "refused: dropped");
    }

    #[test]
    fn an_offer_without_file_targets_or_with_a_password_hint_fetches_nothing() {
        let fake = Fake::with(&[(URI_LIST, "file:///a")]);
        let (types, files) = fake.offer(&[UTF8_STRING, PNG]);
        assert_eq!((types, files), (strings(&[UTF8_STRING, PNG]), None));
        let (types, files) = fake.offer(&[URI_LIST, PASSWORD_HINT]);
        assert_eq!((types.len(), files), (2, None));
        assert!(fake.calls.borrow().is_empty());
    }

    /// `RawPasteboard` over a `Fake`, as the X11 reader builds it.
    struct Raw<'a> {
        fake: &'a Fake,
        types: Vec<String>,
        files: Option<Vec<PathBuf>>,
    }

    impl RawPasteboard for Raw<'_> {
        fn files(&self) -> Option<Vec<PathBuf>> {
            self.files.clone()
        }
        fn image_png(&self) -> anyhow::Result<Option<Vec<u8>>> {
            Ok(self.fake.fetch(PNG))
        }
        fn text(&self) -> Option<String> {
            let kind = first_offered(&self.types, &TEXT)?;
            Some(decode_text(kind, self.fake.fetch(kind)?))
        }
        fn source_app(&self) -> Option<AppId> {
            None
        }
        fn rtf(&self) -> Option<Vec<u8>> {
            None
        }
        fn html(&self) -> Option<Vec<u8>> {
            first_offered(&self.types, &[HTML])?;
            self.fake.fetch(HTML).map(decode_html)
        }
    }

    fn read(fake: &Fake, kinds: &[&str]) -> PasteboardRead {
        let (types, files) = fake.offer(kinds);
        let raw = Raw {
            fake,
            types: types.clone(),
            files,
        };
        read_offer(&types, &KINDS, &raw).unwrap()
    }

    #[test]
    fn offers_read_to_the_values_macos_gives() {
        let text = |text: &str, html: Option<&[u8]>| PasteboardRead::Content {
            content: PasteboardContent::Text(text.into()),
            source_app: None,
            rich: RichText {
                rtf: None,
                html: html.map(<[u8]>::to_vec),
            },
        };
        let link = Fake::with(&[
            (URI_LIST, "https://example.com/"),
            (UTF8_STRING, "https://example.com/"),
        ]);
        assert_eq!(
            read(&link, &[URI_LIST, UTF8_STRING]),
            text("https://example.com/", None)
        );
        let rich = Fake::with(&[(UTF8_STRING, "bold"), (HTML, "<b>bold</b>")]);
        assert_eq!(
            read(&rich, &[UTF8_STRING, HTML]),
            text("bold", Some(b"<b>bold</b>"))
        );
        let files = Fake::with(&[(URI_LIST, "file:///a"), (PNG, "icon")]);
        assert_eq!(
            read(&files, &[URI_LIST, PNG]),
            PasteboardRead::Content {
                content: PasteboardContent::Files(vec![PathBuf::from("/a")]),
                source_app: None,
                rich: RichText::default(),
            }
        );
        assert_eq!(
            read(&rich, &[UTF8_STRING, PASSWORD_HINT]),
            PasteboardRead::Concealed
        );
        assert_eq!(
            read(&Fake::default(), &[UTF8_STRING]),
            PasteboardRead::Empty,
            "refused"
        );
    }

    #[test]
    fn a_burst_of_owner_changes_counts_once_after_it_is_quiet() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut burst = Burst::default();
        assert_eq!(burst.wait(at(0)), None, "idle");
        assert!(!burst.settled(at(1000)));

        burst.owner_changed(at(0));
        burst.owner_changed(at(20));
        assert_eq!(burst.wait(at(20)), Some(Burst::QUIET));
        assert!(!burst.settled(at(100)));
        assert!(!burst.settled(at(169)), "one millisecond early");
        assert!(burst.settled(at(170)), "quiet since the second change");
        assert!(!burst.settled(at(171)), "once");
        assert_eq!(burst.wait(at(171)), None);

        burst.owner_changed(at(500));
        assert!(burst.settled(at(10_000)), "late polling still counts it");
        assert!(!burst.settled(at(10_001)));
    }

    #[test]
    fn a_read_the_owner_changed_during_is_done_again_a_bounded_number_of_times() {
        assert_eq!(reread(4, 4, 0, false), Reread::Keep, "stable");
        assert_eq!(
            reread(4, 4, MAX_REREADS, true),
            Reread::Keep,
            "stable on the last try, late"
        );
        assert_eq!(reread(4, 5, 0, false), Reread::Again, "moved once");
        assert_eq!(reread(5, 5, 1, false), Reread::Keep, "stable on the reread");
        assert_eq!(reread(5, 7, 1, false), Reread::Again, "moved by a burst");
        assert_eq!(
            reread(7, 8, MAX_REREADS, false),
            Reread::GiveUp,
            "moved every time"
        );
        assert_eq!(reread(4, 5, 0, true), Reread::GiveUp, "the deadline came");
        assert_eq!(reread(u64::MAX, 0, 0, false), Reread::Again, "wrapped");

        let mut rereads = 0;
        let mut sequence = 0;
        loop {
            match reread(sequence, sequence + 1, rereads, false) {
                Reread::Again => rereads += 1,
                verdict => {
                    assert_eq!(verdict, Reread::GiveUp);
                    break;
                }
            }
            sequence += 1;
        }
        assert_eq!(rereads, MAX_REREADS, "three reads in all");
    }

    #[test]
    fn each_fetch_of_a_read_gets_its_own_transfer_slot() {
        assert_eq!(transfer_slot(0), 0);
        assert_eq!(transfer_slot(1), 1);
        assert_eq!(transfer_slot(TRANSFER_SLOTS - 1), TRANSFER_SLOTS - 1);
        assert_eq!(transfer_slot(TRANSFER_SLOTS), 0, "wraps around");
        assert_eq!(transfer_slot(TRANSFER_SLOTS + 3), 3);
        assert_eq!(transfer_slot(usize::MAX), usize::MAX % TRANSFER_SLOTS);
        let slots: std::collections::HashSet<_> = (0..TRANSFER_SLOTS).map(transfer_slot).collect();
        assert_eq!(
            slots.len(),
            TRANSFER_SLOTS,
            "no slot reused within a pool's worth"
        );
    }

    #[test]
    fn incremental_chunks_are_joined_up_to_the_limit() {
        let mut transfer = Transfer::new(6);
        assert_eq!(transfer.push(b"abc"), Chunk::More);
        assert_eq!(transfer.push(b"def"), Chunk::More, "at the limit");
        assert_eq!(transfer.push(b""), Chunk::Done(b"abcdef".to_vec()));

        let mut over = Transfer::new(6);
        assert_eq!(over.push(b"abcd"), Chunk::More);
        assert_eq!(over.push(b"efg"), Chunk::TooLarge, "one byte over");

        let mut first_too_large = Transfer::new(2);
        assert_eq!(first_too_large.push(b"abc"), Chunk::TooLarge);

        let mut empty = Transfer::new(0);
        assert_eq!(
            empty.push(b""),
            Chunk::Done(Vec::new()),
            "an empty transfer"
        );
        assert_eq!(empty.push(b"x"), Chunk::TooLarge);
    }

    /// mutter's put-back of a closed app's text, as measured on GNOME.
    const RESTORE: [&str; 4] = [TEXT_PLAIN_UTF8, UTF8_STRING, TARGETS, "TIMESTAMP"];
    /// A GTK app's own text copy.
    const GTK_COPY: [&str; 6] = [
        TEXT_PLAIN,
        TEXT_PLAIN_UTF8,
        UTF8_STRING,
        STRING,
        TARGETS,
        "TIMESTAMP",
    ];

    fn text_read(text: &str, html: Option<&[u8]>) -> PasteboardRead {
        PasteboardRead::Content {
            content: PasteboardContent::Text(text.into()),
            source_app: None,
            rich: RichText {
                rtf: None,
                html: html.map(<[u8]>::to_vec),
            },
        }
    }

    /// What `last` reads an offer of `targets` as when a fetch would give `fetched`, and
    /// whether it fetched.
    fn read_with(
        last: &LastRead,
        targets: &[&str],
        fetched: PasteboardRead,
    ) -> (PasteboardRead, bool) {
        let fetches = Cell::new(false);
        let read = last
            .read(&strings(targets), || {
                fetches.set(true);
                Ok(fetched)
            })
            .unwrap();
        (read, fetches.get())
    }

    #[test]
    fn a_restore_offers_the_two_utf8_text_targets_and_meta_targets_only() {
        assert!(is_restore(&strings(&RESTORE)));
        assert!(is_restore(&strings(&[
            "TIMESTAMP",
            UTF8_STRING,
            "SAVE_TARGETS",
            TARGETS,
            "MULTIPLE",
            TEXT_PLAIN_UTF8,
        ])));
        assert!(
            is_restore(&strings(&[UTF8_STRING, TEXT_PLAIN_UTF8])),
            "no meta target"
        );
        assert!(!is_restore(&strings(&GTK_COPY)), "an app's own copy");
        for extra in [TEXT_PLAIN, STRING, HTML, PASSWORD_HINT, PNG, URI_LIST] {
            let mut targets = RESTORE.to_vec();
            targets.push(extra);
            assert!(!is_restore(&strings(&targets)), "{extra} is data");
        }
        assert!(
            !is_restore(&strings(&[UTF8_STRING, TARGETS])),
            "one of the two"
        );
        assert!(!is_restore(&strings(&[TEXT_PLAIN_UTF8, "TIMESTAMP"])));
        assert!(
            !is_restore(&strings(&[UTF8_STRING, UTF8_STRING, TARGETS])),
            "the same one twice"
        );
        assert!(
            !is_restore(&strings(&[UTF8_STRING, TEXT_PLAIN_UTF8, UTF8_STRING])),
            "a third data target, even a repeated one"
        );
        assert!(!is_restore(&strings(&[TARGETS, "TIMESTAMP"])));
        assert!(!is_restore(&[]));
    }

    #[test]
    fn an_offer_that_is_no_restore_is_read_as_usual_whatever_came_before() {
        let copy = text_read("b", None);
        for last in [
            LastRead::Unknown,
            LastRead::Concealed,
            LastRead::Text(text_read("b", Some(b"<b>b</b>"))),
        ] {
            assert_eq!(
                read_with(&last, &GTK_COPY, copy.clone()),
                (copy.clone(), true),
                "{last:?}"
            );
        }
    }

    #[test]
    fn without_a_remembered_read_a_restore_is_read_as_text() {
        let restored = text_read("a", None);
        assert_eq!(
            read_with(&LastRead::Unknown, &RESTORE, restored.clone()),
            (restored, true)
        );
    }

    #[test]
    fn a_concealed_copy_stays_concealed_through_its_restores_until_a_real_copy() {
        let mut last = LastRead::default();
        let marked = strings(&[UTF8_STRING, TEXT_PLAIN_UTF8, PASSWORD_HINT, TARGETS]);
        last.update(&marked, &PasteboardRead::Concealed);
        assert_eq!(last, LastRead::Concealed);
        for restore in 1..=2 {
            let (read, fetched) = read_with(&last, &RESTORE, text_read("secret", None));
            assert_eq!(read, PasteboardRead::Concealed, "restore {restore}");
            assert!(!fetched, "restore {restore} fetches nothing");
            last.update(&strings(&RESTORE), &read);
            assert_eq!(last, LastRead::Concealed, "restore {restore}");
        }
        // No owner, or an owner that answers no data target: still concealed.
        for empty in [&[][..], &[TARGETS, "TIMESTAMP"][..]] {
            last.update(&strings(empty), &PasteboardRead::Empty);
            assert_eq!(last, LastRead::Concealed, "{empty:?}");
        }
        let copy = text_read("next", None);
        last.update(&strings(&GTK_COPY), &copy);
        assert_eq!(last, LastRead::Text(copy));
        let restored = text_read("secret", None);
        assert_eq!(
            read_with(&last, &RESTORE, restored.clone()),
            (restored, true),
            "released: a restore of other text reads as text"
        );
    }

    #[test]
    fn a_restore_of_the_remembered_text_repeats_that_read_and_other_text_reads_plain() {
        let formatted = text_read("a", Some(b"<b>a</b>"));
        let mut last = LastRead::default();
        last.update(&strings(&GTK_COPY), &formatted);
        let same = read_with(&last, &RESTORE, text_read("a", None));
        assert_eq!(same, (formatted.clone(), true), "formatting kept");
        last.update(&strings(&RESTORE), &same.0);
        assert_eq!(
            read_with(&last, &RESTORE, text_read("a", None)).0,
            formatted,
            "a second restore too"
        );
        for other in ["b", "a ", "A", ""] {
            let plain = text_read(other, None);
            assert_eq!(
                read_with(&last, &RESTORE, plain.clone()).0,
                plain,
                "{other:?} differs"
            );
        }
        assert_eq!(
            read_with(&last, &RESTORE, PasteboardRead::Empty).0,
            PasteboardRead::Empty,
            "a restore that could not be fetched is not the remembered text"
        );
    }

    #[test]
    fn an_image_or_files_copy_is_not_remembered_so_a_restore_reads_as_text() {
        let image = PasteboardRead::Content {
            content: PasteboardContent::Image(vec![1, 2, 3]),
            source_app: None,
            rich: RichText::default(),
        };
        let files = PasteboardRead::Content {
            content: PasteboardContent::Files(vec![PathBuf::from("/tmp/a")]),
            source_app: None,
            rich: RichText::default(),
        };
        for read in [image, files, PasteboardRead::Empty] {
            let mut last = LastRead::Concealed;
            last.update(&strings(&[PNG, URI_LIST, TARGETS]), &read);
            assert_eq!(last, LastRead::Unknown, "{read:?}");
            let restored = text_read("a", None);
            assert_eq!(
                read_with(&last, &RESTORE, restored.clone()),
                (restored, true)
            );
        }
    }

    #[test]
    fn only_a_text_copy_up_to_the_bound_is_remembered() {
        let at_bound = "a".repeat(MAX_REMEMBERED_BYTES - 3);
        let mut last = LastRead::default();
        let kept = text_read(&at_bound, Some(b"<b>"));
        last.update(&strings(&GTK_COPY), &kept);
        assert_eq!(last, LastRead::Text(kept), "at the bound");
        let over = text_read(&at_bound, Some(b"<b>a"));
        last.update(&strings(&GTK_COPY), &over);
        assert_eq!(last, LastRead::Unknown, "one byte over");
        let restored = text_read(&at_bound, None);
        assert_eq!(
            read_with(&last, &RESTORE, restored.clone()).0,
            restored,
            "its restore reads plain"
        );
    }

    #[test]
    fn a_marked_offer_at_the_start_keeps_its_later_restore_concealed() {
        let marked = strings(&[UTF8_STRING, PASSWORD_HINT, TARGETS]);
        let last = LastRead::at_start(Some(&marked));
        assert_eq!(last, LastRead::Concealed);
        let (read, fetched) = read_with(&last, &RESTORE, text_read("secret", None));
        assert_eq!(read, PasteboardRead::Concealed);
        assert!(!fetched);
        assert_eq!(
            LastRead::at_start(Some(&strings(&[PASSWORD_HINT]))),
            LastRead::Concealed,
            "the marker alone"
        );
    }

    #[test]
    fn an_unmarked_failed_or_empty_offer_at_the_start_leaves_the_memory_empty() {
        for targets in [
            Some(strings(&GTK_COPY)),
            Some(strings(&RESTORE)),
            Some(strings(&[TARGETS, "TIMESTAMP"])),
            Some(Vec::new()),
            Some(strings(&["x-kde-passwordmanagerhint"])),
            None,
        ] {
            assert_eq!(
                LastRead::at_start(targets.as_deref()),
                LastRead::Unknown,
                "{targets:?}"
            );
        }
    }

    #[test]
    fn unreserved_bytes_and_slashes_stay_and_every_other_byte_is_escaped() {
        assert_eq!(percent_encode(b""), "");
        assert_eq!(percent_encode(b"/aZ09-._~/"), "/aZ09-._~/");
        assert_eq!(percent_encode(b"a b%#?"), "a%20b%25%23%3F");
        assert_eq!(percent_encode("é".as_bytes()), "%C3%A9");
        assert_eq!(percent_encode(b"\x00\xFF\n+:@"), "%00%FF%0A%2B%3A%40");
        assert_eq!(
            file_uri(Path::new("/home/u/a b.png")),
            "file:///home/u/a%20b.png"
        );
    }

    #[test]
    fn a_file_uri_gives_its_path_back() {
        for path in [
            "/",
            "/a",
            "/home/u/My Pictures/shot 1.png",
            "/100%/#tag/why?.txt",
            "/caf\u{e9}/\u{65e5}\u{672c}.txt",
            "/a%20b",
            "/semi;colon,comma=eq&+plus",
        ] {
            let path = Path::new(path);
            assert_eq!(
                file_uri_path(&file_uri(path)).as_deref(),
                Some(path),
                "{path:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_file_uri_of_a_non_utf8_name_gives_its_bytes_back() {
        use std::os::unix::ffi::OsStrExt;
        let path = PathBuf::from(std::ffi::OsStr::from_bytes(b"/caf\xE9/\xFF\x80.txt"));
        assert_eq!(file_uri(&path), "file:///caf%E9/%FF%80.txt");
        assert_eq!(file_uri_path(&file_uri(&path)), Some(path));
    }
}
