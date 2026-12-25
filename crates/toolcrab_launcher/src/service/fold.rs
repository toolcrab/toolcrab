//! Text folding for matching: what the user types and what an app or a file is called are
//! compared in this form.

use icu_normalizer::ComposingNormalizerBorrowed;
use icu_normalizer::properties::{CanonicalDecompositionBorrowed, Decomposed};

const NFC: ComposingNormalizerBorrowed<'static> = ComposingNormalizerBorrowed::new_nfc();
const DECOMPOSITION: CanonicalDecompositionBorrowed<'static> =
    CanonicalDecompositionBorrowed::new();

/// `text` trimmed, in NFC and Unicode lowercase, with `ё` as `е`, `ґ` as `г`, `ß` as `ss` and
/// Latin letters without their accent, stroke or missing dot (`é` as `e`, `ł` as `l`, `ı` as
/// `i`). Dropped: the combining dot above, and the invisible direction marks some apps put in
/// their name. Letters of other scripts stay as they are: `й` and `ї` are not `и` and `і`.
pub fn fold(text: &str) -> String {
    if text.is_ascii() {
        return text.trim().to_ascii_lowercase();
    }
    let text = NFC.normalize(text).to_lowercase();
    let mut folded = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\u{307}' | '\u{200e}' | '\u{200f}' => {}
            // A mark that has no composed letter with the Latin one before it.
            '\u{300}'..='\u{36f}' if folded.ends_with(|c: char| c.is_ascii_alphabetic()) => {}
            'ё' => folded.push('е'),
            'ґ' => folded.push('г'),
            'ß' => folded.push_str("ss"),
            _ => folded.push(plain_latin(c)),
        }
    }
    let trimmed = folded.trim();
    if trimmed.len() == folded.len() {
        folded
    } else {
        trimmed.to_string()
    }
}

/// The ASCII letter under the accents of a lowercase Latin letter; any other `c` itself.
fn plain_latin(c: char) -> char {
    if !matches!(c, '\u{c0}'..='\u{24f}' | '\u{1e00}'..='\u{1eff}') {
        return c;
    }
    let mut base = c;
    while let Decomposed::Expansion(letter, _) = DECOMPOSITION.decompose(base) {
        base = letter;
    }
    match base {
        'a'..='z' => base,
        'ł' => 'l',
        'ø' => 'o',
        'đ' => 'd',
        'ı' => 'i',
        _ => c,
    }
}

/// The words of `text`, split on whitespace and punctuation; never an empty word.
pub fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(is_separator).filter(|word| !word.is_empty())
}

/// Whether `c` stands between [`words`].
pub fn is_separator(c: char) -> bool {
    c.is_whitespace()
        || c.is_ascii_punctuation()
        || matches!(c, '«' | '»' | '·' | '\u{2010}'..='\u{2027}' | '\u{2030}'..='\u{205e}')
        || matches!(c, '¿' | '¡')
        // CJK, without the letters `々〆〇` between them.
        || matches!(c, '\u{3001}'..='\u{3003}' | '\u{3008}'..='\u{3011}')
        || matches!(c, '\u{3014}'..='\u{301f}' | '\u{3030}')
        // Full width and half width, without `･`, the middle dot of katakana names.
        || matches!(c, '\u{ff01}'..='\u{ff0f}' | '\u{ff1a}'..='\u{ff20}')
        || matches!(c, '\u{ff3b}'..='\u{ff40}' | '\u{ff5b}'..='\u{ff64}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_accents_and_invisible_marks_are_folded() {
        for (text, folded) in [
            ("", ""),
            ("  \t", ""),
            ("  Visual Studio  ", "visual studio"),
            ("Ёлка и ЁЖ", "елка и еж"),
            ("Е\u{308}лка е\u{308}ж", "елка еж"),
            ("İstanbul", "istanbul"),
            ("\u{200e}WhatsApp", "whatsapp"),
            ("\u{200f} Notes", "notes"),
            ("Café Cafe\u{301}", "cafe cafe"),
            ("Müller, Ångström, Ça", "muller, angstrom, ca"),
            ("Việt Ế Ǿ x\u{302}\u{301}", "viet e o x"),
            ("Łódź Øre Đà Diyarbakır", "lodz ore da diyarbakir"),
            ("Straße STRASSE", "strasse strasse"),
            ("Æon Œuvre Þór", "æon œuvre þor"),
            ("Ґанок ґ", "ганок г"),
            ("Йод и\u{306}", "йод й"),
            ("Їжак і\u{308}", "їжак ї"),
            ("Ќ Ά が", "ќ ά が"),
            ("\u{301}", "\u{301}"),
        ] {
            assert_eq!(fold(text), folded, "{text:?}");
        }
    }

    #[test]
    fn words_split_on_space_and_punctuation_only() {
        for (text, expected) in [
            ("", &[][..]),
            (" -_. ", &[]),
            ("one", &["one"]),
            ("a-b_c.d e\u{a0}f", &["a", "b", "c", "d", "e", "f"]),
            ("draw.io (beta)", &["draw", "io", "beta"]),
            ("notes – work…", &["notes", "work"]),
            ("«Яндекс»·музыка", &["Яндекс", "музыка"]),
            ("¿Qué? ¡Hola!.pdf", &["Qué", "Hola", "pdf"]),
            (
                "請求書。最終、「京都」.pdf",
                &["請求書", "最終", "京都", "pdf"],
            ),
            ("ＡＢ１！（写真）？", &["ＡＢ１", "写真"]),
            ("佐々木・データ ﾃﾞ･ｰﾀ 〇", &["佐々木・データ", "ﾃﾞ･ｰﾀ", "〇"]),
            ("QuickTime", &["QuickTime"]),
            ("7zip 🦀", &["7zip", "🦀"]),
        ] {
            assert_eq!(words(text).collect::<Vec<_>>(), expected, "{text:?}");
        }
    }
}
