//! The one tooltip shape: every tooltip text goes through [`text`], which breaks a long text
//! into lines no wider than [`MAX_WIDTH`] and leaves a short one as it is. gpui-component's
//! tooltip draws its string without a width limit, and its components (`Button::tooltip`)
//! take only a string, so the lines are made here, from an estimate of the system font's
//! glyph widths; GPUI then draws each `\n` as a line break. [`apply_theme`] gives tooltips a
//! surface of their own, so they stand out from the window under them.

use gpui::{
    App, Div, Hsla, InteractiveElement as _, ParentElement as _, SharedString, Stateful,
    StatefulInteractiveElement as _, div, px,
};
use gpui_component::ActiveTheme;
use gpui_component::tooltip::Tooltip;

/// The widest a tooltip gets, in points, padding and border included.
pub const MAX_WIDTH: f32 = 300.0;
/// The tooltip's `text_sm` at gpui-component's default rem.
const FONT_SIZE: f32 = 14.0;
/// `px_2` on both sides and the 1 pt border.
const CHROME: f32 = 2.0 * 8.0 + 2.0;
/// Joins a key hint to the word before it while lines are made; a space in the result.
const GLUE: char = '\u{e000}';
const _: () = {
    let widths = toolcrab_platform::sizes::PANEL_WIDTHS;
    let mut at = 0;
    while at < widths.len() {
        assert!(
            MAX_WIDTH + 2.0 * 12.0 <= widths[at],
            "a tooltip fits the popover with its margin, on every OS"
        );
        at += 1;
    }
};

/// A key hint in parentheses (`(⌘P)`) up to this many characters stays with the word before.
const HINT_CHARS: usize = 8;

/// How far the tooltip surface moves from the window background in lightness: lighter in a
/// dark theme, a shade darker in a light one (like macOS, where a light tooltip is a little
/// grey and a dark one clearly lighter than the window).
const DARK_LIFT: f32 = 0.18;
const LIGHT_SHADE: f32 = 0.035;

/// The tooltip surface for a theme whose window background is `background`.
pub fn surface(background: Hsla, dark: bool) -> Hsla {
    let l = if dark {
        (background.l + DARK_LIFT).min(1.0)
    } else {
        (background.l - LIGHT_SHADE).max(0.0)
    };
    Hsla { l, ..background }
}

/// Sets gpui-component's tooltip surface (`tokens.popover`, which only tooltips,
/// notifications and the code-search panel paint; menus use `popover`) from the theme's
/// background. Call after every theme change; the tooltip keeps the theme's border, shadow and
/// `popover_foreground` text.
pub fn apply_theme(cx: &mut App) {
    let theme = gpui_component::Theme::global_mut(cx);
    theme.tokens.popover = surface(theme.background, theme.is_dark()).into();
}

/// gpui-component's margin (`m_3`) around a tooltip's box, room for its shadow, in points.
pub fn margin(cx: &App) -> f64 {
    0.75 * rem(cx)
}

/// `holder` with GPUI's own tooltip `tip` as written ([`text`] breaks it), for a window with room
/// for it; one only as large as what it shows takes [`PopupTips`](crate::popup_tip::PopupTips).
/// The text is drawn as `tooltip: <text>` (`debug_selector`).
pub fn tipped(holder: Stateful<Div>, tip: impl AsRef<str>) -> Stateful<Div> {
    let tip = text(tip);
    holder.tooltip(move |window, cx| {
        let tip = tip.clone();
        Tooltip::element(move |_, _| {
            let selector = tip.clone();
            div()
                .debug_selector(move || format!("tooltip: {selector}"))
                .child(tip.clone())
        })
        .build(window, cx)
    })
}

/// The size in points of a window holding the tooltip `text` (as [`text`] broke it) as
/// gpui-component draws it: its box inside its [`margin`].
pub fn window_size(text: &str, cx: &App) -> (f64, f64) {
    let rem = rem(cx);
    let font_size = px((0.875 * rem) as f32);
    let line_height = 0.875 * rem * std::f64::consts::GOLDEN_RATIO;
    let lines: Vec<&str> = text.split('\n').collect();
    let widest = lines
        .iter()
        .map(|line| crate::text_width(line, font_size, cx))
        .fold(0.0, f64::max);
    let width = widest.ceil() + 1.0 + 2.0 * (0.5 * rem + 1.0);
    let height = (lines.len() as f64 * line_height).ceil() + 2.0 * (0.125 * rem + 1.0);
    let margin = 2.0 * margin(cx);
    (width + margin, height + margin)
}

