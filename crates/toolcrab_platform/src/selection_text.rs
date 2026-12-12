//! A selection's text repaired with a second reading of the same selection: an OS layer that can
//! read a selection two ways (macOS: a web view's `AXSelectedText` and the string of its text
//! markers) passes both to [`repaired`], which keeps the first byte for byte but for the block
//! breaks it lost and the hyphens only its line wrapping added.

const LINE_BREAKS: [char; 4] = ['\n', '\r', '\u{2028}', '\u{2029}'];

/// Characters a page may hold inside words that neither string is sure to keep: the soft hyphen,
/// zero-width space, non-joiner and joiner, word joiner, byte order mark and object replacement.
const INVISIBLE: [char; 7] = [
    '\u{AD}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{2060}', '\u{FEFF}', '\u{FFFC}',
];

/// The hyphens a browser draws where it wraps a word: the hyphen-minus and U+2010.
const WRAP_HYPHENS: [char; 2] = ['-', '\u{2010}'];

fn solid(c: char) -> bool {
    !c.is_whitespace() && !INVISIBLE.contains(&c)
}

/// A solid character and the whitespace between it and the solid character before.
#[derive(Clone, Copy)]
struct Solid {
    c: char,
    /// A line break.
    broke: bool,
    /// Whitespace other than a line break.
    blank: bool,
}

impl Solid {
    fn glued(self) -> bool {
        !self.broke && !self.blank
    }
}

fn solids(text: &str) -> Vec<Solid> {
    let (mut broke, mut blank) = (false, false);
    text.chars()
        .filter_map(|c| {
            if LINE_BREAKS.contains(&c) {
                broke = true;
            } else if c.is_whitespace() {
                blank = true;
            }
            solid(c).then(|| Solid {
                c,
                broke: std::mem::take(&mut broke),
                blank: std::mem::take(&mut blank),
            })
        })
        .collect()
}

