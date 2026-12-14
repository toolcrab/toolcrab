//! What the text model is told for a text action: the language placeholders of an instruction
//! filled with English language names, the user message around the text, and why a run gave no
//! text.

use std::fmt;

use icu_properties::CodePointMapData;
use icu_properties::props::{GeneralCategory, GeneralCategoryGroup, Script};

/// Why a rewrite gave no text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RewriteError {
    /// The model is not there.
    NoModel,
    /// The text and the instruction do not fit the model's context.
    TooLong,
    /// `cancel` was set.
    Cancelled,
    /// The model answered nothing but whitespace.
    Empty,
    /// The shared memory budget had no room for the model.
    NoRoom(toolcrab_engine_kit::NoRoom),
    /// The engine failed; its reason.
    Failed(String),
}

impl fmt::Display for RewriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoModel => f.write_str("the text model is not there"),
            Self::TooLong => f.write_str("the text is too long for the text model"),
            Self::Cancelled => f.write_str("cancelled"),
            Self::Empty => f.write_str("the text model gave no text"),
            Self::NoRoom(refused) => write!(f, "the text model did not load: {refused}"),
            Self::Failed(why) => write!(f, "the text model failed: {why}"),
        }
    }
}

impl std::error::Error for RewriteError {}

/// The rewrite error of an engine error.
pub fn rewrite_error(error: toolcrab_llm::Error) -> RewriteError {
    use toolcrab_llm::Error as E;
    match error {
        E::ModelMissing(_) | E::ModelUnreadable { .. } => RewriteError::NoModel,
        E::TooLong { .. } => RewriteError::TooLong,
        E::Cancelled => RewriteError::Cancelled,
        E::NoRoom(refused) => RewriteError::NoRoom(refused),
        error @ (E::Unfinished { .. } | E::OutOfMemory | E::Engine(_)) => {
            RewriteError::Failed(error.to_string())
        }
    }
}

/// The placeholder in an instruction for the language of the text (`fill`).
pub const LANG: &str = "{LANG}";
/// The placeholder in an instruction for the language a translation is written in.
pub const TARGET: &str = "{TARGET}";
/// What `LANG` becomes when the language of the text is not known for sure (`language_name`).
pub const UNKNOWN_LANGUAGE: &str = "the language of the transcript";

const LATIN: &[Script] = &[Script::Latin];
const CYRILLIC: &[Script] = &[Script::Cyrillic];
const ARABIC: &[Script] = &[Script::Arabic];

/// The English name of each language `toolcrab_speech::languages::LANGUAGES` offers and the
/// scripts it is written in.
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

/// The English name of `lang` for an instruction on `text`; `UNKNOWN_LANGUAGE` without `lang`,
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

/// `instruction` with every `LANG` replaced by the English name of `source` (`UNKNOWN_LANGUAGE`
/// without one) and, with a `target` code, every `TARGET` by its English name. `source` is
/// already checked against the text (`source_language`).
pub fn fill(instruction: &str, source: Option<&str>, target: Option<&str>) -> String {
    let name = source.map_or(UNKNOWN_LANGUAGE, english_name);
    let filled = instruction.trim().replace(LANG, name);
    match target {
        Some(code) => filled.replace(TARGET, english_name(code)),
        None => filled,
    }
}

/// The user message of a rewrite of `text`.
pub fn message(text: &str) -> String {
    format!("<text>\n{text}\n</text>")
}
