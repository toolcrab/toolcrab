//! Removes the stock phrases Whisper invents on silence and joins the rest into a chunk's text;
//! `join` also puts a dictation's chunk texts together.

/// Whisper's stock outputs on silence or noise, in `normalize` form.
const STOCK_PHRASES: [&str; 9] = [
    "субтитры создавал dimatorzok",
    "субтитры сделал dimatorzok",
    "продолжение следует",
    "thank you for watching",
    "thanks for watching",
    "i will see you in the next video",
    "see you in the next video",
    "дякую за перегляд",
    "спасибо за просмотр",
];

/// The text of decoded `segments` without those that are, as a whole, a stock phrase (case,
/// punctuation, `ё` / `е` and apostrophe forms ignored), the rest put together by `join`. The
/// flag is `true` when a segment was dropped.
pub fn clean<S: AsRef<str>>(segments: &[S]) -> (String, bool) {
    let kept: Vec<&str> = segments
        .iter()
        .map(AsRef::as_ref)
        .filter(|s| !is_stock_phrase(s))
        .collect();
    (join(&kept), kept.len() < segments.len())
}

/// `parts` joined as given, with one space added where neither side has whitespace, trimmed.
pub fn join<S: AsRef<str>>(parts: &[S]) -> String {
    let mut out = String::new();
    for s in parts {
        let s = s.as_ref();
        let glued = !s.starts_with(char::is_whitespace)
            && !out.is_empty()
            && !out.ends_with(char::is_whitespace);
        if glued {
            out.push(' ');
        }
        out.push_str(s);
    }
    out.trim().to_string()
}

fn is_stock_phrase(text: &str) -> bool {
    STOCK_PHRASES.contains(&normalize(text).as_str())
}

/// Lowercase, `ё` → `е`, apostrophes unified, other non-alphanumerics to spaces, words joined by
/// one space; apostrophes survive only inside words.
fn normalize(s: &str) -> String {
    let mapped: String = s
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'ё' => 'е',
            '’' | 'ʼ' | '‘' | '`' | 'ʹ' => '\'',
            c if c.is_alphanumeric() || c == '\'' => c,
            _ => ' ',
        })
        .collect();
    mapped
        .split_whitespace()
        .map(|w| w.trim_matches('\''))
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_in_normal_form() {
        assert!(STOCK_PHRASES.iter().all(|p| normalize(p) == *p));
    }

    #[test]
    fn normalize_keeps_inner_apostrophes_and_unifies_yo() {
        assert_eq!(normalize("Перевірка зв’язку."), "перевірка зв'язку");
        assert_eq!(normalize("«Ещё» — 'её'!"), "еще ее");
        assert_eq!(normalize("  ...  "), "");
    }

    #[test]
    fn stock_phrase_ignores_case_punctuation_and_spaces() {
        assert!(is_stock_phrase(" Субтитры создавал DimaTorzok"));
        assert!(is_stock_phrase("Thank you for watching!"));
        assert!(is_stock_phrase("...Продолжение следует..."));
        assert!(is_stock_phrase("I will see you in the next video."));
        assert!(is_stock_phrase("  THANKS   for\twatching ?! "));
        assert!(is_stock_phrase("Спасибо за просмотр."));
        assert!(is_stock_phrase("Дякую за перегляд!"));
        assert!(is_stock_phrase("субтитры сделал dimatorzok"));
        assert!(is_stock_phrase("Продолжение следует…"));
    }

    #[test]
    fn stock_phrase_must_be_the_whole_segment() {
        assert!(!is_stock_phrase("Thank you for watching the build."));
        assert!(!is_stock_phrase("Thank you"));
        assert!(!is_stock_phrase("So, thank you for watching."));
        assert!(!is_stock_phrase("Продолжение следует завтра."));
        assert!(!is_stock_phrase("Thank you for watch"));
        assert!(!is_stock_phrase(""));
        assert!(!is_stock_phrase("..."));
    }

    #[test]
    fn clean_drops_only_the_stock_segments() {
        let got = clean(&[" Today I check.", " I will see you in the next video."]);
        assert_eq!(got, ("Today I check.".into(), true));
        let got = clean(&[" Thanks for watching.", " Hm."]);
        assert_eq!(got, ("Hm.".into(), true));
        let got = clean(&[" Начало.", " Субтитры создавал DimaTorzok", " Конец."]);
        assert_eq!(got, ("Начало. Конец.".into(), true));
    }

    #[test]
    fn clean_keeps_real_text_untouched() {
        assert_eq!(clean(&[" Привет."]), ("Привет.".into(), false));
        let got = clean(&[" I will see you in the next video call.", " Okay."]);
        assert_eq!(
            got,
            ("I will see you in the next video call. Okay.".into(), false)
        );
    }

    #[test]
    fn clean_adds_a_space_only_where_segments_would_glue() {
        assert_eq!(clean(&["One.", "Two."]), ("One. Two.".into(), false));
        assert_eq!(clean(&["One.", " Two."]), ("One. Two.".into(), false));
        assert_eq!(clean(&["One. ", "Two."]), ("One. Two.".into(), false));
        assert_eq!(clean(&["One.\n", "Two."]), ("One.\nTwo.".into(), false));
        assert_eq!(
            clean(&["Thanks for watching", "One.", "Two."]),
            ("One. Two.".into(), true)
        );
    }

    #[test]
    fn clean_of_nothing_or_only_stock_is_empty() {
        assert_eq!(clean::<&str>(&[]), (String::new(), false));
        assert_eq!(
            clean(&[" Thank you for watching!", " Продолжение следует..."]),
            (String::new(), true)
        );
        assert_eq!(clean(&["   "]), (String::new(), false));
    }

    #[test]
    fn join_keeps_stock_phrases_and_glues_like_clean() {
        assert_eq!(
            join(&["Thanks for watching", "One."]),
            "Thanks for watching One."
        );
        assert_eq!(join(&["One.", " Two. ", "Three."]), "One. Two. Three.");
        assert_eq!(join::<&str>(&[]), "");
        assert_eq!(join(&["", "One."]), "One.");
    }
}
