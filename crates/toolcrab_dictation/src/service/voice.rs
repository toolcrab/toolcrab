//! Voice commands: a final chunk whose whole text is a known phrase is done instead of written.
//! Pure; rules over the decoded text, in every language at once.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Command {
    /// Stops the recording, as the stop button does.
    Stop,
    /// A line break in the text.
    NewLine,
    /// An empty line in the text.
    NewParagraph,
    /// Takes the nearest earlier chunk that still gives text (or a break) out of the text.
    DeleteLast,
}

/// One language's phrases: each command with what says it, normalised (`normalize`).
pub type Phrases = &'static [(Command, &'static [&'static str])];

/// The phrases by language code.
const PHRASES: &[(&str, Phrases)] = &[
    (
        "en",
        &[
            (
                Command::Stop,
                &["stop recording", "stop dictation", "end recording"],
            ),
            (Command::NewLine, &["new line"]),
            (Command::NewParagraph, &["new paragraph"]),
            (
                Command::DeleteLast,
                &["delete last", "delete that", "scratch that"],
            ),
        ],
    ),
    (
        "ru",
        &[
            (
                Command::Stop,
                &[
                    "закончить запись",
                    "закончи запись",
                    "стоп запись",
                    "останови запись",
                ],
            ),
            (Command::NewLine, &["новая строка", "с новой строки"]),
            (Command::NewParagraph, &["новый абзац", "с нового абзаца"]),
            (
                Command::DeleteLast,
                &["удали последнее", "удалить последнее"],
            ),
        ],
    ),
    (
        "uk",
        &[
            (
                Command::Stop,
                &[
                    "закінчити запис",
                    "закінчи запис",
                    "стоп запис",
                    "зупини запис",
                ],
            ),
            (Command::NewLine, &["новий рядок", "з нового рядка"]),
            (Command::NewParagraph, &["новий абзац", "з нового абзацу"]),
            (Command::DeleteLast, &["видали останнє", "видалити останнє"]),
        ],
    ),
];

/// The phrases of language `lang` by command, in `Command` order; empty for a language
/// without phrases.
pub fn phrases(lang: &str) -> Phrases {
    PHRASES
        .iter()
        .find(|(code, _)| *code == lang)
        .map_or(&[], |&(_, by_command)| by_command)
}

/// The command `text` says as a whole in any language, ignoring case, punctuation and
/// spacing; `None` for any other text, a phrase with more words around it included.
pub fn command(text: &str) -> Option<Command> {
    let text = normalize(text);
    PHRASES
        .iter()
        .flat_map(|(_, by_command)| by_command.iter())
        .find(|(_, phrases)| phrases.contains(&text.as_str()))
        .map(|&(command, _)| command)
}

/// Lowercase, `ё` → `е` (Whisper writes either), every non-alphanumeric a space, words joined
/// by one space.
fn normalize(text: &str) -> String {
    let mapped: String = text
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'ё' => 'е',
            c if c.is_alphanumeric() => c,
            _ => ' ',
        })
        .collect();
    mapped.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_phrase_of_every_language_is_its_command() {
        let cases: [(&[&str], Command); 4] = [
            (
                &[
                    "stop recording",
                    "stop dictation",
                    "end recording",
                    "закончить запись",
                    "закончи запись",
                    "стоп запись",
                    "останови запись",
                    "закінчити запис",
                    "закінчи запис",
                    "стоп запис",
                    "зупини запис",
                ],
                Command::Stop,
            ),
            (
                &[
                    "new line",
                    "новая строка",
                    "с новой строки",
                    "новий рядок",
                    "з нового рядка",
                ],
                Command::NewLine,
            ),
            (
                &[
                    "new paragraph",
                    "новый абзац",
                    "с нового абзаца",
                    "новий абзац",
                    "з нового абзацу",
                ],
                Command::NewParagraph,
            ),
            (
                &[
                    "delete last",
                    "delete that",
                    "scratch that",
                    "удали последнее",
                    "удалить последнее",
                    "видали останнє",
                    "видалити останнє",
                ],
                Command::DeleteLast,
            ),
        ];
        let mut count = 0;
        for (phrases, want) in cases {
            for phrase in phrases {
                assert_eq!(command(phrase), Some(want), "{phrase}");
                count += 1;
            }
        }
        let listed: usize = PHRASES
            .iter()
            .flat_map(|(_, by_command)| by_command.iter())
            .map(|(_, phrases)| phrases.len())
            .sum();
        assert_eq!(count, listed, "each phrase is checked");
    }

    #[test]
    fn each_language_with_phrases_has_every_command_once_in_order() {
        let order = [
            Command::Stop,
            Command::NewLine,
            Command::NewParagraph,
            Command::DeleteLast,
        ];
        for lang in ["en", "ru", "uk"] {
            let commands: Vec<Command> = phrases(lang).iter().map(|&(c, _)| c).collect();
            assert_eq!(commands, order, "{lang}");
            assert!(phrases(lang).iter().all(|(_, p)| !p.is_empty()), "{lang}");
        }
        assert_eq!(phrases("en")[1], (Command::NewLine, &["new line"][..]));
    }

    #[test]
    fn a_language_without_phrases_or_an_unknown_code_has_none() {
        for lang in ["de", "ja", "", "EN", "xx"] {
            assert!(phrases(lang).is_empty(), "{lang:?}");
        }
    }

    #[test]
    fn case_punctuation_and_spacing_do_not_matter() {
        for text in [
            "New line.",
            " NEW LINE! ",
            "new line…",
            "new\tline",
            "new   line",
            "«New, line»",
            "...new line?!",
        ] {
            assert_eq!(command(text), Some(Command::NewLine), "{text:?}");
        }
        assert_eq!(command("Стоп, запись."), Some(Command::Stop));
        assert_eq!(command("З нового рядка!"), Some(Command::NewLine));
        assert_eq!(command("Видали останнє…"), Some(Command::DeleteLast));
    }

    #[test]
    fn yo_counts_as_ye() {
        assert_eq!(command("Удали послёднее."), Some(Command::DeleteLast));
        assert_eq!(command("УДАЛИ ПОСЛЁДНЕЕ"), Some(Command::DeleteLast));
    }

    #[test]
    fn only_the_whole_text_is_a_command() {
        for text in [
            "please new line",
            "new line please",
            "Новая строка тут.",
            "А закончить запись",
            "stop",
            "new",
            "newline",
            "new lines",
            "стоп записи",
        ] {
            assert_eq!(command(text), None, "{text:?}");
        }
    }

    #[test]
    fn empty_or_punctuation_only_text_is_no_command() {
        for text in ["", " ", "\n", ".", "…!?", " , . "] {
            assert_eq!(command(text), None, "{text:?}");
        }
    }
}
