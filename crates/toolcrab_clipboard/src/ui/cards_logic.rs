//! The island's clipboard cards: what a card shows, image fitting, the hover preview, the
//! horizontal scrolling and the sizes. Pure logic, no GPUI.

use std::ops::Range;
use std::time::{Duration, Instant};

use toolcrab_ui::{i18n, t, tokens};

use crate::commands::PREVIEW_CHARS;
use crate::service::formatting::{self, Span};
use crate::service::{Entry, EntryKind};

use super::secret_logic::shown_text;

/// Resting on an image card this long shows the large preview.
pub const PREVIEW_DELAY: Duration = Duration::from_millis(150);
/// The clipboard island's width: three full cards and a hint of the fourth.
pub const ISLAND_WIDTH: f32 = 532.0;
/// Small images are shown at most this many times their size.
pub const MAX_UPSCALE: f32 = 4.0;
/// A tab is shown as this many spaces, so indented code keeps its shape.
const TAB: &str = "    ";

/// What the preview area of a card shows.
#[derive(Debug, Clone, PartialEq)]
pub enum CardContent {
    /// The first lines of the text; `more` when some were cut.
    Text { lines: Vec<String>, more: bool },
    /// The stored image and its pixel size, when known.
    Image { size: Option<(u32, u32)> },
    /// One line per file name.
    Files { names: Vec<String>, more: bool },
}

/// The card content of `entry`; `revealed`: the window shows this likely password's text.
pub fn card_content(entry: &Entry, revealed: bool) -> CardContent {
    let shown = || shown_text(entry, revealed).unwrap_or_default();
    match &entry.kind {
        EntryKind::Text { .. } => {
            let (lines, more) = card_lines(shown(), tokens::CARD_TEXT_LINES);
            CardContent::Text { lines, more }
        }
        EntryKind::Link { .. } => CardContent::Text {
            lines: vec![shown().chars().take(PREVIEW_CHARS).collect()],
            more: false,
        },
        EntryKind::Image { width, height, .. } => CardContent::Image {
            size: width.zip(*height),
        },
        EntryKind::Files { paths } => {
            let names = paths
                .iter()
                .take(tokens::CARD_TEXT_LINES)
                .map(|path| {
                    path.file_name().map_or_else(
                        || path.display().to_string(),
                        |name| name.to_string_lossy().into_owned(),
                    )
                })
                .collect();
            CardContent::Files {
                names,
                more: paths.len() > tokens::CARD_TEXT_LINES,
            }
        }
    }
}

/// The first `max` lines of `text`, each cut to its first `PREVIEW_CHARS` characters, with tabs
/// as spaces and trailing spaces removed (leading spaces stay, for code), and whether more lines
/// followed. Leading and trailing blank lines are skipped.
pub fn card_lines(text: &str, max: usize) -> (Vec<String>, bool) {
    let (lines, more) = card_lines_styled(text, max, &[]);
    (lines.into_iter().map(|(line, _)| line).collect(), more)
}

/// Like `card_lines`, with `spans` (byte ranges over `text`) moved onto each shown line:
/// shifted by the tab expansion and cut at the removed trailing spaces.
pub fn card_lines_styled(
    text: &str,
    max: usize,
    spans: &[Span],
) -> (Vec<(String, Vec<Span>)>, bool) {
    let edge = |c: char| c == '\n' || c == '\r';
    let body = text.trim_matches(edge);
    if body.is_empty() {
        return (Vec::new(), false);
    }
    let mut offset = text.len() - text.trim_start_matches(edge).len();
    let mut lines = Vec::new();
    let mut count = 0;
    for raw in body.split('\n').take(max + 1) {
        count += 1;
        if lines.len() < max {
            let line = raw.strip_suffix('\r').unwrap_or(raw);
            // A card shows a few dozen characters: the rest of a long line is never drawn.
            let cut = (line.len() > PREVIEW_CHARS)
                .then(|| line.char_indices().nth(PREVIEW_CHARS))
                .flatten();
            let line = cut.map_or(line, |(at, _)| &line[..at]);
            // (source offset, shown offset) at every character start, and at the end.
            let mut map: Vec<(usize, usize)> = Vec::with_capacity(line.len() + 1);
            let mut shown = String::with_capacity(line.len());
            for (at, c) in line.char_indices() {
                map.push((offset + at, shown.len()));
                if c == '\t' {
                    shown.push_str(TAB);
                } else {
                    shown.push(c);
                }
            }
            map.push((offset + line.len(), shown.len()));
            shown.truncate(shown.trim_end().len());
            let lookup = |at: usize| {
                let index = map.partition_point(|(source, _)| *source < at);
                map.get(index).map_or(shown.len(), |(_, shown)| *shown)
            };
            let line_spans =
                formatting::line_spans(spans, offset..offset + line.len(), &lookup, shown.len());
            lines.push((shown, line_spans));
        }
        offset += raw.len() + 1;
    }
    (lines, count > max)
}

/// `1280 × 720`.
pub fn pixel_size(size: (u32, u32)) -> String {
    i18n::pixels(size.0, size.1)
}

/// The size to show content `width` × `height` at inside a box `box_width` × `box_height`:
/// as large as fits with its aspect ratio kept, at most `MAX_UPSCALE` times its own size.
/// `None` for an empty image or box.
pub fn fit(width: f32, height: f32, box_width: f32, box_height: f32) -> Option<(f32, f32)> {
    if !(width > 0.0 && height > 0.0 && box_width > 0.0 && box_height > 0.0) {
        return None;
    }
    let scale = (box_width / width)
        .min(box_height / height)
        .min(MAX_UPSCALE);
    Some((width * scale, height * scale))
}

/// The large preview's size for an image (the preview box when the size is unknown).
pub fn preview_size(size: Option<(u32, u32)>) -> (f32, f32) {
    size.and_then(|(width, height)| {
        fit(
            width as f32,
            height as f32,
            tokens::PREVIEW_MAX_WIDTH,
            tokens::PREVIEW_MAX_HEIGHT,
        )
    })
    .unwrap_or((tokens::PREVIEW_MAX_WIDTH, tokens::PREVIEW_MAX_HEIGHT))
}

/// When the large preview shows: after the pointer rested on one image card for
/// `PREVIEW_DELAY`. It stays while the pointer stays on that card and goes when the pointer
/// leaves the cards or moves to a card without an image. Moving to another image card while a
/// preview shows switches to it at once (the user is already looking at previews).
/// The caller reports the card under the pointer from the pointer position against the row,
/// not from element hover, and shows the preview below the row, so showing it never moves or
/// covers the card under the pointer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PreviewTimer {
    resting: Option<(String, Instant)>,
    shown: Option<String>,
}

impl PreviewTimer {
    /// The pointer is on image card `id` (or on no image card) at `now`.
    pub fn hover(&mut self, id: Option<&str>, now: Instant) {
        match id {
            Some(id)
                if self
                    .resting
                    .as_ref()
                    .is_some_and(|(resting, _)| resting == id) => {}
            Some(id) => {
                self.resting = Some((id.to_string(), now));
                if self.shown.is_some() {
                    self.shown = Some(id.to_string());
                }
            }
            None => {
                self.resting = None;
                self.shown = None;
            }
        }
    }

    /// The card under a still pointer changed because the row scrolled or its cards changed
    /// (`None`: a text card, a gap, or nothing). Unlike a pointer move, this never switches a
    /// shown preview at once: a new card waits the full delay from now, so cards passing by
    /// during a scroll do not flash; a shown preview ends when its card is no longer there.
    pub fn moved_under(&mut self, id: Option<&str>, now: Instant) {
        let same = self.resting.as_ref().map(|(resting, _)| resting.as_str()) == id;
        if same {
            return;
        }
        self.shown = None;
        self.resting = id.map(|id| (id.to_string(), now));
    }

    /// When the preview is due, if it is waiting.
    pub fn deadline(&self) -> Option<Instant> {
        match (&self.resting, &self.shown) {
            (Some((_, since)), None) => Some(*since + PREVIEW_DELAY),
            _ => None,
        }
    }

    /// Shows the preview when its time came; true when that changed what is shown.
    pub fn tick(&mut self, now: Instant) -> bool {
        match (&self.resting, &self.shown) {
            (Some((id, since)), None) if now >= *since + PREVIEW_DELAY => {
                self.shown = Some(id.clone());
                true
            }
            _ => false,
        }
    }

    pub fn shown(&self) -> Option<&str> {
        self.shown.as_deref()
    }
}

/// The scroll distance (0 = at the start) that shows card `index` whole, changing `offset`
/// as little as possible, in a viewport `viewport` wide.
pub fn scroll_to_show(index: usize, offset: f32, viewport: f32) -> f32 {
    let start = index as f32 * (tokens::CARD_WIDTH + tokens::CARD_GAP);
    let end = start + tokens::CARD_WIDTH;
    if start < offset {
        start
    } else if end > offset + viewport {
        (end - viewport).max(0.0)
    } else {
        offset
    }
}

/// Total width of `count` cards with their gaps.
pub fn row_width(count: usize) -> f32 {
    match count {
        0 => 0.0,
        count => count as f32 * tokens::CARD_WIDTH + (count - 1) as f32 * tokens::CARD_GAP,
    }
}

