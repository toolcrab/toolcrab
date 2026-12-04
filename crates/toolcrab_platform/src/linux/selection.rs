//! The portable rules of the Linux clipboard (the X11 CLIPBOARD selection): which targets are
//! read and how their bytes become the values the macOS pasteboard gives, how the owner changes
//! of one copy fold into one, how an incremental (INCR) transfer is put together, and when a new
//! PRIMARY selection is no longer being dragged. Pure, so it builds and is tested on every OS;
//! `clipboard.rs` and `primary.rs` do the X11 calls.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::pasteboard_kind::{Kinds, MAX_RICH_BYTES, marker};
use crate::{PasteboardContent, PasteboardRead, RichText};

pub const TARGETS: &str = "TARGETS";
pub const TIMESTAMP: &str = "TIMESTAMP";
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
/// ICCCM: text in the encoding the owner picks, named by the reply's type.
pub const TEXT_ANY: &str = "TEXT";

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

/// The largest transfer read for each form; a larger one reads as absent.
pub use crate::pasteboard_kind::{MAX_IMAGE_BYTES, MAX_TEXT_BYTES};
pub const MAX_FILE_LIST_BYTES: usize = 1024 * 1024;
pub const MAX_TARGETS_BYTES: usize = 64 * 1024;

/// Targets that say nothing about the content.
const META_TARGETS: [&str; 7] = [
    TARGETS,
    TIMESTAMP,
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
pub(crate) fn path_bytes(path: &Path) -> Vec<u8> {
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
    percent_encode_keeping(bytes, b"-._~/")
}

/// `bytes` with each byte but ASCII letters, digits and `kept` as an uppercase `%XX` escape.
pub fn percent_encode_keeping(bytes: &[u8], kept: &[u8]) -> String {
    let mut encoded = String::with_capacity(bytes.len());
    for &byte in bytes {
        if byte.is_ascii_alphanumeric() || kept.contains(&byte) {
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
#[derive(Debug)]
pub struct Burst {
    last: Option<Instant>,
    quiet: Duration,
}

impl Default for Burst {
    fn default() -> Self {
        Self::new(Self::QUIET)
    }
}

impl Burst {
    /// How long the CLIPBOARD's owner stays put before a burst counts as one copy.
    pub const QUIET: Duration = Duration::from_millis(150);
    /// How long the PRIMARY's owner stays put before a burst counts as one selection.
    pub const SELECTION_QUIET: Duration = Duration::from_millis(250);

    /// A burst that settles once its owner stayed put for `quiet`.
    pub fn new(quiet: Duration) -> Self {
        Self { last: None, quiet }
    }

    pub fn owner_changed(&mut self, now: Instant) {
        self.last = Some(now);
    }

    /// Toolcrab's own write took the clipboard: the open burst's copy is gone, and the write
    /// counted itself.
    pub fn own_claim(&mut self) {
        self.last = None;
    }

    /// A burst is open: an owner change waits to settle.
    pub fn is_open(&self) -> bool {
        self.last.is_some()
    }

    /// How long until the current burst may settle; `None` while there is none.
    pub fn wait(&self, now: Instant) -> Option<Duration> {
        self.last
            .map(|last| (last + self.quiet).saturating_duration_since(now))
    }

    /// True once per burst, when its quiet has passed since its last change, unless `own_holds`
    /// (asked only then) finds Toolcrab's own write holding the clipboard: that write overwrote
    /// the burst's copy and counted itself, its notify maybe still unread.
    pub fn settled(&mut self, now: Instant, own_holds: impl FnOnce() -> bool) -> bool {
        if self.wait(now) != Some(Duration::ZERO) {
            return false;
        }
        self.last = None;
        !own_holds()
    }
}

/// The pointer buttons (1 to 5) in an X11 key-and-button mask.
pub const BUTTONS_MASK: u16 = 0x1f00;
/// How often a held button is asked about.
pub const BUTTON_POLL: Duration = Duration::from_millis(50);
/// How long a held button is waited for at most.
pub const MAX_BUTTON_WAIT: Duration = Duration::from_secs(5);

/// Whether the pointer's buttons came up, so a new PRIMARY selection is no longer being dragged:
/// asks `mask` (the pointer's key-and-button mask; `None` when the ask failed or the watch
/// stopped) at once and after each `BUTTON_POLL` that `pause` sleeps. False on a failed ask, or
/// when a button is still held after `MAX_BUTTON_WAIT`.
pub fn await_release(
    mut mask: impl FnMut() -> Option<u16>,
    mut pause: impl FnMut(Duration),
) -> bool {
    let pauses = MAX_BUTTON_WAIT.as_millis() / BUTTON_POLL.as_millis();
    for done in 0..=pauses {
        match mask() {
            None => return false,
            Some(mask) if mask & BUTTONS_MASK == 0 => return true,
            Some(_) if done < pauses => pause(BUTTON_POLL),
            Some(_) => {}
        }
    }
    false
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

/// Every data target an [`OwnOffer`] may hold, and so every reply type it names.
pub const OWN_TARGETS: [&str; 11] = [
    UTF8_STRING,
    TEXT_PLAIN_UTF8,
    TEXT_PLAIN,
    STRING,
    TEXT_ANY,
    HTML,
    RTF[0],
    PNG,
    URI_LIST,
    GNOME_FILES,
    PASSWORD_HINT,
];

/// The value of the password manager marker Toolcrab writes, as KeePassXC does.
pub const PASSWORD_HINT_VALUE: &[u8] = b"secret";

/// One data target of Toolcrab's own clipboard offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Served {
    pub target: &'static str,
    /// The type of the reply property: `TEXT` answers as `UTF8_STRING`, MIME targets as
    /// themselves.
    pub kind: &'static str,
    pub data: Arc<[u8]>,
}

/// What Toolcrab offers while it owns the CLIPBOARD: the data targets, best first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnOffer {
    served: Vec<Served>,
}

impl OwnOffer {
    /// The offer of a write, as macOS writes it: text with its formatting, an image as PNG,
    /// files as URIs and their paths as text (`rich` ignored for both); `concealed` adds the
    /// password manager marker.
    pub fn new(content: &PasteboardContent, rich: &RichText, concealed: bool) -> Self {
        let mut offer = Self::default();
        match content {
            PasteboardContent::Text(text) => {
                offer.text(text);
                if let Some(html) = &rich.html {
                    offer.add(HTML, HTML, html.as_slice().into());
                }
                if let Some(rtf) = &rich.rtf {
                    offer.add(RTF[0], RTF[0], rtf.as_slice().into());
                }
            }
            PasteboardContent::Image(png) => offer.add(PNG, PNG, png.as_slice().into()),
            PasteboardContent::Files(paths) => {
                let uris: Vec<String> = paths.iter().map(|path| file_uri(path)).collect();
                offer.add(URI_LIST, URI_LIST, uris.join("\r\n").into_bytes().into());
                let gnome = format!("copy\n{}", uris.join("\n"));
                offer.add(GNOME_FILES, GNOME_FILES, gnome.into_bytes().into());
                let names: Vec<_> = paths.iter().map(|path| path.to_string_lossy()).collect();
                offer.text(&names.join("\n"));
            }
        }
        if concealed {
            offer.add(PASSWORD_HINT, PASSWORD_HINT, PASSWORD_HINT_VALUE.into());
        }
        offer
    }

    fn text(&mut self, text: &str) {
        let utf8: Arc<[u8]> = text.as_bytes().into();
        for target in [UTF8_STRING, TEXT_PLAIN_UTF8, TEXT_PLAIN] {
            self.add(target, target, utf8.clone());
        }
        self.add(STRING, STRING, latin1_lossy(text).into());
        self.add(TEXT_ANY, UTF8_STRING, utf8);
    }

    fn add(&mut self, target: &'static str, kind: &'static str, data: Arc<[u8]>) {
        self.served.push(Served { target, kind, data });
    }

    /// The answer to `TARGETS`: the meta targets answered, then every data target.
    pub fn targets(&self) -> impl Iterator<Item = &'static str> + '_ {
        [TARGETS, TIMESTAMP]
            .into_iter()
            .chain(self.served.iter().map(|served| served.target))
    }

    pub fn served(&self, target: &str) -> Option<&Served> {
        self.served.iter().find(|served| served.target == target)
    }

    /// No data target at all: the offer of a `clear`.
    pub fn is_empty(&self) -> bool {
        self.served.is_empty()
    }
}

/// ICCCM's `STRING`: Latin-1, a character outside it as `?`.
fn latin1_lossy(text: &str) -> Vec<u8> {
    text.chars()
        .map(|char| u8::try_from(u32::from(char)).unwrap_or(b'?'))
        .collect()
}

/// How the owner answers one request.
#[derive(Debug, PartialEq, Eq)]
pub enum Reply<'a> {
    /// The atoms of [`OwnOffer::targets`].
    Targets,
    /// The server time the ownership was taken at.
    Timestamp,
    /// The data in one property.
    Whole(&'a Served),
    /// The data in chunks of [`incr_chunk`] bytes (ICCCM INCR).
    Incremental(&'a Served),
    /// Property `None`: no offer, or a target it does not hold (`MULTIPLE` among them).
    Refuse,
}

/// The reply to a request for `target` (`None`: an atom the owner never interned), `offer` being
/// what the owner holds now and `chunk` the largest property it writes at once.
pub fn reply<'a>(offer: Option<&'a OwnOffer>, target: Option<&str>, chunk: usize) -> Reply<'a> {
    let (Some(offer), Some(target)) = (offer, target) else {
        return Reply::Refuse;
    };
    match target {
        TARGETS => Reply::Targets,
        TIMESTAMP => Reply::Timestamp,
        _ => match offer.served(target) {
            Some(served) if served.data.len() > chunk => Reply::Incremental(served),
            Some(served) => Reply::Whole(served),
            None => Reply::Refuse,
        },
    }
}

/// The largest INCR chunk, whatever the server allows.
pub const MAX_CHUNK: usize = 256 * 1024;
/// Room for the `ChangeProperty` request's own fields.
const REQUEST_HEADER: usize = 64;

/// The largest property the owner writes at once, below the server's `max_request_bytes`.
pub fn incr_chunk(max_request_bytes: usize) -> usize {
    max_request_bytes
        .saturating_sub(REQUEST_HEADER)
        .clamp(1, MAX_CHUNK)
}

/// How long a requestor may leave an INCR chunk unread before the transfer is dropped.
pub const INCR_SILENCE: Duration = Duration::from_secs(5);

/// One INCR transfer the owner sends, chunk by chunk.
#[derive(Debug)]
pub struct Outgoing {
    data: Arc<[u8]>,
    sent: usize,
    chunk: usize,
    ended: bool,
    last: Instant,
}

impl Outgoing {
    pub fn new(data: Arc<[u8]>, chunk: usize, now: Instant) -> Self {
        Self {
            data,
            sent: 0,
            chunk: chunk.max(1),
            ended: false,
            last: now,
        }
    }

    /// The chunk to write once the requestor deleted the property: the empty chunk after the
    /// last one, which ends the transfer; `None` once it ended.
    pub fn next(&mut self, now: Instant) -> Option<&[u8]> {
        if self.ended {
            return None;
        }
        self.last = now;
        let start = self.sent;
        self.sent = (start + self.chunk).min(self.data.len());
        self.ended = start == self.sent;
        Some(&self.data[start..self.sent])
    }

    pub fn ended(&self) -> bool {
        self.ended
    }

    /// Whether the requestor went silent (or away) for [`INCR_SILENCE`].
    pub fn expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.last) >= INCR_SILENCE
    }
}

