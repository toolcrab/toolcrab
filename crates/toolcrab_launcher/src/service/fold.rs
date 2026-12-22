//! Text folding for matching: what the user types and what an app is called are compared in
//! this form.

/// `text` trimmed, in Unicode lowercase, with `ё` as `е` (also when written as `е` and a
/// combining diaeresis, as in macOS file names). Dropped: the combining dot that `İ`
/// lowercases to, and the invisible direction marks some apps put in their name. Other
/// accents stay.
pub fn fold(text: &str) -> String {
    text.to_lowercase()
        .replace(['\u{307}', '\u{200e}', '\u{200f}'], "")
        .replace("е\u{308}", "е")
        .replace('ё', "е")
        .trim()
        .to_string()
}

/// The words of `text`, split on whitespace and punctuation; never an empty word.
pub fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(is_separator).filter(|word| !word.is_empty())
}

fn is_separator(c: char) -> bool {
    c.is_whitespace()
        || c.is_ascii_punctuation()
        || matches!(c, '«' | '»' | '·' | '\u{2010}'..='\u{2027}' | '\u{2030}'..='\u{205e}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_yo_and_invisible_marks_are_folded() {
        for (text, folded) in [
            ("", ""),
            ("  \t", ""),
            ("  Visual Studio  ", "visual studio"),
            ("Ёлка и ЁЖ", "елка и еж"),
            ("Е\u{308}лка е\u{308}ж", "елка еж"),
            ("İstanbul", "istanbul"),
            ("\u{200e}WhatsApp", "whatsapp"),
            ("\u{200f} Notes", "notes"),
            ("Café", "café"),
            ("Straße", "straße"),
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
            ("QuickTime", &["QuickTime"]),
            ("7zip 🦀", &["7zip", "🦀"]),
        ] {
            assert_eq!(words(text).collect::<Vec<_>>(), expected, "{text:?}");
        }
    }
}