/// Whether there are more cards past the left and the right edge, for the edge fades.
pub fn edge_fades(offset: f32, content: f32, viewport: f32) -> (bool, bool) {
    let more_left = offset > 0.5;
    let more_right = offset + viewport < content - 0.5;
    (more_left, more_right)
}

/// The card under a point `x`, `y` of the row's visible area (its top left is 0, 0) when the
/// row is scrolled by `offset`, among `count` cards; `None` in a gap, below or past the cards.
pub fn card_at(x: f32, y: f32, offset: f32, count: usize) -> Option<usize> {
    if !(0.0..=tokens::CARD_HEIGHT).contains(&y) || x < 0.0 {
        return None;
    }
    let along = x + offset;
    let step = tokens::CARD_WIDTH + tokens::CARD_GAP;
    let index = (along / step).floor();
    if index < 0.0 {
        return None;
    }
    let index = index as usize;
    let inside = along - index as f32 * step <= tokens::CARD_WIDTH;
    (inside && index < count).then_some(index)
}

/// The card under the last known pointer position (row-local, `None` when the pointer is not
/// on the row) with the row scrolled by `offset`, among `count` cards.
pub fn card_under(pointer: Option<(f32, f32)>, offset: f32, count: usize) -> Option<usize> {
    let (x, y) = pointer?;
    card_at(x, y, offset, count)
}

/// How long a step or page of the row glides to its card.
pub const GLIDE: Duration = Duration::from_millis(180);
/// Positions closer than this to a card's edge or a row end count as on it.
const EDGE_SLACK: f32 = 0.5;

/// The farthest scroll distance of `count` cards in a viewport `viewport` wide.
pub fn max_scroll(count: usize, viewport: f32) -> f32 {
    (row_width(count) - viewport).max(0.0)
}

/// The cards one wheel notch moves by: one against the sign of its delta (as GPUI scrolls a
/// row: the horizontal part, else the vertical one), 0 for no movement.
pub fn notch_step(dx: f32, dy: f32) -> isize {
    let delta = if dx != 0.0 { dx } else { dy };
    if delta > 0.0 {
        -1
    } else if delta < 0.0 {
        1
    } else {
        0
    }
}

/// The scroll distance `steps` cards from `position` (negative: towards the start), on a
/// card's leading edge (a position inside a card counts its partly hidden edge as the first
/// step), clamped to the row's ends; a `position` past the end of a shrunk row starts at it.
pub fn step_target(position: f32, steps: isize, count: usize, viewport: f32) -> f32 {
    let max = max_scroll(count, viewport);
    let step = tokens::CARD_WIDTH + tokens::CARD_GAP;
    let at = position.clamp(0.0, max) / step;
    let slack = EDGE_SLACK / step;
    let index = match steps.signum() {
        1 => (at + slack).floor() + steps as f32,
        -1 => (at - slack).ceil() + steps as f32,
        _ => at,
    };
    (index * step).clamp(0.0, max)
}

/// The cards to build for a row of `count` cards scrolled by `offset` in a viewport `viewport`
/// wide: those reaching into the view and one more at each side; the rest stay unbuilt. An
/// `offset` past the row's end counts as its end, as the scroll area clamps it when laid out.
pub fn built_cards(offset: f32, viewport: f32, count: usize) -> Range<usize> {
    let step = tokens::CARD_WIDTH + tokens::CARD_GAP;
    let viewport = viewport.max(0.0);
    let offset = offset.clamp(0.0, max_scroll(count, viewport));
    let first = (offset / step).floor() as usize;
    let end = ((offset + viewport) / step).ceil() as usize;
    first.saturating_sub(1).min(count)..(end + 1).min(count)
}

/// The whole cards a viewport `viewport` wide shows, at least one: what a page button moves.
pub fn page_size(viewport: f32) -> usize {
    let step = tokens::CARD_WIDTH + tokens::CARD_GAP;
    (((viewport + tokens::CARD_GAP + EDGE_SLACK) / step).floor() as usize).max(1)
}

/// Whether the row can move towards its start and towards its end from `position`.
pub fn can_page(position: f32, count: usize, viewport: f32) -> (bool, bool) {
    let max = max_scroll(count, viewport);
    let position = position.clamp(0.0, max);
    (position > EDGE_SLACK, position < max - EDGE_SLACK)
}

/// A short eased move of the row's scroll distance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glide {
    pub from: f32,
    pub to: f32,
    pub start: Instant,
}

impl Glide {
    /// The scroll distance at `now` (ease-out cubic over `GLIDE`).
    pub fn at(&self, now: Instant) -> f32 {
        let t = (now.saturating_duration_since(self.start).as_secs_f32() / GLIDE.as_secs_f32())
            .clamp(0.0, 1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        self.from + (self.to - self.from) * eased
    }

    pub fn done(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.start) >= GLIDE
    }
}

/// What the Open button does for an entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenTarget {
    /// Open one file in its default app (an image entry's stored PNG, or the one copied file).
    Open(std::path::PathBuf),
    /// Show several copied files in the file manager.
    Reveal(Vec<std::path::PathBuf>),
}

/// The Open action of `entry` (`image_path` is its stored PNG); `None` for text and links,
/// for an image without a stored file, and where this OS opens no files.
pub fn open_target(entry: &Entry, image_path: Option<std::path::PathBuf>) -> Option<OpenTarget> {
    open_target_where(toolcrab_platform::REVEALS_FILES, entry, image_path)
}

/// `open_target` on an OS that opens and shows files (`opens`) or not.
fn open_target_where(
    opens: bool,
    entry: &Entry,
    image_path: Option<std::path::PathBuf>,
) -> Option<OpenTarget> {
    if !opens {
        return None;
    }
    match &entry.kind {
        EntryKind::Text { .. } | EntryKind::Link { .. } => None,
        EntryKind::Image { .. } => image_path.map(OpenTarget::Open),
        EntryKind::Files { paths } => match paths.as_slice() {
            [] => None,
            [one] => Some(OpenTarget::Open(one.clone())),
            many => Some(OpenTarget::Reveal(many.to_vec())),
        },
    }
}

/// True when the files the target points at are gone (all of them, for a reveal).
pub fn target_missing(target: &OpenTarget, exists: impl Fn(&std::path::Path) -> bool) -> bool {
    match target {
        OpenTarget::Open(path) => !exists(path),
        OpenTarget::Reveal(paths) => !paths.iter().any(|path| exists(path)),
    }
}

/// An answer of [`FileChecks`] older than this is looked at again when its file is drawn.
pub const FILE_CHECK_FRESH: Duration = Duration::from_secs(5);

/// Whether files are there, as far as looked: a draw reads only what is known (a hung network
/// mount must not freeze it), and looks happen off the main thread.
#[derive(Debug, Default)]
pub struct FileChecks {
    /// The last answer per file and when it came.
    known: std::collections::HashMap<std::path::PathBuf, (bool, Instant)>,
    asked: std::collections::BTreeSet<std::path::PathBuf>,
}

impl FileChecks {
    /// Whether `target` is missing as far as known; a file not looked at yet counts as there.
    /// An old answer holds until the new one comes.
    pub fn missing(&self, target: &OpenTarget) -> bool {
        target_missing(target, |path| {
            self.known.get(path).is_none_or(|&(exists, _)| exists)
        })
    }

    /// Marks `path` as being looked at; false when it is being looked at already or its answer
    /// is at most [`FILE_CHECK_FRESH`] old at `now`.
    pub fn ask(&mut self, path: &std::path::Path, now: Instant) -> bool {
        let fresh = self
            .known
            .get(path)
            .is_some_and(|&(_, at)| now.saturating_duration_since(at) <= FILE_CHECK_FRESH);
        !fresh && self.asked.insert(path.to_path_buf())
    }

    /// The files of `target` to look at at `now`, marked as being looked at.
    pub fn to_look_at(&mut self, target: &OpenTarget, now: Instant) -> Vec<std::path::PathBuf> {
        let paths = match target {
            OpenTarget::Open(path) => std::slice::from_ref(path),
            OpenTarget::Reveal(paths) => paths.as_slice(),
        };
        paths
            .iter()
            .filter(|path| self.ask(path, now))
            .cloned()
            .collect()
    }

    /// What a look found, at `now`; whether it differs from the answer before (a first answer
    /// does). Only then is a redraw due: one for an unchanged answer would start the looks of
    /// other stale files, and two slow ones would keep each other going.
    pub fn found(&mut self, path: std::path::PathBuf, exists: bool, now: Instant) -> bool {
        self.asked.remove(&path);
        self.known
            .insert(path, (exists, now))
            .is_none_or(|(was, _)| was != exists)
    }
}

/// File previews are made at this size (points; the large preview's box) and shown fitted in
/// the card too, so one preview serves both.
pub const THUMBNAIL_WIDTH: f32 = tokens::PREVIEW_MAX_WIDTH;
pub const THUMBNAIL_HEIGHT: f32 = tokens::PREVIEW_MAX_HEIGHT;
/// At most this many file previews are kept per opening of the island.
pub const THUMBNAIL_CAP: usize = 64;

