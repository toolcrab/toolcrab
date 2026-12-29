//! What the colour section shows (in the UI language) and how tall it is. Pure: no window and no
//! app state.

use toolcrab_ui::{t, tokens};

use crate::service::PickState;
use crate::service::color::{Levels, Rgb, contrast, levels};
use crate::service::format::{Format, ParseError};

/// Height of the header (pick button and swatch).
pub const HEADER_HEIGHT: f32 = 32.0;
pub const FORMAT_ROW_HEIGHT: f32 = 26.0;
pub const CONTRAST_LINE_HEIGHT: f32 = 22.0;
pub const SWATCH: f32 = 22.0;
pub const SWATCH_GAP: f32 = 6.0;
pub const HINT_HEIGHT: f32 = 16.0;

/// The sentence about the last pick when it failed or could not start; the next pick ends it.
pub fn pick_failure_text(pick: &PickState) -> Option<String> {
    pick_failure_text_in(&toolcrab_ui::i18n::locale(), pick)
}

fn pick_failure_text_in(locale: &str, pick: &PickState) -> Option<String> {
    match pick {
        PickState::Failed(_, failure) => {
            Some(crate::service::failure_sentence_in(locale, failure.problem))
        }
        PickState::Idle | PickState::Picking(_) | PickState::Done(..) => None,
    }
}

/// The sentence under an input for a text [`crate::service::format::parse`] refused.
pub fn hint_text(error: &ParseError) -> String {
    match error {
        ParseError::Empty => t!("color.hint.empty"),
        ParseError::TooLong => t!(
            "color.hint.too_long",
            max = crate::service::format::MAX_INPUT
        ),
        ParseError::MissingParen => t!("color.hint.missing_paren"),
        ParseError::Unknown(text) => t!("color.hint.unknown", text = text),
        ParseError::NotHexDigit(hex) => t!("color.hint.not_hex_digit", hex = hex),
        ParseError::HexLength(hex) => t!("color.hint.hex_length", hex = hex),
        ParseError::OneAlpha => t!("color.hint.one_alpha"),
        ParseError::NeedsThree(name) => t!("color.hint.needs_three", name = name),
        ParseError::NegativeChroma => t!("color.hint.negative_chroma"),
        ParseError::OutsideSrgb => t!("color.hint.outside_srgb"),
        ParseError::UnknownFunction(name) => t!("color.hint.unknown_function", name = name),
        ParseError::NotANumber(token) => t!("color.hint.not_a_number", text = token),
        ParseError::OutOfRange { token, min, max } => t!(
            "color.hint.out_of_range",
            text = token,
            min = min,
            max = max
        ),
    }
}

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