/// The rem of a window under gpui-component's `Root`: the theme's font size.
fn rem(cx: &App) -> f64 {
    f64::from(f32::from(cx.theme().font_size))
}

/// `tooltip` broken into lines that fit [`MAX_WIDTH`]: at spaces, and between Chinese or Japanese
/// characters. Korean breaks at spaces alone; a word wider than a line breaks inside. A short
/// trailing key hint such as `(⌘P)` is never split from the word before it; existing line breaks
/// stay.
pub fn text(tooltip: impl AsRef<str>) -> SharedString {
    let limit = (MAX_WIDTH - CHROME) / FONT_SIZE;
    tooltip
        .as_ref()
        .split('\n')
        .flat_map(|paragraph| lines(paragraph, limit))
        .collect::<Vec<_>>()
        .join("\n")
        .replace(GLUE, " ")
        .into()
}

/// `paragraph` broken greedily into lines of at most `limit` em.
fn lines(paragraph: &str, limit: f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut width = 0.0;
    let atoms = atoms(paragraph).into_iter().flat_map(|(atom, spaced)| {
        split_wide(&atom, limit)
            .into_iter()
            .enumerate()
            .map(move |(index, piece)| (piece, spaced && index == 0))
    });
    for (atom, spaced) in atoms {
        let gap = if spaced && !line.is_empty() {
            em(' ')
        } else {
            0.0
        };
        let atom_width: f32 = atom.chars().map(em).sum();
        if !line.is_empty() && width + gap + atom_width > limit {
            lines.push(std::mem::take(&mut line));
            width = 0.0;
        } else if gap > 0.0 {
            line.push(' ');
            width += gap;
        }
        line.push_str(&atom);
        width += atom_width;
    }
    lines.push(line);
    lines
}

/// `atom` cut into pieces no wider than `limit` em: after the last `/`, `\\`, `-`, `_` or `.`
/// that fits, else at the limit; inside a key hint, or at punctuation [`may_break`] keeps, only
/// when nothing else fits. An atom that fits stays whole.
///
/// Decision record: `docs/adr/0132-tooltip-line-breaks.md`.
fn split_wide(atom: &str, limit: f32) -> Vec<String> {
    let mut pieces = Vec::new();
    let mut rest = atom;
    while rest.chars().map(em).sum::<f32>() > limit {
        let mut width = 0.0;
        let mut fit = 0;
        let mut after_separator = None;
        let mut allowed = None;
        let hint = rest.find(GLUE).unwrap_or(rest.len());
        for (at, c) in rest.char_indices() {
            width += em(c);
            if width > limit {
                break;
            }
            fit = at + c.len_utf8();
            let next = rest[fit..].chars().next();
            if fit <= hint && next.is_some_and(|next| may_break(c, next)) {
                allowed = Some(fit);
                if "/\\-_.".contains(c) {
                    after_separator = allowed;
                }
            }
        }
        let cut = after_separator
            .or(allowed)
            .unwrap_or(fit)
            .max(rest.chars().next().map_or(1, char::len_utf8));
        pieces.push(rest[..cut].to_string());
        rest = &rest[cut..];
    }
    pieces.push(rest.to_string());
    pieces
}

