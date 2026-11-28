//! Voice commands: a final chunk whose text ends with a known phrase does the command; the
//! words before the phrase stay text.
//! Pure; rules over the decoded text, in every language at once. The phrases ship in
//! `phrases.tsv`, one `lang<TAB>command<TAB>phrase` per line, each phrase spelled as the speech
//! model was seen to write it (compared in `normalize` form); a language's first phrase of a
//! command is its main one. The user's own phrases (`UserPhrase`) take part like these.

use std::sync::OnceLock;

use icu_normalizer::ComposingNormalizerBorrowed;
use icu_properties::CodePointMapData;
use icu_properties::props::{GeneralCategory, GeneralCategoryGroup};
use serde::{Deserialize, Serialize};

const PHRASES: &str = include_str!("phrases.tsv");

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

impl Command {
    pub const ALL: [Command; 4] = [
        Command::Stop,
        Command::NewLine,
        Command::NewParagraph,
        Command::DeleteLast,
    ];

    /// The name in `phrases.tsv`, in commands and in the user's file.
    pub fn key(self) -> &'static str {
        match self {
            Command::Stop => "stop",
            Command::NewLine => "new_line",
            Command::NewParagraph => "new_paragraph",
            Command::DeleteLast => "delete_last",
        }
    }

    /// The command named `key` (`Command::key`).
    pub fn from_key(key: &str) -> Option<Command> {
        Command::ALL.into_iter().find(|c| c.key() == key)
    }
}

/// The longest phrase of the user's, in characters after trimming and joining its spaces.
pub const MAX_PHRASE_CHARS: usize = 60;

/// A phrase the user added for a command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserPhrase {
    pub command: Command,
    /// As typed, trimmed, each run of whitespace one space.
    pub phrase: String,
}

/// Why a phrase of the user's is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhraseError {
    /// No letter or digit.
    Empty,
    /// Longer than `MAX_PHRASE_CHARS` characters.
    TooLong,
    /// One short word (`long_enough`): said in passing, it would do the command.
    TooShort,
    /// Already says this other command, built in or the user's.
    Taken(Command),
    /// Already says this command.
    Twice,
}

/// One language's phrases: each command with what says it, main phrase first, as written.
pub type Phrases = &'static [(Command, Vec<&'static str>)];

/// One line of `phrases.tsv`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Line {
    lang: &'static str,
    command: Command,
    phrase: &'static str,
}

/// The lines of `text`, empty ones skipped; the number of the first line that is not
/// `lang<TAB>command<TAB>phrase` with a known command and a non-empty phrase.
fn parse(text: &'static str) -> Result<Vec<Line>, usize> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.is_empty())
        .map(|(i, line)| {
            let mut fields = line.split('\t');
            let (Some(lang), Some(key), Some(phrase), None) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                return Err(i + 1);
            };
            match Command::from_key(key) {
                Some(command) if !lang.is_empty() && !phrase.is_empty() => Ok(Line {
                    lang,
                    command,
                    phrase,
                }),
                _ => Err(i + 1),
            }
        })
        .collect()
}

type ByCommand = Vec<(Command, Vec<&'static str>)>;

struct Table {
    lines: Vec<Line>,
    /// Each line's phrase in `normalize` form.
    keys: Vec<String>,
    /// Each language in the file's order with its commands in `Command` order.
    by_lang: Vec<(&'static str, ByCommand)>,
}

fn table() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| {
        let lines = parse(PHRASES).expect("the built-in voice phrases parse");
        let mut langs: Vec<&'static str> = Vec::new();
        for line in &lines {
            if !langs.contains(&line.lang) {
                langs.push(line.lang);
            }
        }
        let by_lang = langs
            .into_iter()
            .map(|lang| {
                let by_command = Command::ALL
                    .into_iter()
                    .map(|command| {
                        let said = lines
                            .iter()
                            .filter(|l| l.lang == lang && l.command == command)
                            .map(|l| l.phrase)
                            .collect::<Vec<_>>();
                        (command, said)
                    })
                    .filter(|(_, said)| !said.is_empty())
                    .collect();
                (lang, by_command)
            })
            .collect();
        let keys = lines.iter().map(|l| normalize(l.phrase)).collect();
        Table {
            lines,
            keys,
            by_lang,
        }
    })
}