/// The section's height for what it shows now; `failure` is the height of the sentence about a
/// failed pick, when it shows.
pub fn section_height(
    failure: Option<f32>,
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
    let history = tokens::FOOTER_BUTTON_HEIGHT + grid;
    let failure = failure.map_or(0.0, |height| height + gap);
    HEADER_HEIGHT + gap + failure + input + gap + rows + gap + contrast + gap + history
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each refused text, the command's English (unchanged) and the UI's sentence.
    const REFUSED: [(&str, &str, &str); 12] = [
        (
            "",
            "type a colour, such as #1e90ff or rgb(30 144 255)",
            "Type a colour, such as #1e90ff or rgb(30 144 255).",
        ),
        ("rgb(1 2 3", "a `)` is missing", "A “)” is missing."),
        (
            "banana",
            "`banana` is not a colour this picker reads",
            "“banana” is not a colour this picker reads.",
        ),
        (
            "#12g",
            "`#12g` has a character that is not a hex digit",
            "“#12g” has a character that is not a hex digit.",
        ),
        (
            "#12345",
            "`#12345` needs 3, 4, 6 or 8 hex digits",
            "“#12345” needs 3, 4, 6 or 8 hex digits.",
        ),
        (
            "rgb(1 2 3 / 1 / 1)",
            "one alpha value is allowed after `/`",
            "Only one alpha value is allowed after “/”.",
        ),
        (
            "rgb(1 2)",
            "`rgb()` needs three values",
            "“rgb()” needs three values.",
        ),
        (
            "oklch(0.5 -0.1 120)",
            "the chroma cannot be negative",
            "The chroma cannot be negative.",
        ),
        (
            "oklch(0.9 0.4 150)",
            "this colour is outside sRGB, the colour space of the web",
            "This colour is outside sRGB, the colour space of the web.",
        ),
        (
            "lab(1 2 3)",
            "`lab()` is not a colour function this picker reads",
            "“lab()” is not a colour function this picker reads.",
        ),
        ("rgb(x 2 3)", "`x` is not a number", "“x” is not a number."),
        (
            "rgb(256 0 0)",
            "`256` is outside 0–255",
            "“256” is outside 0–255.",
        ),
    ];

    #[test]
    fn every_refusal_keeps_its_command_text_and_gets_a_ui_sentence() {
        for (input, command, ui) in REFUSED {
            let error = crate::service::format::parse(input).unwrap_err();
            assert_eq!(error.to_string(), command, "{input:?}");
            assert_eq!(hint_text(&error), ui, "{input:?}");
        }
        let long = "1".repeat(crate::service::format::MAX_INPUT + 1);
        let error = crate::service::format::parse(&long).unwrap_err();
        assert_eq!(error.to_string(), "too long (at most 100 characters)");
        assert_eq!(hint_text(&error), "Too long: at most 100 characters.");
        let fraction = ParseError::OutOfRange {
            token: "1.5".into(),
            min: 0.0,
            max: 1.0,
        };
        assert_eq!(fraction.to_string(), "`1.5` is outside 0–1");
        assert_eq!(hint_text(&fraction), "“1.5” is outside 0–1.");
    }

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
        let base = section_height(None, 3, false, 2, 0, 300.0);
        assert_eq!(
            section_height(None, 4, false, 2, 0, 300.0),
            base + FORMAT_ROW_HEIGHT
        );
        assert_eq!(
            section_height(None, 3, true, 2, 0, 300.0),
            base + HINT_HEIGHT
        );
        assert_eq!(
            section_height(None, 3, false, 1, 0, 300.0),
            base - CONTRAST_LINE_HEIGHT
        );
        let per_row = swatches_per_row(300.0);
        let one_row = section_height(None, 3, false, 2, per_row, 300.0);
        assert_eq!(one_row, base - HINT_HEIGHT + SWATCH);
        assert_eq!(
            section_height(None, 3, false, 2, per_row + 1, 300.0),
            one_row + SWATCH + SWATCH_GAP,
            "one more wraps"
        );
        assert_eq!(
            section_height(Some(48.0), 3, false, 2, 0, 300.0),
            base + 48.0 + tokens::GAP,
            "a failure with its gap"
        );
    }

    #[test]
    fn only_a_failed_pick_has_a_sentence_and_it_holds_no_raw_text() {
        use toolcrab_platform::{ColorPickFailure, ColorPickProblem};

        let failed = |problem| {
            PickState::Failed(
                7,
                ColorPickFailure {
                    problem,
                    detail: "Portal request failed (os error 13)".into(),
                },
            )
        };
        for (problem, sentence) in [
            (
                Some(ColorPickProblem::NoPicker),
                "The colour was not picked: this desktop offers no colour picker. Type or paste \
                 the colour instead.",
            ),
            (
                Some(ColorPickProblem::Refused),
                "The colour was not picked: the desktop refused it or could not do it. Try again.",
            ),
            (
                None,
                "The colour was not picked: something unexpected went wrong. Try again; the log \
                 says why.",
            ),
        ] {
            assert_eq!(
                pick_failure_text_in("en", &failed(problem)).as_deref(),
                Some(sentence)
            );
            for language in toolcrab_ui::i18n::LANGUAGES {
                let text = pick_failure_text_in(language.code, &failed(problem)).unwrap();
                assert!(!text.contains("os error"), "{}: {text}", language.code);
                assert_eq!(text == sentence, language.code == "en", "{text}");
            }
        }
        for quiet in [
            PickState::Idle,
            PickState::Picking(8),
            PickState::Done(8, None),
            PickState::Done(8, Some(Rgb::BLACK)),
        ] {
            assert_eq!(pick_failure_text_in("en", &quiet), None, "{quiet:?}");
        }
    }
}