/// The file a file entry's preview shows (its first file) and how many more files it holds.
pub fn thumbnail_file(entry: &Entry) -> Option<(std::path::PathBuf, usize)> {
    match &entry.kind {
        EntryKind::Files { paths } => paths.first().map(|first| (first.clone(), paths.len() - 1)),
        _ => None,
    }
}

/// The "+N" badge for the files beyond the first.
pub fn badge(extra: usize) -> Option<String> {
    (extra > 0).then(|| {
        t!(
            "clipboard.card.more_files",
            extra = i18n::count(extra as u64)
        )
    })
}

/// What identifies one generated file preview: the file and its modification time (a changed
/// file gets a new preview).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ThumbnailKey {
    pub path: std::path::PathBuf,
    pub modified: Option<u64>,
}

/// The preview key of the file at `path` from its `metadata`; `None` when it is gone.
pub fn file_key(
    path: std::path::PathBuf,
    metadata: Option<std::fs::Metadata>,
) -> Option<ThumbnailKey> {
    let modified = metadata?
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|age| age.as_secs());
    Some(ThumbnailKey { path, modified })
}

/// Where a file card's preview stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilePreview {
    /// The file is gone: the "missing" placeholder.
    Missing,
    /// Quick Look is working: the file names meanwhile.
    Loading,
    /// The preview (a thumbnail, or the type icon when Quick Look cannot render the file).
    Ready,
    /// Not even an icon came: the file names.
    Names,
}

/// The preview state of a file card from whether the file exists and what the cache holds
/// (`None`: nothing asked yet, `Some(true)`: a preview, `Some(false)`: it failed).
pub fn file_preview(exists: bool, cached: Option<Option<bool>>) -> FilePreview {
    match (exists, cached) {
        (false, _) => FilePreview::Missing,
        (true, None | Some(None)) => FilePreview::Loading,
        (true, Some(Some(true))) => FilePreview::Ready,
        (true, Some(Some(false))) => FilePreview::Names,
    }
}

/// Space between a card's preview area and the picture in it.
pub const PREVIEW_INSET: f32 = 4.0;

/// The box a card's picture (image or file preview) is fitted into: the card without its
/// border, the hint line, the bar and the inset.
pub fn card_picture_box() -> (f32, f32) {
    let border = 2.0;
    (
        tokens::CARD_WIDTH - border - 2.0 * PREVIEW_INSET,
        tokens::CARD_HEIGHT
            - border
            - tokens::CARD_HINT_HEIGHT
            - tokens::CARD_BAR_HEIGHT
            - 2.0 * PREVIEW_INSET,
    )
}

/// The size a picture of `size` pixels is drawn at in a card (fitted, aspect kept); `None`
/// when its size is unknown.
pub fn card_picture_size(size: Option<(u32, u32)>) -> Option<(f32, f32)> {
    let (width, height) = size?;
    let (box_width, box_height) = card_picture_box();
    fit(width as f32, height as f32, box_width, box_height)
}

/// The pixel size of a PNG from its header; `None` for anything that is not a PNG.
pub fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if bytes.len() < 24 || bytes[..8] != SIGNATURE || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    (width > 0 && height > 0).then_some((width, height))
}

/// The card's dim hint of what a click does (the same rule as the popover's row tooltip).
pub fn click_hint(paste: bool) -> String {
    if paste {
        t!("clipboard.card.click_paste")
    } else {
        t!("clipboard.card.click_copy")
    }
}

/// The Open button's tooltip; `missing`: the file is gone.
pub fn open_tooltip(missing: bool) -> String {
    if missing {
        t!("clipboard.entry.open_missing")
    } else {
        t!("clipboard.entry.open")
    }
}

/// The section's height in the island: search, gap, the cards (or the empty text), and the
/// large preview below the cards while it shows.
pub fn island_height(preview: Option<(f32, f32)>, has_cards: bool) -> f32 {
    let row = if has_cards {
        tokens::CARD_HEIGHT
    } else {
        tokens::EMPTY_STATE_HEIGHT
    };
    let preview = preview.map_or(0.0, |(_, height)| tokens::GAP + height);
    tokens::SEARCH_HEIGHT + tokens::GAP + row + preview
}

/// The indexes of the `entries` that match `query`, pinned ones first, each group in its order:
/// the cards, left to right.
pub fn shown_cards(entries: &[Entry], query: &str) -> Vec<usize> {
    let mut shown = super::shown_entries(entries, query);
    shown.sort_by_key(|&index| !entries[index].pinned);
    shown
}

/// True when some index in `shown` is past the end of a list of `len` entries.
pub fn has_stale_index(shown: &[usize], len: usize) -> bool {
    shown.iter().any(|&index| index >= len)
}

const BAR_WIDTHS: [f32; 4] = [0.92, 0.7, 0.84, 0.56];