/// `plain` repaired with `marked`, another reading of the same selection; `None` when nothing
/// changes or the two differ in their solid characters (neither whitespace nor [`INVISIBLE`])
/// other than by wrap hyphens.
///
/// - A `\n` goes between two solid characters that `plain` glues together with no whitespace
///   while `marked` has a line break between them, right before the second, after any invisible
///   characters. Chromium's `AXSelectedText` can join a heading and the paragraph under it.
/// - A [`WRAP_HYPHENS`] hyphen between two letters that only one string has is a hyphen drawn at
///   a line wrap, not text, when the other string has nothing but line breaks and invisible
///   characters between those letters: dropped from `plain` with the line breaks after it, and
///   no break is inserted inside that word. A hyphen both strings have is kept, whatever wraps
///   after it.
///
/// All of `plain` else is kept as it is.
pub(crate) fn repaired(plain: &str, marked: &str) -> Option<String> {
    let marked = solids(marked);
    let plain: Vec<char> = plain.chars().collect();
    let letter = |c: Option<char>| c.is_some_and(char::is_alphabetic);
    let mut out = String::with_capacity(plain.len() + 8);
    let mut changed = false;
    let mut last: Option<char> = None;
    let mut before_last: Option<char> = None;
    let mut spaced = false;
    let mut joined = false;
    let mut at = 0;
    for (i, &c) in plain.iter().enumerate() {
        if !solid(c) {
            if joined && c.is_whitespace() {
                continue;
            }
            spaced |= c.is_whitespace();
            out.push(c);
            continue;
        }
        let wrap = |hyphen: char, after: Option<char>| {
            WRAP_HYPHENS.contains(&hyphen) && letter(last) && letter(after) && !spaced
        };
        let here = marked.get(at).copied();
        if here.is_some_and(|m| m.c != c && m.glued() && wrap(m.c, Some(c)))
            && marked
                .get(at + 1)
                .is_some_and(|next| next.c == c && !next.blank)
        {
            at += 1;
            joined = true;
        } else if here.is_some_and(|m| m.c != c) {
            let rest = &plain[i + 1..];
            let blank = rest
                .iter()
                .take_while(|&&c| !solid(c))
                .any(|&c| c.is_whitespace() && !LINE_BREAKS.contains(&c));
            let after = rest.iter().copied().find(|&c| solid(c));
            // A real hyphen is in the marker string too, so letters only a line break apart there
            // ("кто\nто" for "кто-то") mean a wrap.
            if !blank && wrap(c, after) && here.is_some_and(|m| Some(m.c) == after && !m.blank) {
                changed = true;
                joined = true;
                continue;
            }
        }
        let m = marked.get(at)?;
        if m.c != c {
            return None;
        }
        let in_word = last.is_some_and(|last| WRAP_HYPHENS.contains(&last))
            && letter(before_last)
            && letter(Some(c));
        if m.broke && last.is_some() && !spaced && !joined && !in_word {
            out.push('\n');
            changed = true;
        }
        at += 1;
        before_last = last;
        last = Some(c);
        spaced = false;
        joined = false;
        out.push(c);
    }
    (changed && at == marked.len()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(cases: &[(&str, &str, Option<&str>, &str)]) {
        for &(plain, marked, expected, case) in cases {
            assert_eq!(repaired(plain, marked).as_deref(), expected, "{case}");
        }
    }

    #[test]
    fn a_break_is_inserted_only_where_the_plain_text_glues() {
        check(&[
            (
                "Принципы тестированияРазберетесь, почему.\nИзучите контракты.",
                "Принципы тестирования\nРазберетесь, почему.\nИзучите контракты.",
                Some("Принципы тестирования\nРазберетесь, почему.\nИзучите контракты."),
                "a glued heading beside a kept paragraph break",
            ),
            (
                "Street 1\nCity HeadingBody",
                "Street 1 City\nHeading\nBody",
                Some("Street 1\nCity Heading\nBody"),
                "the plain text's own break and space kept",
            ),
            (
                "Name\tAge\nBob\t42",
                "Name\nAge\nBob\n42",
                None,
                "tabs are never made breaks",
            ),
            (
                "Text after image",
                "\u{FFFC}\nText after image",
                None,
                "nothing before the first solid character",
            ),
            ("Text", "Text\n\u{FFFC}", None, "nothing after the last"),
            (
                "Line one\nLine two",
                "Line one\r\nLine two",
                None,
                "CR LF for LF",
            ),
            (
                "Family👨\u{200D}👩\u{200D}👧 here",
                "Family\n👨👩👧 here",
                Some("Family\n👨\u{200D}👩\u{200D}👧 here"),
                "an emoji sequence kept whole",
            ),
            (
                "AaBbCc",
                "Aa\nBb\r\n\nCc",
                Some("Aa\nBb\nCc"),
                "several glued places, one break each",
            ),
            (
                "Title Body",
                "Title\nBody",
                None,
                "a space where the marker string breaks",
            ),
            (
                "Принципы тестированияРазберетесь",
                "Принципы тестирования\nРазберетесь,",
                None,
                "a mark more",
            ),
            (
                "Принципы тестированияРазберетесь",
                "Принципы\nтестирования",
                None,
                "only a part",
            ),
            (
                "日本語テキスト",
                "日本語\nテキスト",
                Some("日本語\nテキスト"),
                "Japanese",
            ),
            (" ", "\n", None, "only whitespace"),
            (
                "\u{AD}\u{200B}",
                "\u{AD}\n\u{200B}",
                None,
                "only invisible characters",
            ),
            ("ПринципыДругой", "Принципы\nИной", None, "another text"),
        ]);
    }

    #[test]
    fn invisible_characters_are_kept_as_the_plain_text_has_them() {
        check(&[
            (
                "ПринципыИзучите инвариан\u{AD}ты.",
                "Принципы\nИзучите инварианты.",
                Some("Принципы\nИзучите инвариан\u{AD}ты."),
                "a soft hyphen on the plain side only",
            ),
            (
                "ПринципыИзучите инварианты.",
                "Принципы\nИзучите инвариан\u{AD}\u{AD}ты.",
                Some("Принципы\nИзучите инварианты."),
                "soft hyphens on the marker side only",
            ),
            (
                "Принципы\u{200B}Изучите",
                "Принципы\nИзучите",
                Some("Принципы\u{200B}\nИзучите"),
                "the break after the invisible characters of the gap",
            ),
            (
                "\u{FEFF}Принципы,Изучите\u{AD}",
                "Принципы,\u{2060}\nИзучите",
                Some("\u{FEFF}Принципы,\nИзучите\u{AD}"),
                "at both ends and next to a mark",
            ),
        ]);
    }

    #[test]
    fn a_hyphen_only_one_string_has_between_letters_is_a_wrap() {
        check(&[
            (
                "Принципы тестированияРазберетесь. Изучите контракты, инвариан-ты, стратегии.",
                "Принципы тестирования\nРазберетесь. Изучите контракты, инварианты, стратегии.",
                Some(
                    "Принципы тестирования\nРазберетесь. Изучите контракты, инварианты, стратегии.",
                ),
                "the reported selection: the break back and the word whole",
            ),
            (
                "Изучите инвариан-ты.",
                "Изучите инварианты.",
                Some("Изучите инварианты."),
                "a wrap hyphen alone is a change",
            ),
            (
                "инвариан\u{2010}\nты",
                "инварианты",
                Some("инварианты"),
                "U+2010 and the line break after it",
            ),
            (
                "инвариан-\u{AD}ты",
                "инвариан\u{AD}ты",
                Some("инвариан\u{AD}ты"),
                "drawn beside the soft hyphen it stands for",
            ),
            (
                "inva-riants and con-tracts",
                "invariants and contracts",
                Some("invariants and contracts"),
                "several, in Latin",
            ),
            (
                "Ab-cd",
                "Abcd",
                Some("Abcd"),
                "at the first and last letters but one",
            ),
            (
                "Нью-Йорк",
                "НьюЙорк",
                Some("НьюЙорк"),
                "before a capital: the other string is trusted",
            ),
            (
                "инварианты",
                "инвариан-\nты",
                None,
                "on the marker side only: nothing to change, and no break inside the word",
            ),
            (
                "ТитулИнварианты",
                "Титул\nИнвариан-\nты",
                Some("Титул\nИнварианты"),
                "on the marker side beside a needed break",
            ),
        ]);
    }

    #[test]
    fn a_plain_hyphen_where_the_marker_string_breaks_the_word_is_a_wrap() {
        let mut cases = Vec::new();
        for gap in ["\n", "\u{AD}", "\u{AD}\n", "\r\n", "\n\u{200B}"] {
            let marked = |text: &str| text.replace('|', gap);
            cases.extend([
                (
                    "инвариан-ты стратегии".to_string(),
                    marked("инвариан|ты стратегии"),
                    Some("инварианты стратегии"),
                    "at the start",
                ),
                (
                    "Изучите инвариан-ты, стратегии".to_string(),
                    marked("Изучите инвариан|ты, стратегии"),
                    Some("Изучите инварианты, стратегии"),
                    "in the middle",
                ),
                (
                    "Изучите инвариан-ты".to_string(),
                    marked("Изучите инвариан|ты"),
                    Some("Изучите инварианты"),
                    "at the end",
                ),
                (
                    "Изучите инвариан-\nты".to_string(),
                    marked("Изучите инвариан|ты"),
                    Some("Изучите инварианты"),
                    "with the plain text's own line break",
                ),
                (
                    "inva-riants and con-tracts".to_string(),
                    marked("inva|riants and con|tracts"),
                    Some("invariants and contracts"),
                    "two wrapped words",
                ),
                (
                    "ТитулИнвариан-ты".to_string(),
                    marked("Титул\nИнвариан|ты"),
                    Some("Титул\nИнварианты"),
                    "right after a needed break",
                ),
                (
                    "Инвариан-тыТитул".to_string(),
                    marked("Инвариан|ты\nТитул"),
                    Some("Инварианты\nТитул"),
                    "right before a needed break",
                ),
                (
                    "ab-cd".to_string(),
                    marked("ab| |cd"),
                    None,
                    "a space in the marker gap",
                ),
                (
                    "ab-cd".to_string(),
                    marked("ab|\t|cd"),
                    None,
                    "a tab in the marker gap",
                ),
                (
                    "ab-cd".to_string(),
                    marked("ab|x|cd"),
                    None,
                    "a solid character in the marker gap",
                ),
                (
                    "2024-12".to_string(),
                    marked("2024|12"),
                    None,
                    "between digits",
                ),
                (
                    "ab—cd".to_string(),
                    marked("ab|cd"),
                    None,
                    "a dash is never a wrap hyphen",
                ),
            ]);
        }
        for (plain, marked, expected, case) in &cases {
            assert_eq!(
                repaired(plain, marked).as_deref(),
                *expected,
                "{case}: {marked:?}"
            );
        }
    }

    #[test]
    fn a_hyphen_both_strings_have_or_not_between_letters_is_text() {
        check(&[
            (
                "ЗаголовокКакой-то AI-агент, 2024-12-01, -5 и a - b.",
                "Заголовок\nКакой-то AI-агент, 2024-12-01, -5 и a - b.",
                Some("Заголовок\nКакой-то AI-агент, 2024-12-01, -5 и a - b."),
                "real hyphens kept beside an inserted break",
            ),
            (
                "какой-то",
                "какой-\nто",
                None,
                "a wrap after a real hyphen inserts no break inside the word",
            ),
            ("2024-1201", "20241201", None, "between digits"),
            ("COVID-19", "COVID\n19", None, "before a digit"),
            (
                "кто-то",
                "кто-\nто",
                None,
                "a real hyphen the marker string wraps after",
            ),
            ("ab -cd", "ab cd", None, "after a space"),
            ("ab- cd", "ab cd", None, "before a space"),
            ("-abc", "abc", None, "at the start"),
            ("abc-", "abc", None, "at the end"),
            ("ab--cd", "abcd", None, "two in a row"),
            ("ab—cd", "abcd", None, "a dash is never a wrap hyphen"),
            ("- пункт", "пункт", None, "a list bullet"),
        ]);
    }
}
