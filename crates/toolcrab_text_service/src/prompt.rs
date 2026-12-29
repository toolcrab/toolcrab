//! What the text model is told for a text action: the language placeholders of an instruction
//! filled with English language names, the user message around the text, and why a run gave no
//! text.

use icu_properties::CodePointMapData;
use icu_properties::props::{GeneralCategory, GeneralCategoryGroup, Script};
pub use toolcrab_engine_kit::RewriteError;

/// The rewrite error of an engine error; an answer cut at its bound keeps its text
/// ([`RewriteError::Cut`]) unless it is blank.
pub fn rewrite_error(error: toolcrab_llm::Error) -> RewriteError {
    use toolcrab_llm::Error as E;
    match error {
        E::ModelMissing(_) | E::ModelUnreadable { .. } => RewriteError::NoModel,
        E::TooLong { .. } => RewriteError::TooLong,
        E::Cancelled => RewriteError::Cancelled,
        E::NoRoom(refused) => RewriteError::NoRoom(refused),
        E::Unfinished { partial } if !partial.trim().is_empty() => RewriteError::Cut(partial),
        E::OutOfMemory => RewriteError::OutOfMemory,
        error @ (E::Unfinished { .. } | E::Engine(_)) => RewriteError::Failed(error.to_string()),
    }
}

/// The placeholder in an instruction for the language of the text ([`fill`]).
pub const LANG: &str = "{LANG}";
/// The placeholder in an instruction for the language a translation is written in.
pub const TARGET: &str = "{TARGET}";
/// What [`LANG`] becomes when the language of the text is not known for sure
/// ([`language_name`]).
pub const UNKNOWN_LANGUAGE: &str = "the language of the text";

const LATIN: &[Script] = &[Script::Latin];
const CYRILLIC: &[Script] = &[Script::Cyrillic];
const ARABIC: &[Script] = &[Script::Arabic];

/// The English name of each language dictation offers and the scripts it is written in.
pub const ENGLISH_NAMES: &[(&str, &str, &[Script])] = &[
    ("es", "Spanish", LATIN),
    ("it", "Italian", LATIN),
    ("en", "English", LATIN),
    ("pt", "Portuguese", LATIN),
    ("de", "German", LATIN),
    (
        "ja",
        "Japanese",
        &[Script::Han, Script::Hiragana, Script::Katakana],
    ),
    ("ru", "Russian", CYRILLIC),
    ("pl", "Polish", LATIN),
    ("fr", "French", LATIN),
    ("ca", "Catalan", LATIN),
    ("nl", "Dutch", LATIN),
    ("id", "Indonesian", LATIN),
    ("tr", "Turkish", LATIN),
    ("ms", "Malay", LATIN),
    ("uk", "Ukrainian", CYRILLIC),
    ("sv", "Swedish", LATIN),
    ("vi", "Vietnamese", LATIN),
    ("no", "Norwegian", LATIN),
    ("fi", "Finnish", LATIN),
    ("th", "Thai", &[Script::Thai]),
    ("ko", "Korean", &[Script::Hangul, Script::Han]),
    ("ro", "Romanian", LATIN),
    ("sk", "Slovak", LATIN),
    ("tl", "Tagalog", LATIN),
    ("hr", "Croatian", LATIN),
    ("da", "Danish", LATIN),
    ("cs", "Czech", LATIN),
    ("ar", "Arabic", ARABIC),
    ("bg", "Bulgarian", CYRILLIC),
    ("el", "Greek", &[Script::Greek]),
    ("gl", "Galician", LATIN),
    ("zh", "Chinese", &[Script::Han]),
    ("mk", "Macedonian", CYRILLIC),
    ("ta", "Tamil", &[Script::Tamil]),
    ("bs", "Bosnian", LATIN),
    ("hu", "Hungarian", LATIN),
    ("ur", "Urdu", ARABIC),
    ("et", "Estonian", LATIN),
    ("hi", "Hindi", &[Script::Devanagari]),
    ("sl", "Slovenian", LATIN),
    ("lv", "Latvian", LATIN),
    ("az", "Azerbaijani", LATIN),
    ("sr", "Serbian", &[Script::Cyrillic, Script::Latin]),
    ("he", "Hebrew", &[Script::Hebrew]),
];