/// The phrases of language `lang` by command, in `Command` order; empty for a language
/// without phrases.
pub fn phrases(lang: &str) -> Phrases {
    table()
        .by_lang
        .iter()
        .find(|(code, _)| *code == lang)
        .map_or(&[], |(_, by_command)| by_command.as_slice())
}

/// A command said at the end of a text, and what was said before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Said<'a> {
    pub command: Command,
    /// The text before the phrase as written, without the spaces and the dangling comma,
    /// semicolon, colon, dash or opening quote or bracket that led into it; empty when the
    /// phrase is the only words of the text.
    pub before: &'a str,
    /// The text from the phrase's first letter to the end.
    pub phrase: &'a str,
}

/// The command whose phrase, built in in any language or one of `own`, ends `text`, ignoring
/// case, punctuation, spacing and the usual spelling variants (`normalize`); the phrase that
/// covers the most text wins. `None` when no phrase ends the text, a phrase at its start or in
/// its middle included.
pub fn command<'t>(text: &'t str, own: &[UserPhrase]) -> Option<Said<'t>> {
    let table = table();
    let keys = table.keys.iter().map(String::as_str);
    let own: Vec<(Command, String)> = own
        .iter()
        .map(|p| (p.command, normalize(&p.phrase)))
        .collect();
    let own = own.iter().map(|(command, key)| (*command, key.as_str()));
    said(
        text,
        table.lines.iter().map(|l| l.command).zip(keys).chain(own),
    )
}

/// A phrase of one word is safe only when long: at least 8 letters, or 2 in a script with
/// syllables or words in one sign (Chinese, Japanese, Korean, Thai, …).
fn long_enough(key: &str) -> bool {
    let dense = |c: char| unspaced(c) || ('\u{ac00}'..='\u{d7a3}').contains(&c);
    let shortest = if key.chars().any(dense) { 2 } else { 8 };
    key.contains(' ') || key.chars().count() >= shortest
}

/// The command that phrase `key` (`normalize` form) says already, built in or in `own`.
fn meaning(key: &str, own: &[UserPhrase]) -> Option<Command> {
    let table = table();
    table
        .keys
        .iter()
        .zip(&table.lines)
        .find(|(k, _)| *k == key)
        .map(|(_, l)| l.command)
        .or_else(|| {
            own.iter()
                .find(|p| normalize(&p.phrase) == key)
                .map(|p| p.command)
        })
}

/// Adds `phrase` for `command` at the end of `own`, or why it is refused; the entry.
pub fn add(
    own: &mut Vec<UserPhrase>,
    command: Command,
    phrase: &str,
) -> Result<UserPhrase, PhraseError> {
    let phrase = phrase.split_whitespace().collect::<Vec<_>>().join(" ");
    let key = normalize(&phrase);
    if key.is_empty() {
        return Err(PhraseError::Empty);
    }
    if phrase.chars().count() > MAX_PHRASE_CHARS {
        return Err(PhraseError::TooLong);
    }
    if !long_enough(&key) {
        return Err(PhraseError::TooShort);
    }
    match meaning(&key, own) {
        Some(known) if known == command => Err(PhraseError::Twice),
        Some(other) => Err(PhraseError::Taken(other)),
        None => {
            let entry = UserPhrase { command, phrase };
            own.push(entry.clone());
            Ok(entry)
        }
    }
}

/// Removes the phrase of `command` that is `phrase` in `normalize` form; the one removed.
pub fn remove(own: &mut Vec<UserPhrase>, command: Command, phrase: &str) -> Option<UserPhrase> {
    let key = normalize(phrase);
    let i = own
        .iter()
        .position(|p| p.command == command && normalize(&p.phrase) == key)?;
    Some(own.remove(i))
}

