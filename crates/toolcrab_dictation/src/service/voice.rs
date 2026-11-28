//! Voice commands: a final chunk whose text ends with a known phrase does the command; the
//! words before the phrase stay text.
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

/// One language's phrases: each command with what says it, as normalised words (`words`)
/// joined by one space.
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

/// A command said at the end of a text, and what was said before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Said<'a> {
    pub command: Command,
    /// The text before the phrase as written, without the spaces and the dangling comma,
    /// semicolon, colon, dash or opening quote or bracket that led into it; empty when the
    /// phrase is the only words of the text.
    pub before: &'a str,
    /// The text from the phrase's first word to the end.
    pub phrase: &'a str,
}

/// The command whose phrase, in any language, ends `text` on whole words, ignoring case,
/// punctuation and spacing; the phrase with the most words wins. `None` when no phrase ends
/// the text, a phrase at its start or in its middle included.
pub fn command(text: &str) -> Option<Said<'_>> {
    let words = words(text);
    let (command, len) = PHRASES
        .iter()
        .flat_map(|(_, by_command)| by_command.iter())
        .flat_map(|&(command, phrases)| phrases.iter().map(move |p| (command, *p)))
        .filter_map(|(command, phrase)| {
            let len = phrase.split(' ').count();
            let tail = words.len().checked_sub(len)?;
            let ends = words[tail..]
                .iter()
                .map(|w| w.1.as_str())
                .eq(phrase.split(' '));
            ends.then_some((command, len))
        })
        .max_by_key(|&(_, len)| len)?;
    let at = words[words.len() - len].0;
    let before = if len == words.len() {
        ""
    } else {
        text[..at].trim_end_matches(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    ',' | ';' | ':' | '-' | '–' | '—' | '«' | '"' | '“' | '„' | '(' | '['
                )
        })
    };
    Some(Said {
        command,
        before,
        phrase: &text[at..],
    })
}

/// The words of `text` (runs of letters and digits) with their byte offsets, normalised:
/// lowercase, `ё` → `е` (Whisper writes either).
fn words(text: &str) -> Vec<(usize, String)> {
    let mut out: Vec<(usize, String)> = Vec::new();
    let mut open = false;
    for (at, c) in text.char_indices() {
        if !c.is_alphanumeric() {
            open = false;
            continue;
        }
        if !open {
            out.push((at, String::new()));
            open = true;
        }
        if let Some((_, word)) = out.last_mut() {
            word.extend(c.to_lowercase().map(|c| if c == 'ё' { 'е' } else { c }));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The command `text` says as a whole.
    fn whole(text: &str) -> Option<Command> {
        command(text)
            .filter(|said| said.before.is_empty())
            .map(|said| said.command)
    }

    /// The text before the command `text` ends with, and the command.
    fn ends(text: &str) -> Option<(&str, Command)> {
        command(text).map(|said| (said.before, said.command))
    }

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
                assert_eq!(whole(phrase), Some(want), "{phrase}");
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
            assert_eq!(whole(text), Some(Command::NewLine), "{text:?}");
        }
        assert_eq!(whole("Стоп, запись."), Some(Command::Stop));
        assert_eq!(whole("З нового рядка!"), Some(Command::NewLine));
        assert_eq!(whole("Видали останнє…"), Some(Command::DeleteLast));
    }

    #[test]
    fn yo_counts_as_ye() {
        assert_eq!(whole("Удали послёднее."), Some(Command::DeleteLast));
        assert_eq!(whole("УДАЛИ ПОСЛЁДНЕЕ"), Some(Command::DeleteLast));
    }

    #[test]
    fn a_phrase_at_the_start_in_the_middle_or_inside_a_word_is_no_command() {
        for text in [
            "new line please",
            "Новая строка тут.",
            "Стоп запись, ага.",
            "a new line here",
            "stop",
            "new",
            "newline",
            "new lines",
            "стоп записи",
            "anew line",
            "Это подстрока, новаястрока.",
            "новая подстрока",
            "з нового рядкаа",
        ] {
            assert_eq!(command(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_phrase_that_ends_the_text_is_its_command_and_the_words_before_stay() {
        assert_eq!(
            ends("Some words, новая строка."),
            Some(("Some words", Command::NewLine))
        );
        assert_eq!(
            ends("Ну все, новый абзац"),
            Some(("Ну все", Command::NewParagraph))
        );
        assert_eq!(
            ends("Это лишнее, удали последнее."),
            Some(("Это лишнее", Command::DeleteLast))
        );
        assert_eq!(
            ends("Вот и всё. Закончить запись!"),
            Some(("Вот и всё.", Command::Stop))
        );
        assert_eq!(
            ends("Перший рядок, з нового рядка."),
            Some(("Перший рядок", Command::NewLine))
        );
        assert_eq!(
            ends("Це зайве — видали останнє"),
            Some(("Це зайве", Command::DeleteLast))
        );
        assert_eq!(
            ends("That's it, stop recording."),
            Some(("That's it", Command::Stop))
        );
        assert_eq!(ends("please new line"), Some(("please", Command::NewLine)));
    }

    #[test]
    fn sentence_punctuation_before_the_phrase_stays_and_dangling_marks_go() {
        for (text, before) in [
            ("Привет, новая строка.", "Привет"),
            ("Привет. Новая строка.", "Привет."),
            ("Привет! новая строка", "Привет!"),
            ("Правда? New line.", "Правда?"),
            ("Ну… новая строка", "Ну…"),
            ("Итак: новая строка", "Итак"),
            ("Итак; новая строка", "Итак"),
            ("Да - новая строка", "Да"),
            ("Да — новая строка", "Да"),
            ("Он сказал «новая строка»", "Он сказал"),
            ("Список (новая строка)", "Список"),
            ("Привет,новая строка", "Привет"),
            ("Привет \n новая строка", "Привет"),
        ] {
            assert_eq!(ends(text), Some((before, Command::NewLine)), "{text:?}");
        }
    }

    #[test]
    fn the_phrase_part_is_the_text_from_its_first_word() {
        let said = command("Привет, Новая  строка!").unwrap();
        assert_eq!(said.phrase, "Новая  строка!");
        let said = command("«Новая строка»").unwrap();
        assert_eq!((said.before, said.phrase), ("", "Новая строка»"));
    }

    #[test]
    fn case_and_yo_do_not_matter_at_the_end_either() {
        assert_eq!(
            ends("Лишнее, УДАЛИ ПОСЛЁДНЕЕ."),
            Some(("Лишнее", Command::DeleteLast))
        );
        assert_eq!(ends("Ёлка, Новая Строка"), Some(("Ёлка", Command::NewLine)));
    }

    #[test]
    fn empty_or_punctuation_only_text_is_no_command() {
        for text in ["", " ", "\n", ".", "…!?", " , . "] {
            assert_eq!(command(text), None, "{text:?}");
        }
    }
}