/// The bars privacy mode draws in place of a hidden text, link or file names, as fractions
/// of the line's width: `lines` bars (one for a link), none for an image, whatever the
/// content, so neither its length nor its line or file count shows.
pub fn placeholder_bars(kind: &EntryKind, lines: usize) -> Vec<f32> {
    let count = match kind {
        EntryKind::Image { .. } => 0,
        EntryKind::Link { .. } => lines.min(1),
        EntryKind::Text { .. } | EntryKind::Files { .. } => lines,
    };
    BAR_WIDTHS.iter().copied().cycle().take(count).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn a_file_key_holds_the_modification_time_and_a_gone_file_has_none() {
        let dir = std::env::temp_dir().join(format!("toolcrab-file-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, "a").unwrap();
        let file_key = |path: PathBuf| file_key(path.clone(), std::fs::metadata(path).ok());
        let key = file_key(file.clone()).expect("the file is there");
        assert_eq!(key.path, file);
        assert!(key.modified.is_some_and(|secs| secs > 0));
        // A folder is a file entry too.
        assert_eq!(file_key(dir.clone()).map(|key| key.path), Some(dir.clone()));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(file_key(file), None);
        assert_eq!(file_key(PathBuf::new()), None);
    }

    #[test]
    fn placeholder_bars_depend_on_the_kind_and_the_room_never_on_the_content() {
        let texts = [
            "",
            "a",
            "one\ntwo\nthree",
            &"long ".repeat(500),
            &"x\n".repeat(40),
        ];
        let card = placeholder_bars(
            &EntryKind::Text {
                text: String::new(),
            },
            tokens::CARD_TEXT_LINES,
        );
        assert_eq!(card.len(), tokens::CARD_TEXT_LINES);
        for text in texts {
            let kind = EntryKind::Text { text: text.into() };
            assert_eq!(
                placeholder_bars(&kind, tokens::CARD_TEXT_LINES),
                card,
                "{text:?}"
            );
            assert_eq!(placeholder_bars(&kind, 1), [BAR_WIDTHS[0]], "a row");
            let link = EntryKind::Link { url: text.into() };
            assert_eq!(
                placeholder_bars(&link, tokens::CARD_TEXT_LINES),
                [BAR_WIDTHS[0]]
            );
        }
        for count in [0, 1, 7, 30] {
            let files = EntryKind::Files {
                paths: (0..count)
                    .map(|i| PathBuf::from(format!("/f{i}")))
                    .collect(),
            };
            assert_eq!(
                placeholder_bars(&files, tokens::CARD_TEXT_LINES),
                card,
                "{count}"
            );
        }
        let image = EntryKind::Image {
            file: "a.png".into(),
            sha256: String::new(),
            width: Some(10),
            height: Some(10),
        };
        assert!(placeholder_bars(&image, tokens::CARD_TEXT_LINES).is_empty());
        let text = EntryKind::Text { text: "x".into() };
        assert!(placeholder_bars(&text, 0).is_empty(), "no room");
        assert!(placeholder_bars(&EntryKind::Link { url: "x".into() }, 0).is_empty());
        assert!(card.iter().all(|width| *width > 0.0 && *width <= 1.0));
        assert_eq!(card[4], card[0], "the widths repeat past four lines");
    }

    fn entry(id: &str, kind: EntryKind, pinned: bool) -> Entry {
        Entry {
            id: id.into(),
            kind,
            created_at: 0,
            pinned,
            source_app: None,
            rich: None,
            secret: None,
            origin: None,
        }
    }

    fn text(id: &str, text: &str) -> Entry {
        entry(id, EntryKind::Text { text: text.into() }, false)
    }

    #[test]
    fn each_kind_gets_its_card_content() {
        assert_eq!(
            card_content(&text("1", "hello"), false),
            CardContent::Text {
                lines: vec!["hello".into()],
                more: false
            }
        );
        let link = entry(
            "2",
            EntryKind::Link {
                url: "https://example.com".into(),
            },
            false,
        );
        assert!(
            matches!(card_content(&link, false), CardContent::Text { lines, .. } if lines == ["https://example.com"])
        );
        let image = entry(
            "3",
            EntryKind::Image {
                file: "a.png".into(),
                sha256: "x".into(),
                width: Some(1280),
                height: Some(720),
            },
            false,
        );
        assert_eq!(
            card_content(&image, false),
            CardContent::Image {
                size: Some((1280, 720))
            }
        );
        let unknown = entry(
            "4",
            EntryKind::Image {
                file: "a.png".into(),
                sha256: "x".into(),
                width: Some(10),
                height: None,
            },
            false,
        );
        assert_eq!(
            card_content(&unknown, false),
            CardContent::Image { size: None },
            "half a size is no size"
        );
        let files = entry(
            "5",
            EntryKind::Files {
                paths: vec![PathBuf::from("/tmp/a.txt"), PathBuf::from("/")],
            },
            false,
        );
        assert_eq!(
            card_content(&files, false),
            CardContent::Files {
                names: vec!["a.txt".into(), "/".into()],
                more: false
            }
        );
    }

    #[test]
    fn text_is_clipped_to_its_lines_keeping_indentation() {
        let code = "fn main() {\n\tlet x = 1;   \n    x\n}";
        let (lines, more) = card_lines(code, 7);
        assert_eq!(lines, ["fn main() {", "    let x = 1;", "    x", "}"]);
        assert!(!more);
        let long: String = (1..=9).map(|n| format!("line {n}\n")).collect();
        let (lines, more) = card_lines(&long, 7);
        assert_eq!(lines.len(), 7);
        assert_eq!(lines[6], "line 7");
        assert!(more);
        let (exact, more) = card_lines("1\n2\n3", 3);
        assert_eq!((exact.len(), more), (3, false), "exactly at the limit");
        assert_eq!(
            card_lines("\n\nmiddle\n\n", 7).0,
            ["middle"],
            "blank edges skipped"
        );
        assert_eq!(card_lines("", 7), (Vec::<String>::new(), false));
    }

    #[test]
    fn styled_lines_show_exactly_the_plain_lines() {
        for text in [
            "fn main() {\n\tlet x = 1;   \n    x\n}",
            "\r\n\r\na\r\nb\t\tc\r\n",
            "\n\nmiddle\n\n",
            "",
            "one",
            "Привет\t👋  \n\nмир",
        ] {
            let (styled, more) = card_lines_styled(text, 3, &[]);
            let plain: Vec<String> = styled
                .into_iter()
                .map(|(line, spans)| {
                    assert!(spans.is_empty());
                    line
                })
                .collect();
            let expected: Vec<String> = text
                .trim_matches(|c| c == '\n' || c == '\r')
                .lines()
                .map(|line| line.replace('\t', TAB).trim_end().to_string())
                .collect();
            assert_eq!(more, expected.len() > 3, "{text:?}");
            assert_eq!(
                plain,
                expected.into_iter().take(3).collect::<Vec<_>>(),
                "{text:?}"
            );
        }
    }

    fn bold(range: std::ops::Range<usize>) -> Span {
        let style = formatting::Style {
            bold: true,
            ..Default::default()
        };
        Span { range, style }
    }

    #[test]
    fn spans_follow_tabs_and_line_starts_and_stop_at_the_last_line() {
        let text = "\n\ta\tb  \nПри👋\nhidden";
        // "a", "b" with its trailing spaces, "ри👋" on line 2, all of line 3.
        let a = text.find('a').unwrap();
        let b = text.find('b').unwrap();
        let r = text.find('р').unwrap();
        let hidden = text.find("hidden").unwrap();
        let spans = [
            bold(a..a + 1),
            bold(b..b + 3),
            bold(r..r + "ри👋".len()),
            bold(hidden..text.len()),
        ];
        let (lines, more) = card_lines_styled(text, 2, &spans);
        assert!(more);
        assert_eq!(lines[0].0, "    a    b");
        assert_eq!(
            lines[0]
                .1
                .iter()
                .map(|span| &lines[0].0[span.range.clone()])
                .collect::<Vec<_>>(),
            ["a", "b"],
            "moved by the tabs, cut at the removed spaces"
        );
        assert_eq!(lines[1].0, "При👋");
        assert_eq!(
            &lines[1].0[lines[1].1[0].range.clone()],
            "ри👋",
            "emoji at the edge"
        );
        assert_eq!(lines.len(), 2, "the hidden line's span goes with it");
        let across = [bold(a..r + 2)];
        let (lines, _) = card_lines_styled(text, 7, &across);
        assert_eq!(
            &lines[0].0[lines[0].1[0].range.clone()],
            "a    b",
            "the trailing spaces are cut"
        );
        assert_eq!(
            &lines[1].0[lines[1].1[0].range.clone()],
            "Пр",
            "a span over a line break is split"
        );
    }

    #[test]
    fn a_long_line_is_cut_to_the_character_budget() {
        let shown = |line: &str| card_lines(line, 7).0.remove(0).chars().count();
        for (chars, expected) in [
            (PREVIEW_CHARS - 1, PREVIEW_CHARS - 1),
            (PREVIEW_CHARS, PREVIEW_CHARS),
            (PREVIEW_CHARS + 1, PREVIEW_CHARS),
            (1_000_000, PREVIEW_CHARS),
        ] {
            assert_eq!(shown(&"x".repeat(chars)), expected, "{chars} chars");
        }
        for wide in ["я", "👋", "é"] {
            let (lines, _) = card_lines(&wide.repeat(PREVIEW_CHARS + 3), 7);
            assert_eq!(lines, [wide.repeat(PREVIEW_CHARS)], "cut on a char edge");
        }
        let (lines, _) = card_lines(&format!("\t{}", "a".repeat(PREVIEW_CHARS)), 7);
        assert_eq!(lines, [format!("{TAB}{}", "a".repeat(PREVIEW_CHARS - 1))]);
        let (lines, _) = card_lines(&format!("{}   tail", "a".repeat(PREVIEW_CHARS - 2)), 7);
        assert_eq!(
            lines,
            ["a".repeat(PREVIEW_CHARS - 2)],
            "spaces at the cut go"
        );
    }

    #[test]
    fn spans_stay_on_their_characters_after_a_cut() {
        let first = format!("{}При", "a".repeat(PREVIEW_CHARS - 2));
        let text = format!("{first}вет\nnext");
        let at = PREVIEW_CHARS - 3;
        let next = text.find("next").unwrap();
        let spans = [
            bold(at..first.len() + 2),
            bold(first.len() + 2..first.len() + 6),
            bold(next..next + 2),
        ];
        let (lines, more) = card_lines_styled(&text, 7, &spans);
        assert!(!more);
        assert_eq!(lines[0].0, first[..first.len() - 2]);
        let cut: Vec<&str> = lines[0]
            .1
            .iter()
            .map(|span| &lines[0].0[span.range.clone()])
            .collect();
        assert_eq!(
            cut,
            ["aПр"],
            "a span over the cut is clipped, one past it goes"
        );
        assert_eq!(lines[1].0, "next");
        assert_eq!(
            &lines[1].0[lines[1].1[0].range.clone()],
            "ne",
            "the next line is not shifted by the cut"
        );
    }

    #[test]
    fn the_more_flag_at_max_lines_one_over_and_many_over() {
        let lines = |count: usize| vec!["line"; count].join("\n");
        assert_eq!(
            card_lines(&lines(7), 7),
            (vec!["line".to_string(); 7], false)
        );
        assert_eq!(
            card_lines(&lines(8), 7),
            (vec!["line".to_string(); 7], true)
        );
        assert!(card_lines(&lines(100_000), 7).1);
        assert!(!card_lines(&format!("{}\n\n\n", lines(7)), 7).1);
        assert_eq!(card_lines("a\nb", 0), (Vec::new(), true));
    }

    #[test]
    fn a_long_link_is_cut_to_the_character_budget() {
        let url = format!("https://example.com/{}", "й".repeat(PREVIEW_CHARS));
        let CardContent::Text { lines, more } = card_content(
            &entry("l", EntryKind::Link { url: url.clone() }, false),
            false,
        ) else {
            panic!()
        };
        assert!(!more);
        assert_eq!(lines, [url.chars().take(PREVIEW_CHARS).collect::<String>()]);
    }

    #[test]
    fn many_files_are_cut_with_a_hint() {
        let paths = (0..9).map(|n| PathBuf::from(format!("/f{n}"))).collect();
        let CardContent::Files { names, more } =
            card_content(&entry("f", EntryKind::Files { paths }, false), false)
        else {
            panic!()
        };
        assert_eq!((names.len(), more), (tokens::CARD_TEXT_LINES, true));
    }

    #[test]
    fn fit_keeps_the_aspect_ratio_for_wide_tall_and_tiny_images() {
        assert_eq!(
            fit(1280.0, 720.0, 420.0, 300.0),
            Some((420.0, 236.25)),
            "wide: width-bound"
        );
        assert_eq!(
            fit(600.0, 1200.0, 420.0, 300.0),
            Some((150.0, 300.0)),
            "tall: height-bound"
        );
        assert_eq!(
            fit(16.0, 16.0, 420.0, 300.0),
            Some((64.0, 64.0)),
            "tiny: at most 4×"
        );
        assert_eq!(
            fit(100.0, 75.0, 420.0, 300.0),
            Some((400.0, 300.0)),
            "small: fills up to 4×"
        );
        assert_eq!(
            fit(420.0, 300.0, 420.0, 300.0),
            Some((420.0, 300.0)),
            "exact"
        );
    }

    #[test]
    fn fit_refuses_empty_sizes() {
        assert_eq!(fit(0.0, 10.0, 420.0, 300.0), None);
        assert_eq!(fit(10.0, 0.0, 420.0, 300.0), None);
        assert_eq!(fit(10.0, 10.0, 0.0, 300.0), None);
        assert_eq!(fit(f32::NAN, 10.0, 420.0, 300.0), None);
        assert_eq!(
            preview_size(None),
            (tokens::PREVIEW_MAX_WIDTH, tokens::PREVIEW_MAX_HEIGHT)
        );
        assert_eq!(
            preview_size(Some((0, 0))),
            (tokens::PREVIEW_MAX_WIDTH, tokens::PREVIEW_MAX_HEIGHT)
        );
    }

    #[test]
    fn the_preview_shows_after_resting_and_goes_with_the_pointer() {
        let mut timer = PreviewTimer::default();
        let start = Instant::now();
        timer.hover(Some("a"), start);
        assert_eq!(timer.deadline(), Some(start + PREVIEW_DELAY));
        assert!(!timer.tick(start + PREVIEW_DELAY - Duration::from_millis(1)));
        assert_eq!(timer.shown(), None);
        assert!(timer.tick(start + PREVIEW_DELAY));
        assert_eq!(timer.shown(), Some("a"));
        assert!(!timer.tick(start + PREVIEW_DELAY * 2), "shown once");
        timer.hover(Some("a"), start + PREVIEW_DELAY * 2);
        assert_eq!(timer.shown(), Some("a"), "staying keeps it");
        timer.hover(None, start + PREVIEW_DELAY * 3);
        assert_eq!((timer.shown(), timer.deadline()), (None, None));
    }

    #[test]
    fn moving_to_another_card_before_the_preview_restarts_the_wait() {
        let mut timer = PreviewTimer::default();
        let start = Instant::now();
        timer.hover(Some("a"), start);
        let moved = start + PREVIEW_DELAY / 2;
        timer.hover(Some("b"), moved);
        assert!(
            !timer.tick(start + PREVIEW_DELAY),
            "a's time does not count for b"
        );
        assert_eq!(timer.deadline(), Some(moved + PREVIEW_DELAY));
        assert!(timer.tick(moved + PREVIEW_DELAY));
        assert_eq!(timer.shown(), Some("b"));
    }

    #[test]
    fn scrolling_shows_the_selected_card_whole_and_moves_as_little_as_possible() {
        let step = tokens::CARD_WIDTH + tokens::CARD_GAP;
        let viewport = 500.0;
        assert_eq!(
            scroll_to_show(0, 0.0, viewport),
            0.0,
            "first, already shown"
        );
        assert_eq!(scroll_to_show(1, 0.0, viewport), 0.0, "fully inside");
        let third_end = 2.0 * step + tokens::CARD_WIDTH;
        assert_eq!(
            scroll_to_show(2, 0.0, viewport),
            0.0,
            "{third_end} fits in 500"
        );
        let fourth_end = 3.0 * step + tokens::CARD_WIDTH;
        assert_eq!(
            scroll_to_show(3, 0.0, viewport),
            fourth_end - viewport,
            "brought in at the right"
        );
        assert_eq!(
            scroll_to_show(0, 300.0, viewport),
            0.0,
            "brought in at the left"
        );
        assert_eq!(
            scroll_to_show(2, 2.0 * step, viewport),
            2.0 * step,
            "exactly at the left edge"
        );
    }

    #[test]
    fn edge_fades_show_where_more_cards_are() {
        let content = row_width(6);
        assert_eq!(edge_fades(0.0, content, 500.0), (false, true));
        assert_eq!(edge_fades(content - 500.0, content, 500.0), (true, false));
        assert_eq!(edge_fades(100.0, content, 500.0), (true, true));
        assert_eq!(
            edge_fades(0.0, row_width(2), 500.0),
            (false, false),
            "all fit"
        );
        assert_eq!(row_width(0), 0.0);
        assert_eq!(row_width(1), tokens::CARD_WIDTH);
    }

    #[test]
    fn the_island_height_follows_the_cards_and_the_preview() {
        let base = tokens::SEARCH_HEIGHT + tokens::GAP;
        assert_eq!(island_height(None, true), base + tokens::CARD_HEIGHT);
        assert_eq!(
            island_height(None, false),
            base + tokens::EMPTY_STATE_HEIGHT
        );
        assert_eq!(
            island_height(Some((420.0, 236.0)), true),
            base + 236.0 + tokens::GAP + tokens::CARD_HEIGHT
        );
    }

    #[test]
    fn a_shown_preview_stays_while_the_pointer_stays() {
        // The 6c loop: shown, the pointer did not move, next tick → it must still show.
        let mut timer = PreviewTimer::default();
        let start = Instant::now();
        timer.hover(Some("a"), start);
        timer.tick(start + PREVIEW_DELAY);
        for frame in 1..=10 {
            let now = start + PREVIEW_DELAY + Duration::from_millis(8) * frame;
            timer.hover(Some("a"), now);
            timer.tick(now);
            assert_eq!(timer.shown(), Some("a"), "frame {frame}");
        }
        assert_eq!(timer.deadline(), None, "no timer restarts");
    }

    #[test]
    fn scrolling_another_image_card_under_a_still_pointer_previews_it_after_the_delay() {
        let step = tokens::CARD_WIDTH + tokens::CARD_GAP;
        let pointer = Some((20.0, 20.0));
        assert_eq!(card_under(pointer, 0.0, 5), Some(0));
        assert_eq!(
            card_under(pointer, step, 5),
            Some(1),
            "the row moved by one card"
        );
        let mut timer = PreviewTimer::default();
        let start = Instant::now();
        timer.hover(Some("a"), start);
        timer.tick(start + PREVIEW_DELAY);
        let scrolled = start + Duration::from_secs(1);
        timer.moved_under(Some("b"), scrolled);
        assert_eq!(timer.shown(), None, "a left the pointer: its preview ends");
        assert!(!timer.tick(scrolled + PREVIEW_DELAY - Duration::from_millis(1)));
        assert!(timer.tick(scrolled + PREVIEW_DELAY), "no mouse move needed");
        assert_eq!(timer.shown(), Some("b"));
    }

    #[test]
    fn cards_passing_by_during_a_scroll_do_not_flash() {
        let mut timer = PreviewTimer::default();
        let start = Instant::now();
        for (index, id) in ["a", "b", "c", "d"].into_iter().enumerate() {
            timer.moved_under(Some(id), start + Duration::from_millis(50) * index as u32);
            assert!(!timer.tick(
                start + Duration::from_millis(50) * index as u32 + Duration::from_millis(49)
            ));
        }
        let rest = start + Duration::from_millis(150);
        assert!(
            !timer.tick(rest + PREVIEW_DELAY - Duration::from_millis(1)),
            "d rests from 150 ms"
        );
        assert!(timer.tick(rest + PREVIEW_DELAY));
        assert_eq!(timer.shown(), Some("d"));
        timer.moved_under(Some("d"), rest + PREVIEW_DELAY * 2);
        assert_eq!(timer.shown(), Some("d"), "the same card stays");
    }

    #[test]
    fn scrolling_to_a_text_card_or_a_gap_ends_the_preview_and_outside_the_row_nothing_happens() {
        let mut timer = PreviewTimer::default();
        let start = Instant::now();
        timer.hover(Some("a"), start);
        timer.tick(start + PREVIEW_DELAY);
        timer.moved_under(None, start + PREVIEW_DELAY);
        assert_eq!((timer.shown(), timer.deadline()), (None, None));
        let gap_x = tokens::CARD_WIDTH + 2.0;
        assert_eq!(card_under(Some((gap_x, 20.0)), 0.0, 5), None, "a gap");
        assert_eq!(card_under(None, 300.0, 5), None, "pointer outside the row");
        let mut idle = PreviewTimer::default();
        idle.moved_under(None, start);
        assert_eq!((idle.shown(), idle.deadline()), (None, None));
    }

    #[test]
    fn moving_inside_the_same_card_does_not_restart_the_wait() {
        let mut timer = PreviewTimer::default();
        let start = Instant::now();
        timer.hover(Some("a"), start);
        for ms in [20, 60, 100, 140] {
            timer.hover(Some("a"), start + Duration::from_millis(ms));
        }
        assert_eq!(timer.deadline(), Some(start + PREVIEW_DELAY));
        assert!(!timer.tick(start + Duration::from_millis(149)));
        assert!(
            timer.tick(start + Duration::from_millis(150)),
            "150 ms after the first touch"
        );
        assert_eq!(PREVIEW_DELAY, Duration::from_millis(150));
    }

    #[test]
    fn file_entries_preview_their_first_file_with_a_badge_for_the_rest() {
        let one = entry(
            "f",
            EntryKind::Files {
                paths: vec!["/a.pdf".into()],
            },
            false,
        );
        assert_eq!(thumbnail_file(&one), Some(("/a.pdf".into(), 0)));
        let three = entry(
            "g",
            EntryKind::Files {
                paths: vec!["/a".into(), "/b".into(), "/c".into()],
            },
            false,
        );
        assert_eq!(thumbnail_file(&three), Some(("/a".into(), 2)));
        let none = entry("h", EntryKind::Files { paths: vec![] }, false);
        assert_eq!(thumbnail_file(&none), None);
        assert_eq!(
            thumbnail_file(&text("t", "x")),
            None,
            "text gets no file preview"
        );
        assert_eq!(
            thumbnail_file(&image("i")),
            None,
            "images use their stored PNG"
        );
        assert_eq!(badge(0), None);
        assert_eq!(badge(1), Some("+1".into()));
        assert_eq!(badge(12), Some("+12".into()));
    }

    #[test]
    fn a_changed_file_gets_a_new_preview_key() {
        let old = ThumbnailKey {
            path: "/a".into(),
            modified: Some(1),
        };
        let new = ThumbnailKey {
            path: "/a".into(),
            modified: Some(2),
        };
        assert_ne!(old, new);
        assert_eq!(
            old,
            ThumbnailKey {
                path: "/a".into(),
                modified: Some(1)
            }
        );
    }

    #[test]
    fn the_file_preview_state_follows_the_file_and_the_cache() {
        assert_eq!(
            file_preview(false, Some(Some(true))),
            FilePreview::Missing,
            "gone wins"
        );
        assert_eq!(file_preview(true, None), FilePreview::Loading);
        assert_eq!(file_preview(true, Some(None)), FilePreview::Loading);
        assert_eq!(file_preview(true, Some(Some(true))), FilePreview::Ready);
        assert_eq!(file_preview(true, Some(Some(false))), FilePreview::Names);
    }

    fn assert_fits(size: (f32, f32), source: (f32, f32), bounds: (f32, f32)) {
        assert!(
            size.0 <= bounds.0 + 1e-3 && size.1 <= bounds.1 + 1e-3,
            "{size:?} in {bounds:?}"
        );
        let aspect = source.0 / source.1;
        assert!(
            (size.0 / size.1 - aspect).abs() < 1e-3,
            "aspect kept: {size:?}"
        );
    }

    #[test]
    fn a_portrait_page_fits_inside_the_card_picture_box() {
        let page = (1240.0, 1754.0);
        let size = card_picture_size(Some((1240, 1754))).unwrap();
        let bounds = card_picture_box();
        assert_fits(size, page, bounds);
        assert_eq!(
            size.1, bounds.1,
            "height-bound: it fills the height, not more"
        );
        let (width, height) = preview_size(Some((1240, 1754)));
        assert_fits(
            (width, height),
            page,
            (tokens::PREVIEW_MAX_WIDTH, tokens::PREVIEW_MAX_HEIGHT),
        );
        assert_eq!(height, tokens::PREVIEW_MAX_HEIGHT);
    }

    #[test]
    fn the_card_picture_box_stays_above_the_hint_and_the_bar() {
        let (_, height) = card_picture_box();
        assert!(height + tokens::CARD_HINT_HEIGHT + tokens::CARD_BAR_HEIGHT < tokens::CARD_HEIGHT);
        let landscape = card_picture_size(Some((1920, 1080))).unwrap();
        assert_eq!(landscape.0, card_picture_box().0, "width-bound");
        assert_eq!(card_picture_size(None), None);
        assert_eq!(card_picture_size(Some((0, 10))), None);
    }

    #[test]
    fn png_size_reads_the_header_and_refuses_other_data() {
        let mut header = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
        header.extend_from_slice(b"IHDR");
        header.extend_from_slice(&640u32.to_be_bytes());
        header.extend_from_slice(&480u32.to_be_bytes());
        assert_eq!(png_size(&header), Some((640, 480)));
        assert_eq!(png_size(&header[..23]), None, "too short");
        assert_eq!(png_size(b"GIF89a....................."), None);
        let mut zero = header.clone();
        zero[16..20].copy_from_slice(&0u32.to_be_bytes());
        assert_eq!(png_size(&zero), None, "a zero size");
    }

    #[test]
    fn the_click_hint_tells_the_truth_about_pasting() {
        assert_eq!(click_hint(true), "Click to paste");
        assert_eq!(click_hint(false), "Click to copy");
    }

    #[test]
    fn another_image_card_switches_at_once_once_a_preview_shows() {
        let mut timer = PreviewTimer::default();
        let start = Instant::now();
        timer.hover(Some("a"), start);
        timer.tick(start + PREVIEW_DELAY);
        timer.hover(Some("b"), start + PREVIEW_DELAY);
        assert_eq!(timer.shown(), Some("b"));
        timer.hover(None, start + PREVIEW_DELAY);
        assert_eq!(timer.shown(), None, "a text card or a gap ends it");
    }

    #[test]
    fn card_at_finds_the_card_under_the_pointer_and_not_the_gaps() {
        let step = tokens::CARD_WIDTH + tokens::CARD_GAP;
        assert_eq!(card_at(0.0, 0.0, 0.0, 5), Some(0));
        assert_eq!(
            card_at(tokens::CARD_WIDTH, 10.0, 0.0, 5),
            Some(0),
            "right edge"
        );
        assert_eq!(
            card_at(tokens::CARD_WIDTH + 1.0, 10.0, 0.0, 5),
            None,
            "in the gap"
        );
        assert_eq!(card_at(step, 10.0, 0.0, 5), Some(1));
        assert_eq!(
            card_at(10.0, 10.0, step, 5),
            Some(1),
            "scrolled by one card"
        );
        assert_eq!(
            card_at(10.0, tokens::CARD_HEIGHT, 0.0, 5),
            Some(0),
            "bottom edge"
        );
        assert_eq!(
            card_at(10.0, tokens::CARD_HEIGHT + 1.0, 0.0, 5),
            None,
            "below the row"
        );
        assert_eq!(card_at(10.0, -1.0, 0.0, 5), None, "above the row");
        assert_eq!(card_at(-1.0, 10.0, 0.0, 5), None);
        assert_eq!(
            card_at(2.0 * step + 5.0, 10.0, 0.0, 2),
            None,
            "past the last card"
        );
        assert_eq!(card_at(10.0, 10.0, 0.0, 0), None, "no cards");
    }

    fn image(id: &str) -> Entry {
        entry(
            id,
            EntryKind::Image {
                file: "x.png".into(),
                sha256: "s".into(),
                width: Some(1),
                height: Some(1),
            },
            false,
        )
    }

    #[test]
    fn open_targets_per_entry_kind() {
        assert_eq!(open_target(&text("t", "hi"), None), None);
        let link = entry(
            "l",
            EntryKind::Link {
                url: "https://example.com".into(),
            },
            false,
        );
        assert_eq!(open_target(&link, None), None);
        let png = PathBuf::from("/data/images/x.png");
        assert_eq!(
            open_target(&image("i"), Some(png.clone())),
            Some(OpenTarget::Open(png.clone()))
        );
        assert_eq!(open_target(&image("i"), None), None, "no stored file");
        let one = entry(
            "f",
            EntryKind::Files {
                paths: vec!["/a".into()],
            },
            false,
        );
        assert_eq!(open_target(&one, None), Some(OpenTarget::Open("/a".into())));
        let two = entry(
            "g",
            EntryKind::Files {
                paths: vec!["/a".into(), "/b".into()],
            },
            false,
        );
        assert_eq!(
            open_target(&two, None),
            Some(OpenTarget::Reveal(vec!["/a".into(), "/b".into()]))
        );
        let none = entry("h", EntryKind::Files { paths: vec![] }, false);
        assert_eq!(open_target(&none, None), None);
        for (entry, image) in [(&image("i"), Some(png)), (&one, None), (&two, None)] {
            assert!(open_target_where(true, entry, image.clone()).is_some());
            assert_eq!(
                open_target_where(false, entry, image),
                None,
                "no Open where the OS opens no files"
            );
        }
    }

    #[test]
    fn open_stays_on_until_a_look_finds_the_files_gone_and_each_is_looked_at_once() {
        let now = Instant::now();
        let open = OpenTarget::Open("/a".into());
        let reveal = OpenTarget::Reveal(vec!["/a".into(), "/b".into()]);
        let mut checks = FileChecks::default();
        assert!(!checks.missing(&open), "not looked at yet");
        assert_eq!(checks.to_look_at(&open, now), [PathBuf::from("/a")]);
        assert_eq!(
            checks.to_look_at(&open, now),
            Vec::<PathBuf>::new(),
            "already asked"
        );
        assert_eq!(checks.to_look_at(&reveal, now), [PathBuf::from("/b")]);
        checks.found("/a".into(), false, now);
        assert!(checks.missing(&open));
        assert!(!checks.missing(&reveal), "/b is not known yet");
        assert!(!checks.ask(std::path::Path::new("/a"), now), "known");
        checks.found("/b".into(), false, now);
        assert!(checks.missing(&reveal), "all gone");
        checks.found("/b".into(), true, now);
        assert!(!checks.missing(&reveal), "one is enough");
        assert!(checks.to_look_at(&reveal, now).is_empty());
        let empty = OpenTarget::Reveal(Vec::new());
        assert!(checks.missing(&empty), "no file is no file there");
    }

    /// Checks that know `/a` as `exists`, answered at `at`.
    fn answered(exists: bool, at: Instant) -> FileChecks {
        let mut checks = FileChecks::default();
        assert!(checks.ask(std::path::Path::new("/a"), at));
        checks.found("/a".into(), exists, at);
        checks
    }

    #[test]
    fn a_fresh_answer_is_not_looked_at_again() {
        let at = Instant::now();
        let open = OpenTarget::Open("/a".into());
        let mut checks = answered(true, at);
        assert!(checks.to_look_at(&open, at).is_empty());
        assert!(
            checks
                .to_look_at(&open, at + FILE_CHECK_FRESH / 2)
                .is_empty()
        );
        // A clock read before the answer came (another view's) is not a stale answer.
        assert!(checks.to_look_at(&open, at - FILE_CHECK_FRESH).is_empty());
    }

    #[test]
    fn an_answer_exactly_at_the_limit_is_still_fresh() {
        let at = Instant::now();
        let mut checks = answered(true, at);
        let open = OpenTarget::Open("/a".into());
        assert!(checks.to_look_at(&open, at + FILE_CHECK_FRESH).is_empty());
        assert_eq!(
            checks.to_look_at(&open, at + FILE_CHECK_FRESH + Duration::from_nanos(1)),
            [PathBuf::from("/a")]
        );
    }

    #[test]
    fn a_stale_answer_is_looked_at_again_and_shown_until_the_new_one_comes() {
        let at = Instant::now();
        let later = at + FILE_CHECK_FRESH * 3;
        let open = OpenTarget::Open("/a".into());
        // A file deleted since.
        let mut checks = answered(true, at);
        assert_eq!(checks.to_look_at(&open, later), [PathBuf::from("/a")]);
        assert!(!checks.missing(&open), "the old answer holds meanwhile");
        checks.found("/a".into(), false, later);
        assert!(checks.missing(&open));
        // A drive plugged back.
        let mut checks = answered(false, at);
        assert_eq!(checks.to_look_at(&open, later), [PathBuf::from("/a")]);
        assert!(checks.missing(&open), "the old answer holds meanwhile");
        checks.found("/a".into(), true, later);
        assert!(!checks.missing(&open));
        assert!(checks.to_look_at(&open, later).is_empty(), "fresh again");
    }

    #[test]
    fn a_stale_answer_being_looked_at_is_not_asked_again() {
        let at = Instant::now();
        let later = at + FILE_CHECK_FRESH * 3;
        let open = OpenTarget::Open("/a".into());
        let mut checks = answered(false, at);
        assert_eq!(checks.to_look_at(&open, later), [PathBuf::from("/a")]);
        assert!(checks.to_look_at(&open, later).is_empty());
        assert!(
            checks
                .to_look_at(&open, later + FILE_CHECK_FRESH * 100)
                .is_empty(),
            "a hung look is never queued again"
        );
        assert!(checks.missing(&open));
    }

    #[test]
    fn only_a_first_or_changed_answer_asks_for_a_redraw() {
        let at = Instant::now();
        let later = at + FILE_CHECK_FRESH * 2;
        let mut checks = FileChecks::default();
        assert!(checks.ask(std::path::Path::new("/a"), at));
        assert!(checks.found("/a".into(), true, at), "the first answer");
        assert!(checks.ask(std::path::Path::new("/a"), later));
        assert!(!checks.found("/a".into(), true, later), "the same answer");
        assert!(
            checks
                .to_look_at(&OpenTarget::Open("/a".into()), later)
                .is_empty()
        );
        assert!(checks.found("/a".into(), false, later), "deleted since");
        assert!(!checks.found("/a".into(), false, later));
        assert!(checks.found("/a".into(), true, later), "plugged back");
        assert!(
            checks.found("/b".into(), false, at),
            "a first answer of another file"
        );
    }

    #[test]
    fn two_slow_looks_do_not_keep_each_other_going() {
        let slow = FILE_CHECK_FRESH + Duration::from_secs(1);
        let start = Instant::now();
        let paths = [PathBuf::from("/a"), PathBuf::from("/b")];
        let targets = paths.clone().map(OpenTarget::Open);
        let mut checks = FileChecks::default();
        let mut now = start;
        // The draw that opened the view looks at both.
        let mut running: Vec<(PathBuf, Instant)> = targets
            .iter()
            .flat_map(|target| checks.to_look_at(target, now))
            .map(|path| (path, now + slow))
            .collect();
        // The second answer comes when the first is stale already.
        running[1].1 += slow;
        let mut redraws = 0;
        while let Some(index) = (0..running.len()).min_by_key(|&i| running[i].1) {
            let (path, at) = running.remove(index);
            now = at;
            if checks.found(path, true, now) {
                redraws += 1;
                running.extend(
                    targets
                        .iter()
                        .flat_map(|target| checks.to_look_at(target, now))
                        .map(|path| (path, now + slow)),
                );
            }
            assert!(now < start + slow * 10, "looks without end");
        }
        assert_eq!(redraws, 2, "one per first answer");
    }

    #[test]
    fn a_missing_file_disables_open() {
        let open = OpenTarget::Open("/gone".into());
        assert!(target_missing(&open, |_| false));
        assert!(!target_missing(&open, |_| true));
        let reveal = OpenTarget::Reveal(vec!["/gone".into(), "/here".into()]);
        assert!(
            !target_missing(&reveal, |path| path == std::path::Path::new("/here")),
            "one is enough"
        );
        assert!(target_missing(&reveal, |_| false));
        assert_eq!(open_tooltip(false), "Open in default app");
        assert_eq!(open_tooltip(true), "The file is no longer there");
    }

    #[test]
    fn pinned_cards_come_first_in_their_order() {
        assert!(shown_cards(&[], "").is_empty());
        let entries = vec![
            text("a", "a"),
            entry("p1", EntryKind::Text { text: "p".into() }, true),
            text("b", "b"),
            entry("p2", EntryKind::Text { text: "p".into() }, true),
        ];
        assert_eq!(shown_cards(&entries, ""), [1, 3, 0, 2]);
    }

    #[test]
    fn stale_indexes_are_found() {
        assert!(!has_stale_index(&[], 0));
        assert!(!has_stale_index(&[], 3));
        assert!(!has_stale_index(&[2, 0, 1], 3));
        assert!(
            !has_stale_index(&[1, 2], 3),
            "the last index one below the length"
        );
        assert!(has_stale_index(&[0, 3], 3), "the last index at the length");
        assert!(
            has_stale_index(&[0, 7, 1], 3),
            "a stale index in the middle"
        );
        assert!(has_stale_index(&[0], 0));
    }

    #[test]
    fn shown_cards_follow_the_entries_and_the_query() {
        let ids = |entries: &[Entry], query: &str| -> Vec<String> {
            shown_cards(entries, query)
                .into_iter()
                .map(|index| entries[index].id.clone())
                .collect()
        };
        let mut entries = vec![text("1", "apple pie"), text("2", "banana")];
        assert_eq!(ids(&entries, ""), ["1", "2"]);
        // Added at the front, as a new copy is.
        entries.insert(0, text("3", "apple tart"));
        assert_eq!(ids(&entries, ""), ["3", "1", "2"]);
        assert_eq!(ids(&entries, "apple"), ["3", "1"]);
        // Pinned: it moves first, also within a query.
        entries[1].pinned = true;
        assert_eq!(ids(&entries, ""), ["1", "3", "2"]);
        assert_eq!(ids(&entries, "apple"), ["1", "3"]);
        // Removed: the indexes after it shift and still name the right entries.
        entries.remove(0);
        assert_eq!(shown_cards(&entries, ""), [0, 1]);
        assert_eq!(ids(&entries, ""), ["1", "2"]);
        // The query changes: a narrower one, one that matches nothing, none.
        assert_eq!(ids(&entries, "banana"), ["2"]);
        assert!(ids(&entries, "cherry").is_empty());
        assert_eq!(ids(&entries, "  "), ["1", "2"]);
        // The last entry removed.
        entries.clear();
        assert!(shown_cards(&entries, "apple").is_empty());
    }

    #[test]
    fn pixel_size_reads_like_the_design() {
        assert_eq!(pixel_size((1280, 720)), "1280 × 720");
    }

    #[test]
    fn a_likely_card_shows_one_masked_line_until_revealed_then_the_normal_limits() {
        let long: String = (0..20).map(|i| format!("line {i}\n")).collect();
        let mut likely = text("l", &long);
        likely.secret = Some(crate::service::SecretMark::Likely);
        assert_eq!(
            card_content(&likely, false),
            CardContent::Text {
                lines: vec![crate::commands::MASK.into()],
                more: false
            }
        );
        let CardContent::Text { lines, more } = card_content(&likely, true) else {
            panic!("not text");
        };
        assert_eq!(lines.len(), tokens::CARD_TEXT_LINES);
        assert!(more);
    }

    const STEP: f32 = tokens::CARD_WIDTH + tokens::CARD_GAP;
    /// A viewport that shows exactly `cards` whole cards and their gaps.
    fn fits(cards: f32) -> f32 {
        cards * tokens::CARD_WIDTH + (cards - 1.0) * tokens::CARD_GAP
    }

    #[test]
    fn built_cards_are_those_in_view_and_one_more_at_each_side() {
        // No cards, one card, all fit.
        assert_eq!(built_cards(0.0, ISLAND_WIDTH, 0), 0..0);
        assert_eq!(built_cards(0.0, ISLAND_WIDTH, 1), 0..1);
        assert_eq!(built_cards(0.0, fits(3.0), 3), 0..3);
        assert_eq!(built_cards(0.0, ISLAND_WIDTH, 3), 0..3);
        // At the start: the cards in view (3 whole, a hint of the 4th) and one after.
        assert_eq!(built_cards(0.0, ISLAND_WIDTH, 50), 0..5);
        // A view ending exactly on a card's leading edge does not show that card.
        assert_eq!(built_cards(0.0, 2.0 * STEP, 50), 0..3);
        // Middle, on a card edge and mid-glide between two edges.
        assert_eq!(built_cards(10.0 * STEP, fits(3.0), 50), 9..14);
        assert_eq!(built_cards(10.5 * STEP, fits(3.0), 50), 9..15);
        assert_eq!(built_cards(10.0 * STEP + 0.25, fits(3.0), 50), 9..14);
        // In the gap after card 9, card 9 is out of view but kept as the margin.
        assert_eq!(
            built_cards(9.0 * STEP + tokens::CARD_WIDTH + 1.0, fits(3.0), 50),
            8..14
        );
        // At the end: the margin is clamped; past the end (the row shrank) counts as the end.
        let end = max_scroll(50, fits(3.0));
        assert_eq!(built_cards(end, fits(3.0), 50), 46..50);
        assert_eq!(built_cards(end + 5.0 * STEP, fits(3.0), 50), 46..50);
        assert_eq!(built_cards(-STEP, fits(3.0), 50), 0..4, "before the start");
        // A strip narrower than one card: that card and its neighbours.
        assert_eq!(built_cards(0.0, tokens::CARD_WIDTH / 2.0, 50), 0..2);
        assert_eq!(
            built_cards(20.0 * STEP, tokens::CARD_WIDTH / 2.0, 50),
            19..22
        );
        assert_eq!(built_cards(0.0, 0.0, 50), 0..1);
        // Every card that reaches into the view is built, wherever the row stops.
        for count in [1, 2, 7, 50] {
            for viewport in [tokens::CARD_WIDTH / 3.0, fits(2.5), ISLAND_WIDTH] {
                for tenth in 0..=(count * 10) {
                    let offset = (tenth as f32 / 10.0 * STEP).min(max_scroll(count, viewport));
                    let built = built_cards(offset, viewport, count);
                    for card in 0..count {
                        let (start, end) =
                            (card as f32 * STEP, card as f32 * STEP + tokens::CARD_WIDTH);
                        if end > offset && start < offset + viewport {
                            assert!(
                                built.contains(&card),
                                "{card} of {count} at {offset} in {viewport}"
                            );
                        }
                    }
                    assert!(built.len() <= (viewport / STEP).ceil() as usize + 3);
                }
            }
        }
    }

    #[test]
    fn a_notch_moves_one_card_against_its_sign_whatever_its_size() {
        assert_eq!(notch_step(0.0, 3.0), -1, "wheel up: towards the start");
        assert_eq!(notch_step(0.0, -3.0), 1);
        assert_eq!(notch_step(0.0, -0.1), 1, "a small notch still steps");
        assert_eq!(notch_step(0.0, -40.0), 1, "a big notch steps once");
        assert_eq!(notch_step(-1.0, 3.0), 1, "the horizontal part wins");
        assert_eq!(notch_step(0.0, 0.0), 0);
    }

    #[test]
    fn a_step_lands_on_the_next_card_edge_from_an_aligned_and_a_mid_card_position() {
        let viewport = fits(3.0);
        assert_eq!(step_target(2.0 * STEP, 1, 10, viewport), 3.0 * STEP);
        assert_eq!(step_target(2.0 * STEP, -1, 10, viewport), STEP);
        let mid = 2.0 * STEP + 60.0;
        assert_eq!(step_target(mid, 1, 10, viewport), 3.0 * STEP);
        assert_eq!(
            step_target(mid, -1, 10, viewport),
            2.0 * STEP,
            "back to the partly hidden card's edge"
        );
        assert_eq!(
            step_target(2.0 * STEP - 0.2, 1, 10, viewport),
            3.0 * STEP,
            "a hair before an edge counts as on it"
        );
        assert_eq!(step_target(2.0 * STEP + 0.2, -1, 10, viewport), STEP);
    }

    #[test]
    fn steps_stop_at_both_ends_of_the_row() {
        let viewport = fits(2.7);
        let max = max_scroll(10, viewport);
        assert_eq!(max, row_width(10) - viewport);
        assert_eq!(step_target(0.0, -1, 10, viewport), 0.0);
        assert_eq!(step_target(30.0, -5, 10, viewport), 0.0);
        assert_eq!(step_target(max, 1, 10, viewport), max);
        assert_eq!(
            step_target(7.0 * STEP, 1, 10, viewport),
            max,
            "the next edge lies past the end"
        );
        assert_eq!(
            step_target(max, -1, 10, viewport),
            7.0 * STEP,
            "from the unaligned end back to an edge"
        );
    }

    #[test]
    fn a_burst_of_notches_moves_one_card_each() {
        let viewport = fits(3.0);
        let mut target = 0.0;
        for expected in 1..=4 {
            target = step_target(target, 1, 10, viewport);
            assert_eq!(target, expected as f32 * STEP);
        }
        let mut target = STEP * 1.5;
        for _ in 0..4 {
            target = step_target(target, -1, 10, viewport);
        }
        assert_eq!(target, 0.0, "past the start it stays there");
    }

    #[test]
    fn an_empty_row_a_single_card_and_a_row_that_fits_do_not_move() {
        let viewport = fits(3.0);
        for count in [0, 1, 3] {
            assert_eq!(max_scroll(count, viewport), 0.0, "{count} cards");
            assert_eq!(step_target(0.0, 1, count, viewport), 0.0, "{count} cards");
            assert_eq!(step_target(0.0, -3, count, viewport), 0.0, "{count} cards");
            assert_eq!(can_page(0.0, count, viewport), (false, false), "{count}");
        }
        assert_eq!(
            step_target(0.0, 1, 1, tokens::CARD_WIDTH / 2.0),
            tokens::CARD_WIDTH / 2.0,
            "a card wider than the row scrolls to its end"
        );
    }

    #[test]
    fn a_page_is_the_whole_cards_that_fit_and_at_least_one() {
        assert_eq!(page_size(0.0), 1);
        assert_eq!(page_size(tokens::CARD_WIDTH * 0.5), 1);
        assert_eq!(page_size(tokens::CARD_WIDTH), 1);
        assert_eq!(
            page_size(fits(1.0) + tokens::CARD_GAP),
            1,
            "a gap more is not a card"
        );
        assert_eq!(page_size(fits(2.0)), 2);
        assert_eq!(page_size(fits(2.7)), 2);
        assert_eq!(page_size(fits(3.0) - 0.2), 3, "rounding below a whole card");
        assert_eq!(page_size(ISLAND_WIDTH), 3);
    }

    #[test]
    fn a_page_moves_by_the_cards_shown_and_stops_at_the_end() {
        let viewport = fits(2.7);
        let page = page_size(viewport) as isize;
        assert_eq!(step_target(0.0, page, 10, viewport), 2.0 * STEP);
        assert_eq!(step_target(2.0 * STEP, -page, 10, viewport), 0.0);
        let max = max_scroll(10, viewport);
        assert_eq!(step_target(6.0 * STEP, page, 10, viewport), max);
    }

    #[test]
    fn the_page_buttons_follow_the_position() {
        let viewport = fits(3.0);
        let max = max_scroll(10, viewport);
        assert_eq!(can_page(0.0, 10, viewport), (false, true), "start");
        assert_eq!(
            can_page(0.3, 10, viewport),
            (false, true),
            "a hair from the start"
        );
        assert_eq!(can_page(2.0 * STEP, 10, viewport), (true, true), "middle");
        assert_eq!(can_page(max, 10, viewport), (true, false), "end");
        assert_eq!(can_page(max - 0.3, 10, viewport), (true, false));
        assert_eq!(
            can_page(0.0, 4, fits(4.0)),
            (false, false),
            "all fit exactly"
        );
    }

    #[test]
    fn after_the_row_shrinks_the_position_and_its_targets_are_clamped_again() {
        let viewport = fits(3.0);
        let far = 7.0 * STEP;
        assert_eq!(step_target(far, 0, 5, viewport), max_scroll(5, viewport));
        assert_eq!(step_target(far, 1, 5, viewport), max_scroll(5, viewport));
        assert_eq!(
            step_target(far, -1, 5, viewport),
            STEP,
            "one card back from the new end"
        );
        assert_eq!(step_target(far, -1, 2, viewport), 0.0, "now all fit");
        assert_eq!(can_page(far, 5, viewport), (true, false));
        assert_eq!(can_page(far, 0, viewport), (false, false), "cleared");
    }

    #[test]
    fn a_glide_eases_from_its_start_to_its_target_and_ends_on_time() {
        let start = Instant::now();
        let glide = Glide {
            from: 0.0,
            to: STEP,
            start,
        };
        assert_eq!(glide.at(start), 0.0);
        let half = glide.at(start + GLIDE / 2);
        assert!(half > STEP / 2.0 && half < STEP, "eases out: {half}");
        assert!(!glide.done(start + GLIDE / 2));
        assert_eq!(glide.at(start + GLIDE), STEP);
        assert!(glide.done(start + GLIDE));
        assert_eq!(glide.at(start + GLIDE * 3), STEP, "stays at the target");
        assert!(GLIDE <= Duration::from_millis(200));
    }
}