/// `command` over `phrases`, each in `normalize` form. A phrase in a script written without
/// spaces (Chinese, Japanese, Thai, …) ends the text when its letters end the text's letters,
/// spaces ignored, unless a letter of a spaced script is glued right before it; any other
/// phrase must end the text on whole words.
fn said<'t, 'p>(
    text: &'t str,
    phrases: impl Iterator<Item = (Command, &'p str)>,
) -> Option<Said<'t>> {
    let units = units(text);
    let mut words: Vec<(usize, String)> = Vec::new();
    let mut letters = String::new();
    let mut offsets = Vec::with_capacity(units.len());
    for (i, unit) in units.iter().enumerate() {
        match words.last_mut() {
            Some((_, word)) if unit.glued => word.push_str(&unit.text),
            _ => words.push((i, unit.text.clone())),
        }
        offsets.push(letters.len());
        letters.push_str(&unit.text);
    }
    let (command, first) = phrases
        .filter_map(|(command, phrase)| {
            let first = if phrase.chars().any(unspaced) {
                let phrase: String = phrase.split(' ').collect();
                let cut = letters.len().checked_sub(phrase.len())?;
                let i = offsets.binary_search(&cut).ok()?;
                let bound = i == 0 || !units[i].glued || units[i - 1].unspaced;
                (letters.ends_with(&phrase) && bound).then_some(i)?
            } else {
                let len = phrase.split(' ').count();
                let tail = words.len().checked_sub(len)?;
                let ends = words[tail..]
                    .iter()
                    .map(|w| w.1.as_str())
                    .eq(phrase.split(' '));
                ends.then(|| words[tail].0)?
            };
            Some((command, first))
        })
        .min_by_key(|&(_, first)| first)?;
    let at = units[first].at;
    let before = if first == 0 {
        ""
    } else {
        text[..at].trim_end_matches(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    ',' | ';'
                        | ':'
                        | '-'
                        | '–'
                        | '—'
                        | '«'
                        | '"'
                        | '“'
                        | '„'
                        | '('
                        | '['
                        | '、'
                        | '，'
                        | '：'
                        | '；'
                        | '「'
                        | '『'
                        | '（'
                        | '【'
                        | '《'
                        | '،'
                        | '؛'
                )
        })
    };
    Some(Said {
        command,
        before,
        phrase: &text[at..],
    })
}

/// `text` in the form phrases are stored and compared in: its letters and digits, each with
/// the marks after it, in NFC, lowercase and folded (`fold`); words joined by one space, no
/// space between two letters of scripts written without spaces.
pub fn normalize(text: &str) -> String {
    let mut out = String::new();
    let mut last_unspaced = false;
    for unit in units(text) {
        if !out.is_empty() && !unit.glued && !(unit.unspaced && last_unspaced) {
            out.push(' ');
        }
        out.push_str(&unit.text);
        last_unspaced = unit.unspaced;
    }
    out
}

/// A letter or digit with the marks that follow it.
struct Unit {
    /// The byte offset of the letter in the text.
    at: usize,
    /// Normalised: NFC, lowercase, `fold`; never empty.
    text: String,
    /// Nothing but marks or folded-away letters between it and the unit before.
    glued: bool,
    /// The letter is of a script written without spaces.
    unspaced: bool,
}

