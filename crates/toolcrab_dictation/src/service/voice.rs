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

/// The phrases, normalised (`normalize`), in English, Russian and Ukrainian.
const PHRASES: &[(&str, Command)] = &[
    ("stop recording", Command::Stop),
    ("stop dictation", Command::Stop),
    ("end recording", Command::Stop),
    ("new line", Command::NewLine),
    ("new paragraph", Command::NewParagraph),
    ("delete last", Command::DeleteLast),
    ("delete that", Command::DeleteLast),
    ("scratch that", Command::DeleteLast),
    ("закончить запись", Command::Stop),
    ("закончи запись", Command::Stop),
    ("стоп запись", Command::Stop),
    ("останови запись", Command::Stop),
    ("новая строка", Command::NewLine),
    ("с новой строки", Command::NewLine),
    ("новый абзац", Command::NewParagraph),
    ("с нового абзаца", Command::NewParagraph),
    ("удали последнее", Command::DeleteLast),
    ("удалить последнее", Command::DeleteLast),
    ("закінчити запис", Command::Stop),
    ("закінчи запис", Command::Stop),
    ("стоп запис", Command::Stop),
    ("зупини запис", Command::Stop),
    ("новий рядок", Command::NewLine),
    ("з нового рядка", Command::NewLine),
    ("новий абзац", Command::NewParagraph),
    ("з нового абзацу", Command::NewParagraph),
    ("видали останнє", Command::DeleteLast),
    ("видалити останнє", Command::DeleteLast),
];

/// The command `text` says as a whole, ignoring case, punctuation and spacing; `None` for any
/// other text, a phrase with more words around it included.
pub fn command(text: &str) -> Option<Command> {
    let text = normalize(text);
    PHRASES
        .iter()
        .find(|(phrase, _)| *phrase == text)
        .map(|&(_, command)| command)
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
        assert_eq!(count, PHRASES.len(), "each phrase is checked");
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