/// The English name of Whisper language `code`; the code itself for one not offered.
pub fn english_name(code: &str) -> &str {
    ENGLISH_NAMES
        .iter()
        .find(|(known, ..)| *known == code)
        .map_or(code, |(_, name, _)| name)
}

/// The English name of `lang` for an instruction on `text`; [`UNKNOWN_LANGUAGE`] without `lang`,
/// for a language not offered, or unless more than half of the letters of `text` are in a
/// script of `lang`: a misheard tag would make the model translate.
pub fn language_name<'a>(lang: Option<&'a str>, text: &str) -> &'a str {
    let found = lang.and_then(|code| ENGLISH_NAMES.iter().find(|(known, ..)| *known == code));
    match found {
        Some((_, name, scripts)) if mostly_in(text, scripts) => name,
        _ => UNKNOWN_LANGUAGE,
    }
}

/// Whether more than half of the letters of `text` that belong to a script are in `scripts`.
fn mostly_in(text: &str, scripts: &[Script]) -> bool {
    let category = CodePointMapData::<GeneralCategory>::new();
    let script = CodePointMapData::<Script>::new();
    let (mut letters, mut inside) = (0usize, 0usize);
    for c in text.chars() {
        let of = script.get(c);
        if GeneralCategoryGroup::Letter.contains(category.get(c))
            && of != Script::Common
            && of != Script::Inherited
        {
            letters += 1;
            inside += usize::from(scripts.contains(&of));
        }
    }
    inside * 2 > letters
}

/// `tagged` when it is an offered language and more than half of the letters of `text` are in
/// its scripts, else `None`.
pub fn source_language(tagged: Option<&str>, text: &str) -> Option<&'static str> {
    let code = tagged?;
    let (known, _, scripts) = ENGLISH_NAMES.iter().find(|(known, ..)| *known == code)?;
    mostly_in(text, scripts).then_some(known)
}

/// `code` when it is an offered language (a code of [`ENGLISH_NAMES`]), else `None`.
pub fn offered(code: &str) -> Option<&'static str> {
    ENGLISH_NAMES
        .iter()
        .find(|(known, ..)| *known == code)
        .map(|(known, ..)| *known)
}

/// The languages a translation may be written in, most wanted first: `remembered` (the user's
/// last pick) when it is an offered language, then each of `languages` (language subtags, most
/// preferred first) that is one, `nb` / `nn` read as `no`, `fil` as `tl`, `iw` as `he`, `in` as
/// `id`; no language twice.
pub fn target_candidates(remembered: Option<&str>, languages: &[String]) -> Vec<&'static str> {
    let subtags = languages.iter().map(|subtag| match subtag.as_str() {
        "nb" | "nn" => "no",
        "fil" => "tl",
        "iw" => "he",
        "in" => "id",
        other => other,
    });
    let mut candidates = Vec::new();
    for code in remembered
        .and_then(offered)
        .into_iter()
        .chain(subtags.filter_map(offered))
    {
        if !candidates.contains(&code) {
            candidates.push(code);
        }
    }
    candidates
}

/// The language to translate `text` into: the first of `candidates` that is not the language
/// of the text; `None` when there is none (the user chooses). `detected` is the language of the
/// text when it is known for sure; without it, the first candidate whose scripts the text is not
/// mostly in, else the first candidate (an instruction returns a text already in the target
/// unchanged).
pub fn target(
    candidates: &[&'static str],
    detected: Option<&str>,
    text: &str,
) -> Option<&'static str> {
    let first = *candidates.first()?;
    match detected {
        Some(code) => candidates.iter().copied().find(|known| *known != code),
        None => Some(
            candidates
                .iter()
                .copied()
                .find(|code| {
                    ENGLISH_NAMES
                        .iter()
                        .any(|(known, _, scripts)| known == code && !mostly_in(text, scripts))
                })
                .unwrap_or(first),
        ),
    }
}