/// The pieces a line may break between, each with whether a space comes before it. Words are
/// split at spaces; a short `(…)` word joins the word before it; Chinese and Japanese text breaks
/// between characters, except beside Hangul and where [`may_break`] forbids it.
///
/// Decision record: `docs/adr/0132-tooltip-line-breaks.md`.
fn atoms(paragraph: &str) -> Vec<(String, bool)> {
    let mut words: Vec<String> = Vec::new();
    for word in paragraph.split(' ').filter(|word| !word.is_empty()) {
        let hint =
            word.starts_with('(') && word.ends_with(')') && word.chars().count() <= HINT_CHARS;
        match words.last_mut() {
            Some(last) if hint => {
                last.push(GLUE);
                last.push_str(word);
            }
            _ => words.push(word.to_string()),
        }
    }
    let mut atoms = Vec::new();
    for word in words {
        let mut piece = String::new();
        let mut previous: Option<char> = None;
        for c in word.chars() {
            if let Some(before) = previous
                && (wide(before) || wide(c))
                && !hangul(before)
                && !hangul(c)
                && may_break(before, c)
            {
                let first = atoms
                    .last()
                    .is_none_or(|(_, _, ends): &(String, bool, bool)| *ends);
                atoms.push((std::mem::take(&mut piece), first, false));
            }
            piece.push(c);
            previous = Some(c);
        }
        let first = atoms.last().is_none_or(|(_, _, ends)| *ends);
        atoms.push((piece, first, true));
    }
    atoms
        .into_iter()
        .map(|(piece, spaced, _)| (piece, spaced))
        .collect()
}

const NO_LINE_START: &str =
    "、。，．・：；！？）」』〕】ーぁぃぅぇぉっゃゅょァィゥェォッャュョ…%,.:;!?)（(";
const NO_LINE_END: &str = "（「『〔【(";

/// Whether a line may end with `before` and the next start with `after`: not before closing or
/// after opening punctuation, nor beside [`GLUE`].
fn may_break(before: char, after: char) -> bool {
    !NO_LINE_START.contains(after)
        && !NO_LINE_END.contains(before)
        && before != GLUE
        && after != GLUE
}

/// Whether `c` is a Korean letter or syllable.
fn hangul(c: char) -> bool {
    matches!(c as u32,
        0x1100..=0x11FF | 0x3130..=0x318F | 0xA960..=0xA97F | 0xAC00..=0xD7FF
        | 0xFFA0..=0xFFDC)
}

/// Whether `c` is a Chinese, Japanese or Korean character (or full-width punctuation), one em
/// wide.
fn wide(c: char) -> bool {
    matches!(c as u32,
        0x1100..=0x115F | 0x2E80..=0x303E | 0x3041..=0x33FF | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF | 0xA000..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6)
}