fn units(text: &str) -> Vec<Unit> {
    let category = CodePointMapData::<GeneralCategory>::new();
    let nfc = ComposingNormalizerBorrowed::new_nfc();
    let mut out = Vec::new();
    let mut open: Option<(usize, bool, String)> = None;
    let mut in_word = false;
    let flush = |open: &mut Option<(usize, bool, String)>, out: &mut Vec<Unit>| {
        if let Some((at, glued, raw)) = open.take() {
            let text: String = nfc
                .normalize(&raw)
                .chars()
                .flat_map(char::to_lowercase)
                .filter_map(fold)
                .collect();
            let unspaced = raw.chars().next().is_some_and(unspaced);
            if !text.is_empty() {
                out.push(Unit {
                    at,
                    text,
                    glued,
                    unspaced,
                });
            }
        }
    };
    for (at, c) in text.char_indices() {
        let mark = GeneralCategoryGroup::Mark.contains(category.get(c))
            || matches!(c, '\u{200c}' | '\u{200d}');
        if mark {
            if let Some((_, _, raw)) = open.as_mut() {
                raw.push(c);
            }
            continue;
        }
        flush(&mut open, &mut out);
        if c.is_alphanumeric() {
            open = Some((at, in_word, c.to_string()));
            in_word = true;
        } else {
            in_word = false;
        }
    }
    flush(&mut open, &mut out);
    out
}

/// Spellings the speech model writes either way, and marks it may or may not write, as one.
fn fold(c: char) -> Option<char> {
    Some(match c {
        'ё' => 'е',
        'ς' => 'σ',
        'ş' => 'ș',
        'ţ' => 'ț',
        'أ' | 'إ' | 'آ' | 'ٱ' => 'ا',
        'ى' | 'ي' => 'ی',
        'ك' => 'ک',
        // The dot of a lowercased `İ`, Arabic vowel marks and tatweel, joiners.
        '\u{0307}'
        | '\u{064b}'..='\u{065f}'
        | '\u{0670}'
        | '\u{0640}'
        | '\u{200c}'
        | '\u{200d}' => {
            return None;
        }
        c => c,
    })
}