/// `instruction`, trimmed, with every [`LANG`] replaced by the English name of `source`
/// ([`UNKNOWN_LANGUAGE`] without one) and, with a `target` code, every [`TARGET`] by its English
/// name. `source` is already checked against the text ([`source_language`]).
pub fn fill(instruction: &str, source: Option<&str>, target: Option<&str>) -> String {
    let name = source.map_or(UNKNOWN_LANGUAGE, english_name);
    let filled = instruction.trim().replace(LANG, name);
    match target {
        Some(code) => filled.replace(TARGET, english_name(code)),
        None => filled,
    }
}

/// A text of more sentences than this is long ([`is_long`]).
pub const LONG_SENTENCES: usize = 10;
/// A text of more characters than this is long ([`is_long`]), whatever its sentences: one without
/// marks to count by is not taken for short.
pub const LONG_CHARS: usize = 1500;

/// The sentences of `text`: each end is a run of `.`, `!`, `?`, `…`, `。`, `！`, `？` followed by
/// white space or the end of the text ("3.8" ends none).
pub fn sentences(text: &str) -> usize {
    let end = |c: char| matches!(c, '.' | '!' | '?' | '…' | '。' | '！' | '？');
    let mut chars = text.chars().peekable();
    let mut count = 0;
    while let Some(c) = chars.next() {
        if end(c) && chars.peek().is_none_or(|next| next.is_whitespace()) {
            count += 1;
        }
    }
    count
}

/// Whether `text` is long: more than [`LONG_SENTENCES`] sentences or [`LONG_CHARS`] characters.
pub fn is_long(text: &str) -> bool {
    sentences(text) > LONG_SENTENCES || text.chars().count() > LONG_CHARS
}