/// The estimated advance of `c` in em. Slightly wide on purpose, so a line never runs past the
/// limit.
fn em(c: char) -> f32 {
    if wide(c) {
        1.0
    } else if c == GLUE || " .,;:'!|ijlftr()[]\u{a0}".contains(c) {
        0.3
    } else if c.is_uppercase() || c.is_ascii_digit() || "⌘⌥⌃⇧↩⌫⇥←→↑↓".contains(c)
    {
        0.68
    } else {
        0.56
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn widest_line(text: &str) -> f32 {
        text.split('\n')
            .map(|line| line.chars().map(em).sum::<f32>())
            .fold(0.0, f32::max)
    }

    fn limit() -> f32 {
        (MAX_WIDTH - CHROME) / FONT_SIZE
    }

    #[test]
    fn a_short_tooltip_stays_one_line_and_unchanged() {
        for short in [
            "",
            "Pause",
            "Pin (⌘P)",
            "Click to copy (↩)",
            "Open in default app",
        ] {
            assert_eq!(text(short), short, "{short:?}");
        }
    }

    #[test]
    fn a_long_tooltip_breaks_at_spaces_into_lines_that_fit() {
        let long = "Bundle ids starting with these are left alone, with the reason, and the \
                    mixer never changes their volume or balance.";
        let wrapped = text(long);
        assert!(wrapped.contains('\n'), "{wrapped}");
        assert!(widest_line(&wrapped) <= limit(), "{wrapped}");
        assert_eq!(wrapped.replace('\n', " "), long, "no word lost or cut");
        let mut lines = wrapped.lines();
        let first = lines.next().unwrap();
        let next_word = lines.next().unwrap().split(' ').next().unwrap();
        let joined: f32 = format!("{first} {next_word}").chars().map(em).sum();
        assert!(joined > limit(), "each line is filled before it breaks");
    }

    #[test]
    fn a_key_hint_stays_with_the_word_before_it() {
        let long = "Paste without formatting into the app that was active before, then close \
                    the panel (⇧↩)";
        let wrapped = text(long);
        assert!(
            wrapped.lines().last().unwrap().ends_with("panel (⇧↩)"),
            "{wrapped:?}"
        );
        assert!(!wrapped.contains("\n("), "a hint never starts a line");
        let words = "a ".repeat(60) + "(Halbe Breite)";
        assert!(
            text(&words).contains(" (Halbe") || text(&words).contains("\n(Halbe"),
            "a longer group in parentheses is ordinary words"
        );
        assert_eq!(text("(⌘P)"), "(⌘P)", "a hint alone");
    }

    #[test]
    fn japanese_breaks_between_characters_but_not_before_closing_punctuation() {
        let long = "クリップボードの履歴に保存されたすべての項目を削除します。ピン留めした項目は残ります。";
        let wrapped = text(long);
        assert!(wrapped.contains('\n'), "{wrapped}");
        assert!(widest_line(&wrapped) <= limit(), "{wrapped}");
        assert_eq!(wrapped.replace('\n', ""), long, "nothing added or lost");
        for line in wrapped.lines().skip(1) {
            let first = line.chars().next().unwrap();
            assert!(!NO_LINE_START.contains(first), "{line} starts with {first}");
        }
        assert_eq!(text("ピン留め（⌘P）"), "ピン留め（⌘P）", "short stays");
        let hinted = "クリップボードの履歴に保存されたすべての項目をピン留めを解除（⌘P）";
        let wrapped = text(hinted);
        assert!(
            wrapped.contains('\n') && !wrapped.contains("\n（"),
            "{wrapped}"
        );
        assert!(wrapped.ends_with("（⌘P）"));
    }

    #[test]
    fn chinese_and_japanese_fill_each_line_to_the_character() {
        let per_line = limit() as usize;
        for c in ["漢", "の", "カ"] {
            let wrapped = text(format!("a {}", c.repeat(2 * per_line)));
            let first = wrapped.lines().next().unwrap();
            assert!(first.starts_with("a ") && first.contains(c), "{wrapped}");
            assert!(fits(&wrapped), "{wrapped}");
        }
    }

    #[test]
    fn korean_breaks_at_spaces_only() {
        for long in [
            "클립보드 기록에 저장된 모든 항목을 삭제합니다. 고정한 항목은 그대로 남습니다.",
            "Toolcrab이 실행되는 동안 Bluetooth로 연결된 AirPods의 음량을 자동으로 조절합니다.",
        ] {
            let wrapped = text(long);
            assert!(wrapped.contains('\n'), "{wrapped}");
            assert!(fits(&wrapped), "{wrapped}");
            assert_eq!(wrapped.replace('\n', " "), long, "no word cut");
        }
    }

    #[test]
    fn a_korean_word_moves_whole_until_it_is_wider_than_a_line() {
        let per_line = limit() as usize;
        let exact = "한".repeat(per_line);
        assert_eq!(text(&exact), exact, "alone");
        assert_eq!(text(format!("a {exact}")), format!("a\n{exact}"));
        let over = "한".repeat(per_line + 1);
        assert_eq!(text(&over), format!("{exact}\n한"));
        assert_eq!(text(format!("a {over} b")), format!("a\n{exact}\n한 b"));
        let long = "한".repeat(3 * per_line - 1);
        let wrapped = text(&long);
        assert!(fits(&wrapped), "{wrapped}");
        assert_eq!(wrapped.lines().count(), 3);
        assert_eq!(wrapped.replace('\n', ""), long, "nothing lost");
    }

    #[test]
    fn a_word_cut_inside_keeps_its_hint_and_closing_punctuation() {
        let per_line = limit() as usize;
        for letters in per_line - 5..=2 * per_line + 1 {
            for (word, end) in [
                ("한".repeat(letters), " (⌘P)"),
                ("한".repeat(letters), " (Ctrl-P)"),
                ("한".repeat(letters), "."),
                ("x".repeat(2 * letters), " (⌘P)"),
            ] {
                let whole = format!("{word}{end}");
                let wrapped = text(&whole);
                let last = wrapped.lines().last().unwrap();
                assert!(last.ends_with(end) && last != end, "{wrapped:?}");
                assert!(fits(&wrapped), "{wrapped:?}");
                assert_eq!(wrapped.replace('\n', ""), whole, "nothing lost");
            }
        }
    }

    #[test]
    fn existing_breaks_stay_and_double_spaces_collapse() {
        assert_eq!(text("one\ntwo"), "one\ntwo");
        assert_eq!(text("a  b"), "a b", "double spaces collapse");
    }

    fn fits(wrapped: &str) -> bool {
        wrapped
            .lines()
            .all(|line| line.chars().map(em).sum::<f32>() <= limit())
    }

    #[test]
    fn a_word_wider_than_a_line_breaks_after_a_separator() {
        let path = "/Library/Application_Support/toolcrab/clipboard/images/2026-11-19_screenshot_of_a_\
                    very_long_window_title.png";
        let wrapped = text(format!("Open {path}"));
        assert!(fits(&wrapped), "{wrapped}");
        let squeezed =
            |text: &str| -> String { text.chars().filter(|c| !c.is_whitespace()).collect() };
        assert_eq!(
            squeezed(&wrapped),
            squeezed(&format!("Open {path}")),
            "nothing lost"
        );
        assert!(wrapped.lines().count() > 1, "{wrapped}");
        for line in wrapped.lines().take(wrapped.lines().count() - 1) {
            let last = line.chars().last().unwrap();
            assert!(
                "/\\-_. ".contains(last) || !line.contains('/'),
                "{line:?} ends at {last}"
            );
        }
        let windows = "C:\\".to_string() + &"Folder\\".repeat(12) + "file.txt";
        let wrapped = text(&windows);
        assert!(fits(&wrapped) && wrapped.lines().count() > 1, "{wrapped}");
        assert!(wrapped.lines().next().unwrap().ends_with('\\'));
    }

    #[test]
    fn a_word_without_separators_is_cut_hard_at_the_limit() {
        let word = "x".repeat(200);
        let wrapped = text(&word);
        assert!(fits(&wrapped), "{wrapped}");
        assert_eq!(wrapped.replace('\n', ""), word);
        let line: f32 = wrapped.lines().next().unwrap().chars().map(em).sum();
        assert!(line > limit() - em('x'), "each hard-cut line is filled");
        let exact: String = "x".repeat((limit() / em('x')) as usize);
        assert_eq!(text(&exact), exact, "a word that just fits stays whole");
    }

    #[test]
    fn every_translated_tooltip_fits_and_keeps_its_key_hint_on_the_last_line() {
        use toolcrab_platform::os_words::{LINUX, MACOS, WINDOWS};
        let read = |locale, key: &str| {
            [MACOS, LINUX, WINDOWS].map(|os| crate::i18n::text_for(locale, &os, key, &[]))
        };
        for language in crate::i18n::LANGUAGES {
            let keys = crate::i18n::messages(language.code).into_keys();
            for (key, value) in
                keys.flat_map(|key| read(language.code, &key).map(|v| (key.clone(), v)))
            {
                let wrapped = text(&value);
                let squeezed = |text: &str| -> String {
                    text.chars().filter(|c| !c.is_whitespace()).collect()
                };
                assert_eq!(
                    squeezed(&wrapped),
                    squeezed(&value),
                    "{}: {key}",
                    language.code
                );
                for line in wrapped.lines() {
                    assert!(
                        line.chars().map(em).sum::<f32>() <= limit(),
                        "{}: {key}: {line}",
                        language.code
                    );
                }
                let hint = value
                    .rsplit_once(' ')
                    .map(|(_, last)| last)
                    .filter(|last| last.starts_with('(') && last.ends_with(')'))
                    .filter(|last| last.chars().count() <= HINT_CHARS);
                if let Some(hint) = hint {
                    let last = wrapped.lines().last().unwrap();
                    assert!(
                        last.ends_with(hint) && last != hint,
                        "{}: {key}: {wrapped:?}",
                        language.code
                    );
                }
            }
        }
    }

    #[test]
    fn the_widths_rank_wide_capital_lower_and_narrow_characters() {
        assert!(em('の') > em('W') && em('W') > em('a') && em('a') > em('i'));
        assert_eq!(em('⌘'), em('A'));
        assert!(wide('漢') && wide('カ') && wide('。') && !wide('a') && !wide('ж'));
    }
}