/// A letter of a script written without spaces between words.
fn unspaced(c: char) -> bool {
    matches!(c,
        '\u{0e00}'..='\u{0eff}' // Thai, Lao
        | '\u{1000}'..='\u{109f}' // Myanmar
        | '\u{1780}'..='\u{17ff}' // Khmer
        | '\u{3005}'
        | '\u{3040}'..='\u{30ff}' // Hiragana, Katakana
        | '\u{31f0}'..='\u{31ff}'
        | '\u{3400}'..='\u{4dbf}'
        | '\u{4e00}'..='\u{9fff}'
        | '\u{f900}'..='\u{faff}'
        | '\u{ff66}'..='\u{ff9f}'
        | '\u{20000}'..='\u{2ffff}')
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};
    use toolcrab_speech::languages::LANGUAGES;

    /// `super::command` with the built-in phrases alone.
    fn command(text: &str) -> Option<Said<'_>> {
        super::command(text, &[])
    }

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
    fn the_shipped_phrases_are_clean() {
        let lines =
            parse(PHRASES).unwrap_or_else(|line| panic!("line {line} is not a phrase line"));
        assert_eq!(table().lines, lines);
        let mut meaning: HashMap<String, Command> = HashMap::new();
        let mut seen = HashSet::new();
        let mut langs: Vec<&str> = Vec::new();
        let mut last: Option<(&str, usize)> = None;
        for l in &lines {
            assert!(
                LANGUAGES.iter().any(|o| o.code == l.lang),
                "not offered: {}",
                l.lang
            );
            let key = normalize(l.phrase);
            assert!(!key.is_empty(), "no letters: {}", l.phrase);
            assert_eq!(
                l.phrase.split_whitespace().collect::<Vec<_>>().join(" "),
                l.phrase,
                "spaced once, trimmed"
            );
            assert!(
                seen.insert((l.lang, key.clone())),
                "twice: {} {key}",
                l.lang
            );
            let first = *meaning.entry(key.clone()).or_insert(l.command);
            assert_eq!(first, l.command, "two commands: {key}");
            assert!(long_enough(&key), "a single short word: {key}");
            let index = Command::ALL.iter().position(|&c| c == l.command).unwrap();
            match last {
                Some((lang, at)) if lang == l.lang => {
                    assert!(index >= at, "{}: commands out of order", l.lang);
                }
                _ => {
                    assert!(!langs.contains(&l.lang), "{} is split", l.lang);
                    langs.push(l.lang);
                }
            }
            last = Some((l.lang, index));
        }
    }

    #[test]
    fn parsing_names_the_first_bad_line() {
        assert_eq!(parse(""), Ok(Vec::new()));
        assert_eq!(parse("\n\n"), Ok(Vec::new()), "empty lines skip");
        assert_eq!(parse("en\tstop\tstop it\nen\tstop"), Err(2));
        assert_eq!(parse("en\tpause\tpause it"), Err(1), "unknown command");
        assert_eq!(parse("en\tstop\t"), Err(1), "empty phrase");
        assert_eq!(parse("\tstop\tstop it"), Err(1), "empty language");
        assert_eq!(parse("en\tstop\tstop it\tmore"), Err(1));
        assert_eq!(
            parse("de\tnew_line\tneue zeile"),
            Ok(vec![Line {
                lang: "de",
                command: Command::NewLine,
                phrase: "neue zeile"
            }])
        );
    }

    #[test]
    fn every_offered_language_has_every_command_in_order() {
        for lang in LANGUAGES {
            let commands: Vec<Command> = phrases(lang.code).iter().map(|&(c, _)| c).collect();
            assert_eq!(commands, Command::ALL, "{}", lang.code);
        }
        assert_eq!(table().by_lang.len(), LANGUAGES.len());
    }

    #[test]
    fn the_first_phrase_of_a_language_is_its_main_one() {
        assert_eq!(phrases("en")[1].1, ["new line"]);
        assert_eq!(phrases("en")[0].1[0], "stop recording");
        assert_eq!(phrases("ru")[0].1[0], "закончить запись");
        assert_eq!(phrases("de")[1].1[0], "neue Zeile");
        assert_eq!(
            (phrases("el")[0].1[0], phrases("ar")[0].1[0]),
            ("διακοπή εγγραφής", "أوقف التسجيل"),
            "shown as spelled, not folded"
        );
        assert_eq!(phrases("ja")[1].1[0], "次の行");
        for (lang, by_command) in &table().by_lang {
            for (command, said) in by_command {
                let first = table()
                    .lines
                    .iter()
                    .find(|l| l.lang == *lang && l.command == *command)
                    .unwrap();
                assert_eq!(said[0], first.phrase, "{lang}");
                let count = table()
                    .lines
                    .iter()
                    .filter(|l| l.lang == *lang && l.command == *command)
                    .count();
                assert_eq!(said.len(), count, "{lang}");
            }
        }
    }

    #[test]
    fn an_unknown_code_has_no_phrases() {
        for lang in ["", "EN", "xx", "cy", "auto"] {
            assert!(phrases(lang).is_empty(), "{lang:?}");
        }
    }

    #[test]
    fn every_phrase_alone_or_ending_a_sentence_is_its_command() {
        for l in &table().lines {
            assert_eq!(whole(l.phrase), Some(l.command), "{}", l.phrase);
            let text = format!("Okay, this came first. {}!", l.phrase);
            assert_eq!(
                ends(&text),
                Some(("Okay, this came first.", l.command)),
                "{text}"
            );
            let text = format!("Okay, this came first, {}", l.phrase);
            assert_eq!(command(&text).unwrap().phrase, l.phrase, "{text}");
            let shouted = format!("Okay. {}", l.phrase.to_uppercase());
            if !matches!(l.lang, "tr" | "az") {
                assert_eq!(
                    command(&shouted).map(|s| s.command),
                    Some(l.command),
                    "{shouted}"
                );
            }
        }
    }

    #[test]
    fn every_phrase_followed_by_more_words_is_no_command() {
        for l in &table().lines {
            let text = format!("{} and then more", l.phrase);
            assert_eq!(command(&text), None, "{text}");
            let text = format!("{}, then more.", l.phrase);
            assert_eq!(command(&text), None, "{text}");
        }
    }

    #[test]
    fn the_phrases_kept_from_before_still_say_their_command() {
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
        for (said, want) in cases {
            for phrase in said {
                assert_eq!(whole(phrase), Some(want), "{phrase}");
            }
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
        assert_eq!(whole("NEUE ZEILE"), Some(Command::NewLine));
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
            "neue Zeilen",
            "eine neue Zeile ist da",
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
        assert_eq!(
            ends("Das war's. Neuer Absatz."),
            Some(("Das war's.", Command::NewParagraph))
        );
        assert_eq!(
            ends("C'est tout, nouvelle ligne."),
            Some(("C'est tout", Command::NewLine))
        );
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
        for text in ["", " ", "\n", ".", "…!?", " , . ", "。", "、！"] {
            assert_eq!(command(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_phrase_without_spaces_ends_the_text_glued_or_spaced() {
        assert_eq!(whole("次の行"), Some(Command::NewLine));
        assert_eq!(whole("次の行。"), Some(Command::NewLine));
        assert_eq!(whole("「次の行」"), Some(Command::NewLine));
        assert_eq!(
            ends("短いメモを書きました。次の行。"),
            Some(("短いメモを書きました。", Command::NewLine))
        );
        assert_eq!(
            ends("メモを書きました次の行"),
            Some(("メモを書きました", Command::NewLine)),
            "glued to the sentence, as the model writes it"
        );
        assert_eq!(
            ends("メモを書きました、次の行"),
            Some(("メモを書きました", Command::NewLine))
        );
        assert_eq!(ends("hello 次の行"), Some(("hello", Command::NewLine)));
        assert_eq!(
            whole("録音 停止"),
            Some(Command::Stop),
            "spaces inside ignored"
        );
        assert_eq!(
            ends("今天写了笔记，换行。"),
            Some(("今天写了笔记", Command::NewLine))
        );
        assert_eq!(
            ends("真的吗？换行！"),
            Some(("真的吗？", Command::NewLine)),
            "full-width sentence marks stay"
        );
        assert_eq!(
            ends("今天写了笔记：换行"),
            Some(("今天写了笔记", Command::NewLine))
        );
    }

    #[test]
    fn a_phrase_without_spaces_in_the_middle_or_glued_to_a_spaced_word_is_no_command() {
        for text in [
            "次の行を見てください",
            "次の行に進む",
            "换行了吗",
            "abc次の行",
            "3次の行",
            "Windows次の行",
            "次の",
            "行",
        ] {
            assert_eq!(command(text), None, "{text:?}");
        }
    }

    #[test]
    fn thai_marks_stay_in_the_word_and_the_longer_phrase_wins() {
        assert_eq!(normalize("ขึ้นบรรทัดใหม่"), "ขึ้นบรรทัดใหม่");
        let said = command("วันนี้ฉันเขียนบันทึก ขึ้นบรรทัดใหม่").unwrap();
        assert_eq!(said.command, Command::NewLine);
        assert_eq!(said.before, "วันนี้ฉันเขียนบันทึก");
        assert_eq!(said.phrase, "ขึ้นบรรทัดใหม่");
        assert_eq!(whole("ขึ้น บรรทัด ใหม่"), Some(Command::NewLine));
    }

    #[test]
    fn right_to_left_text_ends_with_its_phrase_too() {
        assert_eq!(
            ends("اليوم كتبت ملاحظة، سطر جديد."),
            Some(("اليوم كتبت ملاحظة", Command::NewLine))
        );
        assert_eq!(
            ends("היום כתבתי פתק. שורה חדשה"),
            Some(("היום כתבתי פתק.", Command::NewLine))
        );
        assert_eq!(whole("اوقف التسجيل"), Some(Command::Stop), "hamza or not");
        assert_eq!(
            whole("أَوْقِفِ التَّسْجِيلَ"),
            Some(Command::Stop),
            "vowel marks or not"
        );
        assert_eq!(command("سطر جديد هنا"), None);
    }

    #[test]
    fn devanagari_marks_stay_in_the_word_and_the_danda_stays_before() {
        assert_eq!(normalize("नया पैराग्राफ"), "नया पैराग्राफ");
        assert_eq!(normalize("नया पैराग्राफ").split(' ').count(), 2);
        assert_eq!(
            ends("आज मैंने नोट लिखा। नई लाइन।"),
            Some(("आज मैंने नोट लिखा।", Command::NewLine))
        );
    }

    #[test]
    fn decomposed_letters_and_variant_spellings_count_as_the_written_ones() {
        assert_eq!(
            whole("xuo\u{302}\u{301}ng do\u{300}ng"),
            Some(Command::NewLine)
        );
        assert_eq!(whole("a\u{300} la ligne"), Some(Command::NewLine));
        assert_eq!(
            whole("Şterge ultimul"),
            Some(Command::DeleteLast),
            "cedilla"
        );
        assert_eq!(whole("Șterge ultimul"), Some(Command::DeleteLast), "comma");
        assert_eq!(whole("ΤΈΛΟΣ ΕΓΓΡΑΦΉΣ"), Some(Command::Stop), "final sigma");
        assert_eq!(normalize("İstanbul"), "istanbul");
    }

    fn added(own: &mut Vec<UserPhrase>, command: Command, phrase: &str) -> String {
        add(own, command, phrase).unwrap().phrase
    }

    #[test]
    fn a_users_phrase_is_at_most_sixty_characters_after_trimming() {
        let phrase = |n: usize| format!("go {}", "x".repeat(n - 3));
        let mut own = Vec::new();
        assert_eq!(phrase(59).chars().count(), 59);
        assert_eq!(added(&mut own, Command::Stop, &phrase(59)), phrase(59));
        assert_eq!(added(&mut own, Command::NewLine, &phrase(60)), phrase(60));
        assert_eq!(
            add(&mut own, Command::Stop, &phrase(61)),
            Err(PhraseError::TooLong)
        );
        let long = format!("go {}", "ж".repeat(58));
        assert_eq!(
            add(&mut own, Command::Stop, &long),
            Err(PhraseError::TooLong),
            "characters, not bytes"
        );
        let padded = format!("  \t{}  \n", phrase(60).replace("go x", "go   x"));
        assert!(padded.chars().count() > 60);
        assert_eq!(
            add(&mut own, Command::NewLine, &padded),
            Err(PhraseError::Twice),
            "trimmed and joined, it is 60 and the one there"
        );
        assert_eq!(own.len(), 2, "nothing refused is kept");
    }

    #[test]
    fn a_users_phrase_without_letters_is_empty() {
        let mut own = Vec::new();
        for phrase in ["", " ", "\t\n", "?!…", " - , . "] {
            assert_eq!(
                add(&mut own, Command::Stop, phrase),
                Err(PhraseError::Empty),
                "{phrase:?}"
            );
        }
    }

    #[test]
    fn one_short_word_is_refused_and_two_words_or_one_long_word_are_not() {
        let mut own = Vec::new();
        for phrase in ["pause", "abcdefg", "Хватит", "Pause!!!", "a"] {
            assert_eq!(
                add(&mut own, Command::Stop, phrase),
                Err(PhraseError::TooShort),
                "{phrase:?}"
            );
        }
        assert_eq!(added(&mut own, Command::Stop, "abcdefgh"), "abcdefgh", "8");
        assert_eq!(added(&mut own, Command::Stop, "go on"), "go on");
        assert_eq!(added(&mut own, Command::NewLine, "linebreak"), "linebreak");
        assert_eq!(
            add(&mut own, Command::NewLine, "停"),
            Err(PhraseError::TooShort),
            "one sign"
        );
        assert_eq!(
            added(&mut own, Command::NewLine, "下行"),
            "下行",
            "two signs"
        );
        assert_eq!(added(&mut own, Command::DeleteLast, "취소"), "취소");
    }

    #[test]
    fn a_phrase_of_another_command_in_any_language_is_refused_with_its_name() {
        let mut own = Vec::new();
        for (phrase, other) in [
            ("Neue Zeile", Command::NewLine),
            ("NEUE  zeile!", Command::NewLine),
            ("stop recording", Command::Stop),
            ("次の行", Command::NewLine),
            ("Удали послёднее", Command::DeleteLast),
        ] {
            assert_eq!(
                add(&mut own, Command::NewParagraph, phrase),
                Err(PhraseError::Taken(other)),
                "{phrase}"
            );
        }
        assert_eq!(
            add(&mut own, Command::NewLine, "neue zeile"),
            Err(PhraseError::Twice),
            "a built-in phrase of the same command"
        );
        assert!(own.is_empty());
    }

    #[test]
    fn the_users_own_phrases_are_not_said_twice_nor_by_two_commands() {
        let mut own = Vec::new();
        added(&mut own, Command::NewLine, "next one please");
        for variant in ["Next one, please.", "NEXT ONE PLEASE", " next  one please "] {
            assert_eq!(
                add(&mut own, Command::Stop, variant),
                Err(PhraseError::Taken(Command::NewLine)),
                "{variant}"
            );
            assert_eq!(
                add(&mut own, Command::NewLine, variant),
                Err(PhraseError::Twice),
                "{variant}"
            );
        }
        assert_eq!(own.len(), 1);
    }

    #[test]
    fn a_users_phrase_ends_a_text_like_a_built_in_one_and_removal_stops_it() {
        let mut own = Vec::new();
        added(&mut own, Command::Stop, "that will do");
        added(&mut own, Command::NewLine, "下行");
        let said = super::command("Okay, all written. That will do!", &own).unwrap();
        assert_eq!(
            (said.command, said.before, said.phrase),
            (Command::Stop, "Okay, all written.", "That will do!")
        );
        assert_eq!(
            super::command("写完了下行", &own).map(|s| (s.before, s.command)),
            Some(("写完了", Command::NewLine))
        );
        assert_eq!(
            super::command("that will do it", &own),
            None,
            "not at the end"
        );
        assert_eq!(command("Okay. That will do!"), None, "only with the phrase");
        assert_eq!(
            super::command("new line", &own).map(|s| s.command),
            Some(Command::NewLine),
            "the built-in ones stay"
        );
        assert_eq!(
            remove(&mut own, Command::NewLine, "That will do"),
            None,
            "the phrase of another command"
        );
        let removed = remove(&mut own, Command::Stop, "THAT, will do.").unwrap();
        assert_eq!(removed.phrase, "that will do");
        assert_eq!(super::command("Okay. That will do!", &own), None);
        assert_eq!(remove(&mut own, Command::Stop, "that will do"), None);
        assert_eq!(own.len(), 1);
    }

    #[test]
    fn the_phrase_that_covers_more_text_wins_between_the_users_and_a_built_in_one() {
        let mut own = Vec::new();
        added(&mut own, Command::Stop, "and a new line");
        assert_eq!(
            super::command("Fine and a new line", &own).map(|s| (s.before, s.command)),
            Some(("Fine", Command::Stop))
        );
        assert_eq!(
            super::command("Fine, a new line", &own).map(|s| (s.before, s.command)),
            Some(("Fine, a", Command::NewLine))
        );
    }

    #[test]
    fn command_names_are_their_keys_both_ways() {
        for command in Command::ALL {
            assert_eq!(Command::from_key(command.key()), Some(command));
            let json = serde_json::to_value(command).unwrap();
            assert_eq!(json, serde_json::json!(command.key()));
        }
        assert_eq!(Command::from_key("Stop"), None);
        assert_eq!(Command::from_key(""), None);
    }
}
