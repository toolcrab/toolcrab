//! The languages read, their codes and the sample sentence of each.

use toolcrab_tts::Language;

/// The languages read, by the code `default_language` stores: those with voices
/// ([`toolcrab_tts::voices`]).
pub const LANGUAGES: [(&str, Language); 8] = [
    ("en", Language::En),
    ("de", Language::De),
    ("es", Language::Es),
    ("fr", Language::Fr),
    ("it", Language::It),
    ("pt", Language::Pt),
    ("ru", Language::Ru),
    ("uk", Language::Uk),
];

/// The sentence `read_aloud.play_sample` reads in each language, in the order of [`LANGUAGES`].
const SAMPLES: [&str; LANGUAGES.len()] = [
    "Hello! This is how I sound when I read a text aloud for you.",
    "Hallo! So klinge ich, wenn ich dir einen Text vorlese.",
    "¡Hola! Así sueno cuando te leo un texto en voz alta.",
    "Bonjour ! Voici ma voix quand je vous lis un texte.",
    "Ciao! Ecco come suono quando ti leggo un testo ad alta voce.",
    "Olá! É assim que eu soo quando leio um texto em voz alta para você.",
    "Привет! Вот так звучит мой голос, когда я читаю вам текст вслух.",
    "Привіт! Ось так звучить мій голос, коли я читаю вам текст уголос.",
];

/// The sample sentence of `code`, a code of [`LANGUAGES`].
pub fn sample(code: &str) -> &'static str {
    LANGUAGES
        .iter()
        .zip(SAMPLES)
        .find(|((known, _), _)| *known == code)
        .map(|(_, text)| text)
        .expect("a code of LANGUAGES")
}

/// The language of a code of [`LANGUAGES`]; English for any other.
pub fn language_of(code: &str) -> Language {
    LANGUAGES
        .iter()
        .find(|(known, _)| *known == code)
        .map_or(Language::En, |(_, language)| *language)
}

/// The inverse of [`language_of`]: the code of `language` in [`LANGUAGES`]; `None` for a
/// language without a voice.
pub fn code_of(language: Language) -> Option<&'static str> {
    LANGUAGES
        .iter()
        .find(|(_, known)| *known == language)
        .map(|(code, _)| *code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_language_has_its_sample_in_its_order() {
        for (i, (code, _)) in LANGUAGES.into_iter().enumerate() {
            assert_eq!(sample(code), SAMPLES[i]);
            let text = SAMPLES[i];
            assert!((20..=80).contains(&text.chars().count()), "{code}: short");
            assert!(text.ends_with('.'), "{code}");
        }
        let cyrillic = |text: &str| text.chars().any(|c| ('а'..='я').contains(&c));
        assert!(cyrillic(sample("ru")) && cyrillic(sample("uk")));
        assert!(sample("uk").contains('і') && !sample("ru").contains('і'));
    }

    #[test]
    fn every_language_with_a_voice_round_trips_through_its_code() {
        for (code, language) in LANGUAGES {
            assert_eq!(language_of(code), language, "{code}");
            assert_eq!(code_of(language), Some(code), "{code}");
        }
        for language in [Language::Other, Language::Ja, Language::Tr] {
            assert_eq!(code_of(language), None, "{language:?}: no voice");
        }
    }
}
