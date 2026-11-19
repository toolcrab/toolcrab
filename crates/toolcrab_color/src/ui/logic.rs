//! What the colour section shows (in the UI language) and how tall it is. Pure, no GPUI.

use toolcrab_ui::{t, tokens};

use crate::service::color::{Levels, Rgb, contrast, levels};
use crate::service::format::Format;

/// Height of the header (pick button and swatch), of one format row, of a contrast line.
pub const HEADER_HEIGHT: f32 = 32.0;
pub const FORMAT_ROW_HEIGHT: f32 = 26.0;
pub const CONTRAST_LINE_HEIGHT: f32 = 22.0;
pub const SWATCH: f32 = 22.0;
pub const SWATCH_GAP: f32 = 6.0;
pub const HINT_HEIGHT: f32 = 16.0;

/// The colours the current one is compared with: the chosen one, else white and black.
pub fn compared_with(chosen: Option<Rgb>) -> Vec<(String, Rgb)> {
    match chosen {
        Some(color) => vec![(String::new(), color)],
        None => vec![
            (t!("color.contrast.white"), Rgb::WHITE),
            (t!("color.contrast.black"), Rgb::BLACK),
        ],
    }
}

/// A format's name in the section: the notation, with "alpha" as a word of the UI language.
pub fn format_label(format: Format) -> String {
    match format {
        Format::HexAlpha => t!("color.format.hex_alpha"),
        _ => format.label().to_string(),
    }
}

/// `4.48:1` and the passed levels, for one comparison.
pub fn contrast_text(a: Rgb, b: Rgb) -> (String, Levels) {
    let ratio = contrast(a, b);
    (toolcrab_ui::i18n::ratio(ratio), levels(ratio))
}

/// The badges of a contrast line, each with whether it passes: the WCAG level, and for large
/// text the level with "large".
pub fn badges(levels: Levels) -> [(String, bool); 4] {
    [
        ("AA".into(), levels.aa_normal),
        ("AAA".into(), levels.aaa_normal),
        (t!("color.contrast.aa_large"), levels.aa_large),
        (t!("color.contrast.aaa_large"), levels.aaa_large),
    ]
}

/// A badge's text: the name, marked when the level is not met.
pub fn badge_text(name: &str, pass: bool) -> String {
    if pass {
        name.to_string()
    } else {
        t!("color.contrast.failed", badge = name)
    }
}

/// How many swatches fit in one row of `width`.
pub fn swatches_per_row(width: f32) -> usize {
    (((width + SWATCH_GAP) / (SWATCH + SWATCH_GAP)).floor() as usize).max(1)
}

/// The section's height for what it shows now.
pub fn section_height(
    formats: usize,
    has_hint: bool,
    comparisons: usize,
    history: usize,
    width: f32,
) -> f32 {
    let gap = tokens::GAP;
    let input = tokens::SEARCH_HEIGHT + if has_hint { HINT_HEIGHT } else { 0.0 };
    let rows = formats as f32 * FORMAT_ROW_HEIGHT;
    let contrast = tokens::SEARCH_HEIGHT + comparisons as f32 * CONTRAST_LINE_HEIGHT;
    let history_rows = history.div_ceil(swatches_per_row(width));
    let grid = if history_rows == 0 {
        HINT_HEIGHT
    } else {
        history_rows as f32 * SWATCH + (history_rows - 1) as f32 * SWATCH_GAP
    };
    // Title line of the history (with "Clear"), then the grid.
    let history = tokens::FOOTER_BUTTON_HEIGHT + grid;
    HEADER_HEIGHT + gap + input + gap + rows + gap + contrast + gap + history
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_a_chosen_colour_both_white_and_black_are_compared() {
        let both = compared_with(None);
        assert_eq!(
            both,
            [
                ("White".to_string(), Rgb::WHITE),
                ("Black".to_string(), Rgb::BLACK)
            ]
        );
        assert_eq!(
            compared_with(Some(Rgb::new(1, 2, 3))),
            [(String::new(), Rgb::new(1, 2, 3))],
            "a chosen colour has no label"
        );
    }

    #[test]
    fn format_labels_keep_the_notation_and_translate_the_word() {
        assert_eq!(format_label(Format::HexAlpha), "HEX + alpha");
        for format in Format::ALL {
            assert_eq!(format_label(format), format.label(), "{format:?}");
        }
    }

    #[test]
    fn a_failed_badge_is_marked() {
        assert_eq!(badge_text("AA large", true), "AA large");
        assert_eq!(badge_text("AA large", false), "AA large ✕");
    }

    #[test]
    fn contrast_text_has_two_decimals_and_the_badges_follow_the_levels() {
        let (text, levels) = contrast_text(Rgb::BLACK, Rgb::WHITE);
        assert_eq!(text, "21.00:1");
        assert!(badges(levels).iter().all(|(_, pass)| *pass));
        let names: Vec<String> = badges(levels).into_iter().map(|(name, _)| name).collect();
        assert_eq!(names, ["AA", "AAA", "AA large", "AAA large"]);
        let (text, levels) = contrast_text(Rgb::new(119, 119, 119), Rgb::WHITE);
        assert_eq!(text, "4.48:1");
        let passed: Vec<bool> = badges(levels).into_iter().map(|(_, pass)| pass).collect();
        assert_eq!(passed, [false, false, true, false], "only AA large");
        assert_eq!(contrast_text(Rgb::WHITE, Rgb::WHITE).0, "1.00:1");
    }

    #[test]
    fn swatches_wrap_by_width() {
        assert_eq!(swatches_per_row(0.0), 1, "never zero");
        assert_eq!(swatches_per_row(SWATCH), 1);
        assert_eq!(
            swatches_per_row(2.0 * SWATCH + SWATCH_GAP),
            2,
            "exactly two"
        );
        assert_eq!(swatches_per_row(2.0 * SWATCH + SWATCH_GAP - 0.1), 1);
    }

    #[test]
    fn the_height_grows_with_rows_history_and_the_hint() {
        let base = section_height(3, false, 2, 0, 300.0);
        assert_eq!(
            section_height(4, false, 2, 0, 300.0),
            base + FORMAT_ROW_HEIGHT
        );
        assert_eq!(section_height(3, true, 2, 0, 300.0), base + HINT_HEIGHT);
        assert_eq!(
            section_height(3, false, 1, 0, 300.0),
            base - CONTRAST_LINE_HEIGHT
        );
        let per_row = swatches_per_row(300.0);
        let one_row = section_height(3, false, 2, per_row, 300.0);
        assert_eq!(one_row, base - HINT_HEIGHT + SWATCH);
        assert_eq!(
            section_height(3, false, 2, per_row + 1, 300.0),
            one_row + SWATCH + SWATCH_GAP,
            "one more wraps"
        );
    }
}