/// The user message of a rewrite of `text`.
pub fn message(text: &str) -> String {
    format!("<text>\n{text}\n</text>")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name, the text, its detected language, the candidates, the target.
    type TargetCase = (
        &'static str,
        &'static str,
        Option<&'static str>,
        &'static [&'static str],
        Option<&'static str>,
    );

    /// A name, the remembered pick, the language subtags, the candidates.
    type CandidatesCase = (
        &'static str,
        Option<&'static str>,
        &'static [&'static str],
        &'static [&'static str],
    );

    fn tags(subtags: &[&str]) -> Vec<String> {
        subtags.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn target_is_the_first_candidate_not_in_the_language_of_the_text() {
        const RUSSIAN: &str = "Отправь мне отчёт до пятницы.";
        const UKRAINIAN: &str = "Надішли мені звіт до п'ятниці.";
        const ENGLISH: &str = "Send me the report by Friday.";
        const GERMAN: &str = "Schick mir den Bericht bis Freitag.";
        const BELARUSIAN: &str = "Дашлі мне справаздачу да пятніцы.";
        let cases: [TargetCase; 14] = [
            (
                "russian, en first",
                RUSSIAN,
                Some("ru"),
                &["en", "ru"],
                Some("en"),
            ),
            (
                "russian, ru first",
                RUSSIAN,
                Some("ru"),
                &["ru", "en"],
                Some("en"),
            ),
            (
                "ukrainian, ru first",
                UKRAINIAN,
                Some("uk"),
                &["ru", "uk"],
                Some("ru"),
            ),
            (
                "english, de first",
                ENGLISH,
                Some("en"),
                &["de", "en"],
                Some("de"),
            ),
            (
                "german, de first",
                GERMAN,
                Some("de"),
                &["de", "en"],
                Some("en"),
            ),
            ("english, only en", ENGLISH, Some("en"), &["en"], None),
            ("russian, only ru", RUSSIAN, Some("ru"), &["ru"], None),
            ("no candidates", RUSSIAN, Some("ru"), &[], None),
            (
                "not offered excludes nothing",
                BELARUSIAN,
                Some("be"),
                &["ru", "en"],
                Some("ru"),
            ),
            (
                "unknown latin, other script next",
                "Hello there",
                None,
                &["en", "ru"],
                Some("ru"),
            ),
            (
                "unknown cyrillic, other script next",
                "Привет, как дела?",
                None,
                &["ru", "en"],
                Some("en"),
            ),
            (
                "unknown, all share the script",
                "Hello there",
                None,
                &["en", "de"],
                Some("en"),
            ),
            (
                "unknown, no letters",
                "12 345",
                None,
                &["en", "ru"],
                Some("en"),
            ),
            ("unknown, no candidates", "Hello there", None, &[], None),
        ];
        for (name, text, detected, candidates, want) in cases {
            assert_eq!(target(candidates, detected, text), want, "{name}");
        }
    }

    #[test]
    fn target_candidates_put_the_remembered_first_and_keep_offered_languages_once() {
        let cases: [CandidatesCase; 11] = [
            (
                "remembered first",
                Some("de"),
                &["en", "ru"],
                &["de", "en", "ru"],
            ),
            ("remembered not a code", Some("xx"), &["en"], &["en"]),
            ("remembered a tag", Some("pt-BR"), &["en"], &["en"]),
            ("remembered auto", Some("auto"), &["en"], &["en"]),
            ("remembered empty", Some(""), &["en"], &["en"]),
            ("a language twice", None, &["en", "en", "ru"], &["en", "ru"]),
            (
                "remembered among the languages",
                Some("ru"),
                &["ru", "en"],
                &["ru", "en"],
            ),
            (
                "mapped subtags",
                None,
                &["nb", "fil", "iw", "in", "nn"],
                &["no", "tl", "he", "id"],
            ),
            (
                "unknown and empty subtags",
                None,
                &["xx", "", "be", "en"],
                &["en"],
            ),
            ("nothing", None, &[], &[]),
            ("no remembered", None, &["uk"], &["uk"]),
        ];
        for (name, remembered, languages, want) in cases {
            assert_eq!(
                target_candidates(remembered, &tags(languages)),
                want,
                "{name}"
            );
        }
    }

    #[test]
    fn offered_is_a_code_of_the_table() {
        assert_eq!(offered("uk"), Some("uk"));
        assert_eq!(offered("be"), None);
        assert_eq!(offered(""), None);
    }

    #[test]
    fn sentences_end_at_a_run_of_marks_before_white_space_or_the_end() {
        let cases = [
            ("plain", "One. Two! Three?", 3),
            ("a run", "Really?! Yes... Fine…", 3),
            (
                "a number and an abbreviation",
                "It costs 3.8 euros, e.g.x here.",
                1,
            ),
            ("full-width", "今日は。 明日は！ 本当？", 3),
            ("a line break", "One.\nTwo.", 2),
            ("no marks", "words without any marks at all", 0),
            ("empty", "", 0),
        ];
        for (name, text, want) in cases {
            assert_eq!(sentences(text), want, "{name}");
        }
    }

    #[test]
    fn a_text_is_long_past_ten_sentences_or_the_character_floor() {
        let of = |n: usize| "A short one here. ".repeat(n);
        let words = |chars: usize| "word ".repeat(chars / 5);
        let cases = [
            ("10 sentences", of(LONG_SENTENCES), false),
            ("11 sentences", of(LONG_SENTENCES + 1), true),
            ("no marks, under the floor", words(LONG_CHARS), false),
            ("no marks, over the floor", words(LONG_CHARS + 5), true),
        ];
        for (name, text, want) in cases {
            assert_eq!(is_long(&text), want, "{name}");
        }
    }
}