/// Whether an owner change names Toolcrab's own clipboard owner window `own` (0: none yet).
pub fn is_own_owner(owner: u32, own: u32) -> bool {
    own != 0 && owner == own
}

/// Whether the CLIPBOARD owned by `owner` holds nothing: no owner, or Toolcrab's window `own`
/// with an empty offer (`own_empty`), as a `clear` leaves it.
pub fn holds_nothing(owner: u32, own: u32, own_empty: bool) -> bool {
    owner == 0 || (own_empty && is_own_owner(owner, own))
}

/// Whether a `SelectionClear` stamped `clear` is about an ownership taken before Toolcrab's
/// claim at `claimed`, so the claim still stands. X server times wrap after 49 days.
pub fn clear_is_stale(clear: u32, claimed: u32) -> bool {
    clear.wrapping_sub(claimed) >= 1 << 31
}

/// Whether a `SelectionClear` stamped `clear` ends Toolcrab's claim at `claimed` of window `own`.
/// At an equal time the order is unknown, so `owner` (asked only for a clear not stale) decides.
pub fn clear_drops_offer(clear: u32, claimed: u32, own: u32, owner: impl FnOnce() -> u32) -> bool {
    !clear_is_stale(clear, claimed) && !is_own_owner(owner(), own)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AppId;
    use crate::pasteboard_kind::{RawPasteboard, ReadAs, read_as, read_offer};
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
        assert!(!burst.settled(at(1000), foreign));

        burst.owner_changed(at(0));
        burst.owner_changed(at(20));
        assert_eq!(burst.wait(at(20)), Some(Burst::QUIET));
        assert!(!burst.settled(at(100), foreign));
        assert!(!burst.settled(at(169), foreign), "one millisecond early");
        assert!(
            burst.settled(at(170), foreign),
            "quiet since the second change"
        );
        assert!(!burst.settled(at(171), foreign), "once");
        assert_eq!(burst.wait(at(171)), None);

        burst.owner_changed(at(500));
        assert!(
            burst.settled(at(10_000), foreign),
            "late polling still counts it"
        );
        assert!(!burst.settled(at(10_001), foreign));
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

    fn own_offer(content: PasteboardContent, rich: RichText, concealed: bool) -> OwnOffer {
        OwnOffer::new(&content, &rich, concealed)
    }

    fn text_offer(text: &str) -> OwnOffer {
        own_offer(
            PasteboardContent::Text(text.into()),
            RichText::default(),
            false,
        )
    }

    fn data<'a>(offer: &'a OwnOffer, target: &str) -> Option<&'a [u8]> {
        offer.served(target).map(|served| &*served.data)
    }

    fn served_targets(offer: &OwnOffer) -> Vec<&'static str> {
        offer.targets().collect()
    }

    #[test]
    fn a_plain_text_write_offers_every_text_target_and_nothing_else() {
        let offer = text_offer("caf\u{e9} \u{65e5}\u{672c}");
        assert_eq!(
            served_targets(&offer),
            [
                TARGETS,
                TIMESTAMP,
                UTF8_STRING,
                TEXT_PLAIN_UTF8,
                TEXT_PLAIN,
                STRING,
                TEXT_ANY
            ]
        );
        let utf8 = "caf\u{e9} \u{65e5}\u{672c}".as_bytes();
        for target in [UTF8_STRING, TEXT_PLAIN_UTF8, TEXT_PLAIN, TEXT_ANY] {
            assert_eq!(data(&offer, target), Some(utf8), "{target}");
        }
        assert_eq!(
            data(&offer, STRING),
            Some(b"caf\xE9 ??".as_slice()),
            "Latin-1"
        );
        assert_eq!(offer.served(TEXT_ANY).unwrap().kind, UTF8_STRING);
        assert_eq!(offer.served(STRING).unwrap().kind, STRING);
        assert_eq!(offer.served(TEXT_PLAIN_UTF8).unwrap().kind, TEXT_PLAIN_UTF8);
        assert_eq!(read_as(offer.targets(), &KINDS), ReadAs::Text);
    }

    #[test]
    fn own_text_reads_back_as_written_through_each_text_target() {
        let text = "\u{e9}t\u{e9} \u{1f980}";
        let offer = text_offer(text);
        for target in [UTF8_STRING, TEXT_PLAIN_UTF8, TEXT_PLAIN] {
            let bytes = data(&offer, target).unwrap().to_vec();
            assert_eq!(decode_text(target, bytes), text, "{target}");
        }
        let latin1 = data(&offer, STRING).unwrap().to_vec();
        assert_eq!(decode_text(STRING, latin1), "\u{e9}t\u{e9} ?");
    }

    #[test]
    fn an_empty_text_is_still_offered_as_text() {
        let offer = text_offer("");
        for target in TEXT.into_iter().chain([TEXT_ANY]) {
            assert_eq!(data(&offer, target), Some(&[][..]), "{target}");
            assert!(matches!(
                reply(Some(&offer), Some(target), 1),
                Reply::Whole(_)
            ));
        }
    }

    #[test]
    fn own_text_is_never_taken_for_mutters_put_back() {
        for offer in [
            text_offer("x"),
            own_offer(
                PasteboardContent::Text("x".into()),
                RichText::default(),
                true,
            ),
        ] {
            let targets = strings(&served_targets(&offer));
            assert!(!is_restore(&targets));
        }
    }

    #[test]
    fn formatting_is_offered_only_when_the_entry_has_it() {
        let html = b"<b>x</b>".to_vec();
        let rtf = b"{\\rtf1 x}".to_vec();
        let both = own_offer(
            PasteboardContent::Text("x".into()),
            RichText {
                rtf: Some(rtf.clone()),
                html: Some(html.clone()),
            },
            false,
        );
        assert_eq!(data(&both, HTML), Some(html.as_slice()));
        assert_eq!(data(&both, RTF[0]), Some(rtf.as_slice()));
        assert_eq!(data(&both, RTF[1]), None, "one RTF name");
        let html_only = own_offer(
            PasteboardContent::Text("x".into()),
            RichText {
                rtf: None,
                html: Some(html.clone()),
            },
            false,
        );
        assert_eq!(data(&html_only, HTML), Some(html.as_slice()));
        assert_eq!(data(&html_only, RTF[0]), None);
        let plain = text_offer("x");
        assert_eq!((data(&plain, HTML), data(&plain, RTF[0])), (None, None));
        assert_eq!(read_as(both.targets(), &KINDS), ReadAs::Text);
    }

    #[test]
    fn an_image_is_offered_as_png_only_its_formatting_ignored() {
        let png = vec![0x89, b'P', b'N', b'G', 0, 1, 2];
        let offer = own_offer(
            PasteboardContent::Image(png.clone()),
            RichText {
                rtf: Some(b"r".to_vec()),
                html: Some(b"h".to_vec()),
            },
            false,
        );
        assert_eq!(served_targets(&offer), [TARGETS, TIMESTAMP, PNG]);
        assert_eq!(data(&offer, PNG), Some(png.as_slice()));
        assert_eq!(read_as(offer.targets(), &KINDS), ReadAs::Image);
    }

    #[test]
    fn files_are_offered_as_uris_as_nautilus_copies_and_as_their_paths() {
        let paths = vec![
            PathBuf::from("/srv/My Pictures/shot 1.png"),
            PathBuf::from("/srv/caf\u{e9}/\u{65e5}\u{672c}.txt"),
            PathBuf::from("/srv/100%"),
        ];
        let offer = own_offer(
            PasteboardContent::Files(paths.clone()),
            RichText::default(),
            false,
        );
        let uris = "file:///srv/My%20Pictures/shot%201.png\r\n\
                    file:///srv/caf%C3%A9/%E6%97%A5%E6%9C%AC.txt\r\n\
                    file:///srv/100%25";
        assert_eq!(data(&offer, URI_LIST), Some(uris.as_bytes()));
        let gnome = format!("copy\n{}", uris.replace("\r\n", "\n"));
        assert_eq!(data(&offer, GNOME_FILES), Some(gnome.as_bytes()));
        let names = "/srv/My Pictures/shot 1.png\n/srv/caf\u{e9}/\u{65e5}\u{672c}.txt\n/srv/100%";
        assert_eq!(data(&offer, UTF8_STRING), Some(names.as_bytes()));
        for kind in [URI_LIST, GNOME_FILES] {
            let bytes = data(&offer, kind).unwrap();
            assert_eq!(file_paths(kind, bytes), Some(paths.clone()), "{kind}");
        }
        assert_eq!(read_as(offer.targets(), &KINDS), ReadAs::Files);
    }

    #[test]
    fn one_file_has_no_line_break() {
        let offer = own_offer(
            PasteboardContent::Files(vec![PathBuf::from("/a")]),
            RichText::default(),
            false,
        );
        assert_eq!(data(&offer, URI_LIST), Some(b"file:///a".as_slice()));
        assert_eq!(
            data(&offer, GNOME_FILES),
            Some(b"copy\nfile:///a".as_slice())
        );
        assert_eq!(data(&offer, TEXT_PLAIN), Some(b"/a".as_slice()));
    }

    #[test]
    fn a_concealed_write_carries_the_password_manager_marker() {
        for content in [
            PasteboardContent::Text("hunter2".into()),
            PasteboardContent::Image(vec![1]),
            PasteboardContent::Files(vec![PathBuf::from("/a")]),
        ] {
            let concealed = own_offer(content.clone(), RichText::default(), true);
            assert_eq!(
                data(&concealed, PASSWORD_HINT),
                Some(PASSWORD_HINT_VALUE),
                "{content:?}"
            );
            assert_eq!(served_targets(&concealed).last(), Some(&PASSWORD_HINT));
            assert!(marker(concealed.targets(), &KINDS).is_some());
            let open = own_offer(content.clone(), RichText::default(), false);
            assert_eq!(data(&open, PASSWORD_HINT), None, "{content:?}");
            assert!(marker(open.targets(), &KINDS).is_none());
        }
    }

    #[test]
    fn every_target_and_reply_type_an_offer_names_is_interned() {
        let offers = [
            own_offer(
                PasteboardContent::Text("x".into()),
                RichText {
                    rtf: Some(vec![1]),
                    html: Some(vec![2]),
                },
                true,
            ),
            own_offer(PasteboardContent::Image(vec![1]), RichText::default(), true),
            own_offer(
                PasteboardContent::Files(vec![PathBuf::from("/a")]),
                RichText::default(),
                true,
            ),
        ];
        for offer in &offers {
            for served in &offer.served {
                assert!(OWN_TARGETS.contains(&served.target), "{}", served.target);
                assert!(OWN_TARGETS.contains(&served.kind), "{}", served.kind);
            }
        }
    }

    #[test]
    fn requests_are_answered_whole_up_to_one_chunk_and_incrementally_past_it() {
        let chunk = 4;
        for (text, incremental) in [
            ("", false),
            ("abc", false),
            ("abcd", false),
            ("abcde", true),
        ] {
            let offer = text_offer(text);
            let answer = reply(Some(&offer), Some(UTF8_STRING), chunk);
            let served = offer.served(UTF8_STRING).unwrap();
            let expected = if incremental {
                Reply::Incremental(served)
            } else {
                Reply::Whole(served)
            };
            assert_eq!(answer, expected, "{} bytes", text.len());
        }
    }

    #[test]
    fn unknown_targets_and_requests_without_an_offer_are_refused() {
        let offer = text_offer("x");
        assert_eq!(reply(Some(&offer), Some(TARGETS), 1), Reply::Targets);
        assert_eq!(reply(Some(&offer), Some(TIMESTAMP), 1), Reply::Timestamp);
        for target in [
            Some(PNG),
            Some(HTML),
            Some("MULTIPLE"),
            Some("image/jpeg"),
            None,
        ] {
            assert_eq!(reply(Some(&offer), target, 1), Reply::Refuse, "{target:?}");
        }
        for target in [TARGETS, TIMESTAMP, UTF8_STRING] {
            assert_eq!(reply(None, Some(target), 1), Reply::Refuse, "{target}");
        }
    }

    #[test]
    fn a_chunk_stays_below_the_servers_request_limit() {
        assert_eq!(incr_chunk(0), 1);
        assert_eq!(incr_chunk(REQUEST_HEADER), 1);
        assert_eq!(incr_chunk(REQUEST_HEADER + 1), 1);
        assert_eq!(incr_chunk(REQUEST_HEADER + 2), 2);
        // The core limit without BIG-REQUESTS: 65535 four-byte units.
        assert_eq!(incr_chunk(65_535 * 4), 65_535 * 4 - REQUEST_HEADER);
        assert_eq!(incr_chunk(MAX_CHUNK + REQUEST_HEADER), MAX_CHUNK);
        assert_eq!(incr_chunk(usize::MAX), MAX_CHUNK);
    }

    fn chunks(len: usize, chunk: usize) -> Vec<usize> {
        let data: Arc<[u8]> = (0..len).map(|byte| byte as u8).collect::<Vec<_>>().into();
        let mut outgoing = Outgoing::new(data.clone(), chunk, Instant::now());
        let mut sizes = Vec::new();
        let mut joined = Vec::new();
        while let Some(next) = outgoing.next(Instant::now()) {
            sizes.push(next.len());
            joined.extend_from_slice(next);
            assert!(sizes.len() <= len + 2, "the transfer ends");
        }
        assert!(outgoing.ended());
        assert_eq!(joined, *data);
        sizes
    }

    #[test]
    fn an_incremental_transfer_sends_full_chunks_then_the_rest_then_the_end() {
        assert_eq!(chunks(5, 4), [4, 1, 0], "one chunk and one byte");
        assert_eq!(chunks(8, 4), [4, 4, 0], "exactly two chunks");
        assert_eq!(chunks(9, 4), [4, 4, 1, 0]);
        assert_eq!(chunks(4, 4), [4, 0], "exactly one chunk");
        assert_eq!(chunks(0, 4), [0], "nothing but the end");
        assert_eq!(
            chunks(3, 0),
            [1, 1, 1, 0],
            "a zero chunk counts as one byte"
        );
    }

    #[test]
    fn a_silent_requestor_expires_its_transfer_and_each_chunk_restarts_the_wait() {
        let start = Instant::now();
        let mut outgoing = Outgoing::new(vec![0; 10].into(), 4, start);
        let just_before = start + INCR_SILENCE - Duration::from_millis(1);
        assert!(!outgoing.expired(just_before));
        assert!(outgoing.expired(start + INCR_SILENCE));
        assert!(!outgoing.expired(start), "a clock read before the start");
        outgoing.next(just_before);
        assert!(!outgoing.expired(start + INCR_SILENCE));
        assert!(outgoing.expired(just_before + INCR_SILENCE));
    }

    #[test]
    fn only_owner_changes_to_the_own_window_are_toolcrabs() {
        assert!(is_own_owner(0x0060_0001, 0x0060_0001));
        assert!(!is_own_owner(0x0040_0007, 0x0060_0001), "another app");
        assert!(!is_own_owner(0, 0x0060_0001), "no owner");
        assert!(!is_own_owner(0, 0), "no own window yet");
        assert!(!is_own_owner(0x0060_0001, 0));
    }

    #[test]
    fn a_burst_is_open_from_its_first_owner_change_until_it_settles_or_an_own_claim() {
        let start = Instant::now();
        let mut burst = Burst::default();
        assert!(!burst.is_open());
        burst.owner_changed(start);
        assert!(burst.is_open());
        let just_before = start + Burst::QUIET - Duration::from_millis(1);
        assert!(!burst.settled(just_before, foreign));
        assert!(burst.is_open(), "still settling 1 ms before its quiet");
        assert!(burst.settled(start + Burst::QUIET, foreign));
        assert!(!burst.is_open(), "settled: counted");
        burst.owner_changed(start + Burst::QUIET * 2);
        burst.own_claim();
        assert!(!burst.is_open(), "an own claim took the clipboard");
        burst.owner_changed(start + Burst::QUIET * 3);
        assert!(!burst.settled(start + Burst::QUIET * 4, || true));
        assert!(
            !burst.is_open(),
            "overwritten by an own write: closed, not counted"
        );
    }

    #[test]
    fn an_own_claim_drops_the_open_burst_and_a_later_copy_counts_once() {
        let start = Instant::now();
        let mut burst = Burst::default();
        burst.owner_changed(start);
        burst.own_claim();
        assert_eq!(burst.wait(start), None);
        assert!(
            !burst.settled(start + Burst::QUIET * 2, foreign),
            "the overwritten copy"
        );
        burst.own_claim();
        assert!(
            !burst.settled(start + Burst::QUIET * 3, foreign),
            "an own claim alone"
        );
        let later = start + Burst::QUIET * 4;
        burst.owner_changed(later);
        assert!(!burst.settled(later, foreign));
        assert!(
            burst.settled(later + Burst::QUIET, foreign),
            "the copy after it"
        );
        assert!(!burst.settled(later + Burst::QUIET * 2, foreign), "once");
    }

    /// The owner check of `Burst::settled` when another app (or nobody) holds the clipboard.
    fn foreign() -> bool {
        false
    }

    #[test]
    fn a_quiet_burst_is_not_counted_while_an_own_write_holds_the_clipboard() {
        let start = Instant::now();
        let mut burst = Burst::default();
        burst.owner_changed(start);
        let early = burst.settled(start + Burst::QUIET - Duration::from_millis(1), || {
            panic!("asked before the quiet time")
        });
        assert!(!early);
        let asked = Cell::new(0);
        let own = || {
            asked.set(asked.get() + 1);
            true
        };
        assert!(!burst.settled(start + Burst::QUIET, own), "overwritten");
        assert_eq!(asked.get(), 1);
        assert_eq!(burst.wait(start + Burst::QUIET), None, "the burst is gone");
        assert!(!burst.settled(start + Burst::QUIET * 2, own), "not again");
        assert_eq!(asked.get(), 1, "idle never asks");

        let later = start + Burst::QUIET * 3;
        burst.owner_changed(later);
        assert!(
            burst.settled(later + Burst::QUIET, foreign),
            "a copy after it"
        );
    }

    #[test]
    fn a_clear_older_than_the_claim_leaves_the_offer() {
        assert!(clear_is_stale(99, 100));
        assert!(
            !clear_is_stale(100, 100),
            "an owner at the same time may have come later"
        );
        assert!(!clear_is_stale(101, 100));
        assert!(!clear_is_stale(5, u32::MAX - 5), "after the wrap");
        assert!(clear_is_stale(u32::MAX - 5, 5), "before the wrap");
    }

    #[test]
    fn the_clipboard_holds_nothing_without_an_owner_or_with_toolcrabs_empty_offer() {
        const OWN: u32 = 0x0060_0001;
        const OTHER: u32 = 0x0040_0007;
        assert!(holds_nothing(0, OWN, false), "no owner");
        assert!(
            holds_nothing(0, 0, false),
            "no owner, no window of ours yet"
        );
        assert!(holds_nothing(OWN, OWN, true), "cleared by Toolcrab");
        assert!(!holds_nothing(OWN, OWN, false), "Toolcrab's own copy");
        assert!(
            !holds_nothing(OTHER, OWN, true),
            "another app copied since the clear"
        );
        assert!(!holds_nothing(OTHER, 0, true), "no window of ours");
        assert!(OwnOffer::default().is_empty());
        for concealed in [false, true] {
            let offer = own_offer(
                PasteboardContent::Text(String::new()),
                RichText::default(),
                concealed,
            );
            assert!(
                !offer.is_empty(),
                "empty text is still text, concealed {concealed}"
            );
        }
    }

    #[test]
    fn a_clear_drops_the_offer_only_when_another_window_owns_the_clipboard() {
        const OWN: u32 = 0x0060_0001;
        const OTHER: u32 = 0x0040_0007;
        let unasked = || -> u32 { panic!("a stale clear needs no owner") };
        assert!(!clear_drops_offer(99, 100, OWN, unasked), "stale");
        assert!(
            !clear_drops_offer(u32::MAX - 5, 5, OWN, unasked),
            "stale over the wrap"
        );
        assert!(
            !clear_drops_offer(100, 100, OWN, || OWN),
            "same time, still ours"
        );
        assert!(
            clear_drops_offer(100, 100, OWN, || OTHER),
            "same time, taken"
        );
        assert!(clear_drops_offer(101, 100, OWN, || OTHER));
        assert!(
            clear_drops_offer(101, 100, OWN, || 0),
            "the owner went away"
        );
        assert!(
            !clear_drops_offer(101, 100, OWN, || OWN),
            "taken back since"
        );
    }

    /// Asks of `await_release` over `masks` (the last repeated), with the asks and the time
    /// paused in all.
    fn release(masks: &[Option<u16>]) -> (bool, usize, Duration) {
        let asks = Cell::new(0);
        let mut paused = Duration::ZERO;
        let released = await_release(
            || {
                let at = asks.replace(asks.get() + 1);
                masks[at.min(masks.len() - 1)]
            },
            |pause| paused += pause,
        );
        (released, asks.get(), paused)
    }

    #[test]
    fn a_released_pointer_ends_the_wait_at_once() {
        assert_eq!(release(&[Some(0)]), (true, 1, Duration::ZERO));
        let shift_and_num_lock = 0x0011;
        assert_eq!(
            release(&[Some(shift_and_num_lock)]),
            (true, 1, Duration::ZERO),
            "keys are no buttons"
        );
    }

    #[test]
    fn every_button_held_is_waited_for_until_it_comes_up() {
        for button in 0..5 {
            let held = Some(0x0100 << button);
            assert_eq!(
                release(&[held, held, Some(0)]),
                (true, 3, BUTTON_POLL * 2),
                "button {}",
                button + 1
            );
        }
        let button_and_shift = Some(0x0101);
        assert!(release(&[button_and_shift, Some(0x0001)]).0);
    }

    #[test]
    fn a_button_held_past_the_cap_gives_up() {
        let held = Some(0x0100);
        let polls = (MAX_BUTTON_WAIT.as_millis() / BUTTON_POLL.as_millis()) as usize;
        assert_eq!(release(&[held]), (false, polls + 1, MAX_BUTTON_WAIT));
        let mut last_ask = vec![held; polls];
        last_ask.push(Some(0));
        assert_eq!(
            release(&last_ask),
            (true, polls + 1, MAX_BUTTON_WAIT),
            "released at the cap"
        );
        let mut too_late = vec![held; polls + 1];
        too_late.push(Some(0));
        assert_eq!(
            release(&too_late),
            (false, polls + 1, MAX_BUTTON_WAIT),
            "never asked again"
        );
    }

    #[test]
    fn a_failed_ask_ends_the_wait_unreleased() {
        assert_eq!(release(&[None]), (false, 1, Duration::ZERO));
        assert_eq!(
            release(&[Some(0x0100), None, Some(0)]),
            (false, 2, BUTTON_POLL)
        );
    }

    #[test]
    fn a_selection_burst_settles_after_its_own_quiet() {
        let start = Instant::now();
        let mut burst = Burst::new(Burst::SELECTION_QUIET);
        burst.owner_changed(start);
        let quiet = Burst::SELECTION_QUIET;
        assert!(!burst.settled(start + quiet - Duration::from_millis(1), foreign));
        assert!(burst.settled(start + quiet, foreign));
        assert!(!burst.settled(start + quiet * 2, foreign), "once");
        assert!(Burst::SELECTION_QUIET > Burst::QUIET);
    }
}
