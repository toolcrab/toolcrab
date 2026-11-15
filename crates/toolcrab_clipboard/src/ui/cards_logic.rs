//! The island's clipboard cards: what a card shows, image fitting, the hover preview, the
//! horizontal scrolling and the sizes. Pure logic, no GPUI.

use std::time::{Duration, Instant};

use toolcrab_ui::tokens;

use crate::service::{Entry, EntryKind};

/// Resting on an image card this long shows the large preview.
pub const PREVIEW_DELAY: Duration = Duration::from_millis(600);
/// The clipboard island's width: three full cards and a hint of the fourth.
pub const ISLAND_WIDTH: f32 = 560.0;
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

/// The card content of `entry`.
pub fn card_content(entry: &Entry) -> CardContent {
    match &entry.kind {
        EntryKind::Text { text } => {
            let (lines, more) = card_lines(text, tokens::CARD_TEXT_LINES);
            CardContent::Text { lines, more }
        }
        EntryKind::Link { url } => CardContent::Text {
            lines: vec![url.clone()],
            more: false,
        },
        EntryKind::Image { width, height, .. } => CardContent::Image {
            size: width.zip(*height),
        },
        EntryKind::Files { paths } => {
            let names: Vec<String> = paths
                .iter()
                .map(|path| {
                    path.file_name().map_or_else(
                        || path.display().to_string(),
                        |name| name.to_string_lossy().into_owned(),
                    )
                })
                .collect();
            let more = names.len() > tokens::CARD_TEXT_LINES;
            CardContent::Files {
                names: names.into_iter().take(tokens::CARD_TEXT_LINES).collect(),
                more,
            }
        }
    }
}

/// The first `max` lines of `text` with tabs as spaces and trailing spaces removed (leading
/// spaces stay, for code), and whether more followed. Leading and trailing blank lines are
/// skipped.
pub fn card_lines(text: &str, max: usize) -> (Vec<String>, bool) {
    let lines: Vec<String> = text
        .trim_matches(|c| c == '\n' || c == '\r')
        .lines()
        .map(|line| line.replace('\t', TAB).trim_end().to_string())
        .collect();
    let more = lines.len() > max;
    (lines.into_iter().take(max).collect(), more)
}

/// `1280 × 720`.
pub fn pixel_size(size: (u32, u32)) -> String {
    format!("{} × {}", size.0, size.1)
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
/// `PREVIEW_DELAY`; it goes when the pointer leaves that card.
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
                self.shown = None;
            }
            None => {
                self.resting = None;
                self.shown = None;
            }
        }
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

/// The section's height in the island: search, gap, then the cards (or the empty text), plus
/// the large preview above the cards while it shows.
pub fn island_height(preview: Option<(f32, f32)>, has_cards: bool) -> f32 {
    let row = if has_cards {
        tokens::CARD_HEIGHT
    } else {
        tokens::EMPTY_STATE_HEIGHT
    };
    let preview = preview.map_or(0.0, |(_, height)| height + tokens::GAP);
    tokens::SEARCH_HEIGHT + tokens::GAP + preview + row
}

/// `entries` with pinned ones first, each group in its order.
pub fn pinned_first(mut entries: Vec<Entry>) -> Vec<Entry> {
    entries.sort_by_key(|entry| !entry.pinned);
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn entry(id: &str, kind: EntryKind, pinned: bool) -> Entry {
        Entry {
            id: id.into(),
            kind,
            created_at: 0,
            pinned,
            source_app: None,
        }
    }

    fn text(id: &str, text: &str) -> Entry {
        entry(id, EntryKind::Text { text: text.into() }, false)
    }

    #[test]
    fn each_kind_gets_its_card_content() {
        assert_eq!(
            card_content(&text("1", "hello")),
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
            matches!(card_content(&link), CardContent::Text { lines, .. } if lines == ["https://example.com"])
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
            card_content(&image),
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
            card_content(&unknown),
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
            card_content(&files),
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
    fn many_files_are_cut_with_a_hint() {
        let paths = (0..9).map(|n| PathBuf::from(format!("/f{n}"))).collect();
        let CardContent::Files { names, more } =
            card_content(&entry("f", EntryKind::Files { paths }, false))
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
    fn moving_to_another_card_restarts_the_wait() {
        let mut timer = PreviewTimer::default();
        let start = Instant::now();
        timer.hover(Some("a"), start);
        timer.tick(start + PREVIEW_DELAY);
        timer.hover(Some("b"), start + PREVIEW_DELAY);
        assert_eq!(timer.shown(), None);
        assert_eq!(timer.deadline(), Some(start + PREVIEW_DELAY * 2));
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
    fn pinned_cards_come_first_in_their_order() {
        let entries = vec![
            text("a", "a"),
            entry("p1", EntryKind::Text { text: "p".into() }, true),
            text("b", "b"),
            entry("p2", EntryKind::Text { text: "p".into() }, true),
        ];
        let ids: Vec<String> = pinned_first(entries)
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        assert_eq!(ids, ["p1", "p2", "a", "b"]);
    }

    #[test]
    fn pixel_size_reads_like_the_design() {
        assert_eq!(pixel_size((1280, 720)), "1280 × 720");
    }
}
