//! Voice commands: a final chunk whose text ends with a known phrase does the command; the
//! words before the phrase stay text.
//! Pure; rules over the decoded text, in every language at once. The phrases ship in
//! `phrases.tsv`, one `lang<TAB>command<TAB>phrase` per line, each phrase spelled as the speech
//! model was seen to write it (compared in [`normalize`] form); a language's first phrase of a
//! command is its main one. The user's own phrases ([`UserPhrase`]) and own commands
//! ([`OwnCommand`]) take part like these; one phrase says one thing across all of them.
//! A line with the key `and_paste` or `and_send` is an ending: said right after any built-in `stop`
//! phrase of its language, never alone, it makes that stop a [`Command::StopAndPaste`] or
//! [`Command::StopAndSend`].

use std::sync::OnceLock;

use icu_normalizer::ComposingNormalizerBorrowed;
use icu_properties::CodePointMapData;
use icu_properties::props::{GeneralCategory, GeneralCategoryGroup};
use serde::{Deserialize, Serialize};

use super::review::AfterStop;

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
    /// Stops the recording as `Stop` does and pastes the text, whatever
    /// [`after_stop`](crate::DictationSettings::after_stop) says.
    StopAndPaste,
    /// Stops the recording as `Stop` does, pastes the text and sends it.
    StopAndSend,
}

impl Command {
    pub const ALL: [Command; 6] = [
        Command::Stop,
        Command::NewLine,
        Command::NewParagraph,
        Command::DeleteLast,
        Command::StopAndPaste,
        Command::StopAndSend,
    ];

    /// The name in `phrases.tsv`, in commands and in the user's file.
    pub fn key(self) -> &'static str {
        match self {
            Command::Stop => "stop",
            Command::NewLine => "new_line",
            Command::NewParagraph => "new_paragraph",
            Command::DeleteLast => "delete_last",
            Command::StopAndPaste => "stop_and_paste",
            Command::StopAndSend => "stop_and_send",
        }
    }

    /// How saying it stops the recording, as an own command's [`Effect::Stop`] would;
    /// `None` when it does not stop.
    pub fn stops(self) -> Option<StopWith> {
        let ending = match self {
            Command::Stop => Ending::AsSet,
            Command::StopAndPaste => Ending::Paste,
            Command::StopAndSend => Ending::PasteAndSend,
            Command::NewLine | Command::NewParagraph | Command::DeleteLast => return None,
        };
        Some(StopWith {
            action: None,
            ending,
        })
    }

    /// The command named `key` ([`Command::key`]).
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PhraseError {
    /// No letter or digit.
    Empty,
    /// Longer than [`MAX_PHRASE_CHARS`] characters.
    TooLong,
    /// One short word ([`long_enough`]): said in passing, it would do the command.
    TooShort,
    /// Already says this other built-in command, by a built-in phrase or one of the user's.
    Taken(Command),
    /// Already says the user's own command of this name ([`OwnCommand::name`]).
    TakenByOwn(String),
    /// Already says this command.
    Twice,
}

/// The longest name of an own command, in characters after trimming and joining its spaces.
pub const MAX_NAME_CHARS: usize = 40;
/// The longest text an own command inserts, in characters after trimming.
pub const MAX_TEXT_CHARS: usize = 2000;

/// A voice command the user made: saying one of its phrases does its effect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnCommand {
    /// From [`new_id`]; never changes.
    pub id: String,
    /// Trimmed, each run of whitespace one space; never empty.
    pub name: String,
    /// Each as [`add`] keeps a phrase; empty only after a load dropped the ones taken meanwhile.
    pub phrases: Vec<String>,
    pub effect: Effect,
}

/// What an own command does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Effect {
    /// Puts `text` in the dictation in place of the phrase; the recording goes on. Trimmed,
    /// never empty; line breaks inside are kept.
    Insert { text: String },
    /// Stops the recording as [`Command::Stop`] does, then ends this dictation as it says.
    Stop(StopWith),
}

/// How a stopped dictation ends; the default is the built-in Stop.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopWith {
    /// A text action ([`Action::id`](crate::Action::id)) run after the automatic ones, once;
    /// skipped as they are when it is not there any more or cannot run.
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub ending: Ending,
}

impl StopWith {
    /// The same stop for an agent's call, with the setting `set` as it is now: its ending pinned
    /// so a later change of the setting does not move it, and a paste-and-send made a plain
    /// paste, since an agent never presses Enter.
    pub fn for_agent(self, set: AfterStop) -> StopWith {
        let after = match self.ending.after(set) {
            AfterStop::Review => AfterStop::Review,
            AfterStop::Paste | AfterStop::PasteAndSend => AfterStop::Paste,
        };
        self.pinned(after)
    }

    /// The same stop ending as `after`, whatever the setting says later.
    pub fn pinned(self, after: AfterStop) -> StopWith {
        let ending = match after {
            AfterStop::Paste => Ending::Paste,
            AfterStop::PasteAndSend => Ending::PasteAndSend,
            AfterStop::Review => Ending::Review,
        };
        StopWith { ending, ..self }
    }
}

/// The ending of a stopped dictation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ending {
    /// As the setting [`after_stop`](crate::DictationSettings::after_stop) says.
    #[default]
    AsSet,
    Review,
    Paste,
    PasteAndSend,
}

impl Ending {
    pub const ALL: [Ending; 4] = [
        Ending::AsSet,
        Ending::Review,
        Ending::Paste,
        Ending::PasteAndSend,
    ];

    /// The word in commands and in the user's file.
    pub fn key(self) -> &'static str {
        match self {
            Ending::AsSet => "as_set",
            Ending::Review => "review",
            Ending::Paste => "paste",
            Ending::PasteAndSend => "paste_and_send",
        }
    }

    pub fn from_key(key: &str) -> Option<Ending> {
        Ending::ALL.into_iter().find(|e| e.key() == key)
    }

    /// What the stop does with the setting `set`.
    pub fn after(self, set: AfterStop) -> AfterStop {
        match self {
            Ending::AsSet => set,
            Ending::Review => AfterStop::Review,
            Ending::Paste => AfterStop::Paste,
            Ending::PasteAndSend => AfterStop::PasteAndSend,
        }
    }
}

/// Why an own command is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandError {
    /// The name is nothing but whitespace.
    EmptyName,
    /// Longer than [`MAX_NAME_CHARS`].
    NameTooLong,
    /// No phrase given.
    NoPhrase,
    /// This phrase, as given, cannot be used.
    Phrase(String, PhraseError),
    /// The text to insert is nothing but whitespace.
    EmptyText,
    /// Longer than [`MAX_TEXT_CHARS`].
    TextTooLong,
    /// No own command has this id.
    Unknown(String),
}

/// An id for an own command from a random part, such as `v7f3a`.
pub fn new_id(random: u16) -> String {
    format!("v{random:04x}")
}

/// One language's phrases: each command with what says it, main phrase first, as written.
pub type Phrases = &'static [(Command, Vec<&'static str>)];

/// One line of `phrases.tsv`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Line {
    lang: &'static str,
    command: Command,
    phrase: &'static str,
    /// An ending (`and_paste`, `and_send`): said right after a `stop` phrase of the language,
    /// never alone; `command` is what the stop then does.
    ending: bool,
}

/// The lines of `text`, empty ones skipped; the number of the first line that is not
/// `lang<TAB>command<TAB>phrase` with a known command or ending key and a non-empty phrase.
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
            let (command, ending) = match key {
                "and_paste" => (Some(Command::StopAndPaste), true),
                "and_send" => (Some(Command::StopAndSend), true),
                _ => (Command::from_key(key), false),
            };
            match command {
                Some(command) if !lang.is_empty() && !phrase.is_empty() => Ok(Line {
                    lang,
                    command,
                    phrase,
                    ending,
                }),
                _ => Err(i + 1),
            }
        })
        .collect()
}

type ByCommand = Vec<(Command, Vec<&'static str>)>;

struct Table {
    /// The lines that are a phrase on their own; the endings are only in `joined`.
    lines: Vec<Line>,
    /// Each line's phrase in [`normalize`] form.
    keys: Vec<String>,
    /// Each stop phrase of a language followed by each of its endings, in [`normalize`] form,
    /// with the command the ending says; none that is in `keys` or twice.
    joined: Vec<(Command, String)>,
    /// Each language in the file's order with its commands in [`Command`] order.
    by_lang: Vec<(&'static str, ByCommand)>,
}

fn table() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| {
        let all = parse(PHRASES).expect("the built-in voice phrases parse");
        let (endings, lines): (Vec<Line>, Vec<Line>) = all.into_iter().partition(|l| l.ending);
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
        let keys: Vec<String> = lines.iter().map(|l| normalize(l.phrase)).collect();
        let mut joined: Vec<(Command, String)> = Vec::new();
        for ending in &endings {
            for stop in lines
                .iter()
                .filter(|l| l.lang == ending.lang && l.command == Command::Stop)
            {
                let key = normalize(&format!("{} {}", stop.phrase, ending.phrase));
                let known = |(_, k): &(Command, String)| *k == key;
                if !keys.contains(&key) && !joined.iter().any(known) {
                    joined.push((ending.command, key));
                }
            }
        }
        Table {
            lines,
            keys,
            joined,
            by_lang,
        }
    })
}

/// The phrases of language `lang` by command, in [`Command`] order; empty for a language
/// without phrases.
pub fn phrases(lang: &str) -> Phrases {
    table()
        .by_lang
        .iter()
        .find(|(code, _)| *code == lang)
        .map_or(&[], |(_, by_command)| by_command.as_slice())
}

/// What a phrase that was said does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Does<'a> {
    Command(Command),
    /// An own command's [`Effect::Insert`]: its text.
    Insert(&'a str),
    /// An own command's [`Effect::Stop`].
    Stop(&'a StopWith),
}

impl Does<'_> {
    /// How the recording stops when it does ([`Command::stops`]).
    pub fn stops(self) -> Option<StopWith> {
        match self {
            Does::Command(command) => command.stops(),
            Does::Stop(with) => Some(with.clone()),
            Does::Insert(_) => None,
        }
    }
}

/// A command said at the end of a text, and what was said before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Said<'a> {
    pub does: Does<'a>,
    /// The text before the phrase as written, without the spaces and the dangling comma,
    /// semicolon, colon, dash or opening quote or bracket that led into it; empty when the
    /// phrase is the only words of the text.
    pub before: &'a str,
    /// The text from the phrase's first letter to the end.
    pub phrase: &'a str,
}

/// The command whose phrase, built in in any language, one of `own` or of `commands`, ends
/// `text`, ignoring case, punctuation, spacing and the usual spelling variants ([`normalize`]);
/// the phrase that covers the most text wins. When none ends it exactly, one whose words the
/// text's last words are near ([`said`]). `None` when no phrase ends the text, a phrase at its
/// start or in its middle included.
pub fn command<'a>(
    text: &'a str,
    own: &[UserPhrase],
    commands: &'a [OwnCommand],
) -> Option<Said<'a>> {
    let table = table();
    let keys = table.keys.iter().map(String::as_str);
    let mut theirs: Vec<(Does<'a>, String)> = own
        .iter()
        .map(|p| (Does::Command(p.command), normalize(&p.phrase)))
        .collect();
    for c in commands {
        let does = match &c.effect {
            Effect::Insert { text } => Does::Insert(text),
            Effect::Stop(with) => Does::Stop(with),
        };
        theirs.extend(c.phrases.iter().map(|p| (does, normalize(p))));
    }
    let theirs = theirs
        .iter()
        .map(|(does, key)| (*does, key.as_str(), false));
    let builtin = table.lines.iter().zip(keys).map(|(l, key)| {
        let declines = l.command == Command::Stop && DECLINING.contains(&l.lang);
        (Does::Command(l.command), key, declines)
    });
    let joined = table
        .joined
        .iter()
        .map(|(command, key)| (Does::Command(*command), key.as_str(), false));
    said(text, builtin.chain(joined).chain(theirs))
}

/// Languages whose nouns change their ending by case or number, so the speech model may write
/// the object of a stop phrase (`запись`) in another form (`записи`).
const DECLINING: [&str; 12] = [
    "ru", "uk", "be", "pl", "cs", "sk", "sl", "hr", "bs", "sr", "lt", "lv",
];

/// A phrase of one word is safe only when long: at least 8 letters, or 2 in a script with
/// syllables or words in one sign (Chinese, Japanese, Korean, Thai, …).
fn long_enough(key: &str) -> bool {
    let dense = |c: char| unspaced(c) || ('\u{ac00}'..='\u{d7a3}').contains(&c);
    let shortest = if key.chars().any(dense) { 2 } else { 8 };
    key.contains(' ') || key.chars().count() >= shortest
}

/// Who says a phrase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sayer<'a> {
    Command(Command),
    /// An own command, by its id.
    Own(&'a str),
}

/// Who says phrase `key` ([`normalize`] form) already: built in, in `own` or in `commands`.
fn meaning<'a>(key: &str, own: &[UserPhrase], commands: &'a [OwnCommand]) -> Option<Sayer<'a>> {
    let table = table();
    let builtin = table
        .keys
        .iter()
        .zip(&table.lines)
        .find(|(k, _)| *k == key)
        .map(|(_, l)| l.command);
    let joined = || {
        let said = table.joined.iter().find(|(_, k)| k == key);
        said.map(|(command, _)| *command)
    };
    let theirs = || {
        own.iter()
            .find(|p| normalize(&p.phrase) == key)
            .map(|p| p.command)
    };
    if let Some(command) = builtin.or_else(joined).or_else(theirs) {
        return Some(Sayer::Command(command));
    }
    commands
        .iter()
        .find(|c| c.phrases.iter().any(|p| normalize(p) == key))
        .map(|c| Sayer::Own(&c.id))
}

/// `phrase` trimmed with its spaces joined, when `this` may take it beside every phrase built
/// in, in `own` and in `commands`; or why not.
fn check(
    phrase: &str,
    own: &[UserPhrase],
    commands: &[OwnCommand],
    this: Sayer<'_>,
) -> Result<String, PhraseError> {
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
    match meaning(&key, own, commands) {
        Some(known) if known == this => Err(PhraseError::Twice),
        Some(Sayer::Command(other)) => Err(PhraseError::Taken(other)),
        Some(Sayer::Own(id)) => {
            let name = commands.iter().find(|c| c.id == id).map(|c| c.name.clone());
            Err(PhraseError::TakenByOwn(name.unwrap_or_default()))
        }
        None => Ok(phrase),
    }
}

/// Adds `phrase` for `command` at the end of `own`, or why it is refused (also when one of
/// `commands` says it); the entry.
///
/// Decision record: `docs/adr/0082-dictation-user-lists.md`.
pub fn add(
    own: &mut Vec<UserPhrase>,
    commands: &[OwnCommand],
    command: Command,
    phrase: &str,
) -> Result<UserPhrase, PhraseError> {
    let phrase = check(phrase, own, commands, Sayer::Command(command))?;
    let entry = UserPhrase { command, phrase };
    own.push(entry.clone());
    Ok(entry)
}

/// Own command `id` named `name` with `phrases` and `effect`, each checked and cleaned, beside
/// `own` and the other ones of `commands`.
fn made(
    commands: &[OwnCommand],
    own: &[UserPhrase],
    id: &str,
    name: &str,
    phrases: &[String],
    effect: Effect,
) -> Result<OwnCommand, CommandError> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return Err(CommandError::EmptyName);
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(CommandError::NameTooLong);
    }
    let effect = match effect {
        Effect::Insert { text } => {
            let text = text.trim();
            if text.is_empty() {
                return Err(CommandError::EmptyText);
            }
            if text.chars().count() > MAX_TEXT_CHARS {
                return Err(CommandError::TextTooLong);
            }
            Effect::Insert { text: text.into() }
        }
        stop => stop,
    };
    if phrases.is_empty() {
        return Err(CommandError::NoPhrase);
    }
    // The command itself goes last with its phrases so far, so that a repeat is `Twice`.
    let mut all: Vec<OwnCommand> = commands.iter().filter(|c| c.id != id).cloned().collect();
    all.push(OwnCommand {
        id: id.into(),
        name,
        phrases: Vec::new(),
        effect,
    });
    for phrase in phrases {
        let cleaned = check(phrase, own, &all, Sayer::Own(id))
            .map_err(|error| CommandError::Phrase(phrase.clone(), error))?;
        all.last_mut().expect("pushed above").phrases.push(cleaned);
    }
    Ok(all.pop().expect("pushed above"))
}

/// Adds own command `id` (free, from [`new_id`]) at the end of `commands`; the command.
pub fn command_add(
    commands: &mut Vec<OwnCommand>,
    own: &[UserPhrase],
    id: String,
    name: &str,
    phrases: &[String],
    effect: Effect,
) -> Result<OwnCommand, CommandError> {
    let made = made(commands, own, &id, name, phrases, effect)?;
    commands.push(made.clone());
    Ok(made)
}

/// Changes what is given of own command `id` in place, checked as [`command_add`] checks; the
/// command as it is now.
pub fn command_update(
    commands: &mut [OwnCommand],
    own: &[UserPhrase],
    id: &str,
    name: Option<&str>,
    phrases: Option<&[String]>,
    effect: Option<Effect>,
) -> Result<OwnCommand, CommandError> {
    let i = commands
        .iter()
        .position(|c| c.id == id)
        .ok_or_else(|| CommandError::Unknown(id.into()))?;
    let old = &commands[i];
    let made = made(
        commands,
        own,
        id,
        name.unwrap_or(&old.name),
        phrases.unwrap_or(&old.phrases),
        effect.unwrap_or_else(|| old.effect.clone()),
    )?;
    commands[i] = made.clone();
    Ok(made)
}

/// Removes own command `id`; the one removed.
pub fn command_remove(commands: &mut Vec<OwnCommand>, id: &str) -> Option<OwnCommand> {
    let i = commands.iter().position(|c| c.id == id)?;
    Some(commands.remove(i))
}

/// `saved` as loaded beside `own`: each command keeps its name and effect and only the phrases
/// [`check`] takes beside `own` and the commands before it, so a phrase taken meanwhile (a new
/// built-in one, a file edited by hand) goes and the command stays. Repeated ids go.
pub fn loaded(saved: Vec<OwnCommand>, own: &[UserPhrase]) -> Vec<OwnCommand> {
    let mut out: Vec<OwnCommand> = Vec::new();
    for mut c in saved {
        if c.id.is_empty() || out.iter().any(|o| o.id == c.id) {
            continue;
        }
        let phrases = std::mem::take(&mut c.phrases);
        let id = c.id.clone();
        out.push(c);
        for phrase in phrases {
            if let Ok(cleaned) = check(&phrase, own, &out, Sayer::Own(&id)) {
                out.last_mut().expect("pushed above").phrases.push(cleaned);
            }
        }
    }
    out
}

/// Removes the phrase of `command` that is `phrase` in [`normalize`] form; the one removed.
pub fn remove(own: &mut Vec<UserPhrase>, command: Command, phrase: &str) -> Option<UserPhrase> {
    let key = normalize(phrase);
    let i = own
        .iter()
        .position(|p| p.command == command && normalize(&p.phrase) == key)?;
    Some(own.remove(i))
}

/// [`command`] over `phrases`, each in [`normalize`] form. A phrase in a script written without
/// spaces (Chinese, Japanese, Thai, …) ends the text when its letters end the text's letters,
/// spaces ignored, unless a letter of a spaced script is glued right before it; any other
/// phrase must end the text on whole words, equal or, when no phrase is, near ([`near_words`]):
/// the fewest edits win, then the most words, and a tie of two meanings says nothing. A phrase
/// marked `true` may end on its last word declined ([`near_words`]).
fn said<'t, 'p>(
    text: &'t str,
    phrases: impl Iterator<Item = (Does<'t>, &'p str, bool)>,
) -> Option<Said<'t>> {
    let units = units(text);
    let words = words(&units);
    let mut letters = String::new();
    let mut offsets = Vec::with_capacity(units.len());
    for unit in &units {
        offsets.push(letters.len());
        letters.push_str(&unit.text);
    }
    let mut exact: Option<(Does<'t>, usize)> = None;
    let mut near: Vec<(usize, usize, Does<'t>)> = Vec::new();
    for (does, phrase, declines) in phrases {
        let (edits, first) = if phrase.chars().any(unspaced) {
            let phrase: String = phrase.split(' ').collect();
            let Some(cut) = letters.len().checked_sub(phrase.len()) else {
                continue;
            };
            let Ok(i) = offsets.binary_search(&cut) else {
                continue;
            };
            let bound = i == 0 || !units[i].glued || units[i - 1].unspaced;
            if !(letters.ends_with(&phrase) && bound) {
                continue;
            }
            (0, i)
        } else {
            let wanted: Vec<&str> = phrase.split(' ').collect();
            let Some(tail) = words.len().checked_sub(wanted.len()) else {
                continue;
            };
            let got: Vec<&str> = words[tail..].iter().map(|w| w.1.as_str()).collect();
            let Some(edits) = near_words(&got, &wanted, declines) else {
                continue;
            };
            (edits, words[tail].0)
        };
        if edits > 0 {
            near.push((edits, first, does));
        } else if exact.is_none_or(|(_, at)| first < at) {
            exact = Some((does, first));
        }
    }
    let (does, first) = match exact {
        Some(found) => found,
        None => {
            let &(edits, first, does) = near.iter().min_by_key(|n| (n.0, n.1))?;
            if near
                .iter()
                .any(|n| (n.0, n.1) == (edits, first) && n.2 != does)
            {
                return None;
            }
            (does, first)
        }
    };
    let (before, phrase) = split(text, &units, first);
    Some(Said {
        does,
        before,
        phrase,
    })
}

/// The most edits in all ([`near_words`]) at which a text's last words still say a phrase.
const NEAR_EDITS: usize = 2;

/// The edits between `tail`, a text's last words, and `phrase`, both in [`normalize`] form, when
/// the tail says the phrase: `Some(0)` when they are equal; else, for a phrase of three words or
/// more and as many words in the tail, the first and last words equal and each one between with
/// the first letter of the phrase's word and at most 1 edit from a word of 5 to 8 letters, 2 from
/// a longer one, none from a shorter one, and [`NEAR_EDITS`] in all. When `declines`, also
/// `Some(1)` for a tail equal but for the last word in another form ([`declined`]) after a first
/// word of 5 letters or more, so that a short `стоп` in «кнопка стоп записи» stays a name.
/// `None` when it does not.
fn near_words(tail: &[&str], phrase: &[&str], declines: bool) -> Option<usize> {
    if tail.len() != phrase.len() {
        return None;
    }
    if tail == phrase {
        return Some(0);
    }
    if let ([words @ .., got], [same @ .., wanted]) = (tail, phrase)
        && declines
        && words == same
        && same.first().is_some_and(|w| w.chars().count() >= 5)
        && declined(got, wanted)
    {
        return Some(1);
    }
    if phrase.len() < 3 || tail[0] != phrase[0] || tail.last() != phrase.last() {
        return None;
    }
    let mut edits = 0;
    for (got, wanted) in tail.iter().zip(phrase) {
        let got: Vec<char> = got.chars().collect();
        let wanted: Vec<char> = wanted.chars().collect();
        let allowed = match wanted.len() {
            0..=4 => 0,
            5..=8 => 1,
            _ => 2,
        };
        let differ = edit_distance(&got, &wanted);
        if differ > allowed || (differ > 0 && got.first() != wanted.first()) {
            return None;
        }
        edits += differ;
    }
    (edits <= NEAR_EDITS).then_some(edits)
}

/// `got` is `wanted`, a word of 5 letters or more, with another case or number ending: its last
/// letter, an [`ENDING_LETTERS`] one, replaced by another or dropped, or one more such letter after
/// it: `записи`, `запис` or `записью` for `запись`, `записи` for `запис`; never `запит`.
fn declined(got: &str, wanted: &str) -> bool {
    let got: Vec<char> = got.chars().collect();
    let wanted: Vec<char> = wanted.chars().collect();
    let ends = |word: &[char]| word.last().is_some_and(|c| ENDING_LETTERS.contains(*c));
    let (short, long) = if got.len() < wanted.len() {
        (&got, &wanted)
    } else {
        (&wanted, &got)
    };
    wanted.len() >= 5
        && got != wanted
        && match long.len() - short.len() {
            0 => got[..got.len() - 1] == wanted[..wanted.len() - 1] && ends(&got) && ends(&wanted),
            1 => long.starts_with(short) && ends(long),
            _ => false,
        }
}

/// The vowels and soft sign that end the case and number forms of the [`DECLINING`] languages.
const ENDING_LETTERS: &str = "аяоеєиіїуюыэьaąäāeęėēěiįīoóôuųūúůyýáéí";

/// The words of `units`: each word's first unit and its letters.
fn words(units: &[Unit]) -> Vec<(usize, String)> {
    let mut words: Vec<(usize, String)> = Vec::new();
    for (i, unit) in units.iter().enumerate() {
        match words.last_mut() {
            Some((_, word)) if unit.glued => word.push_str(&unit.text),
            _ => words.push((i, unit.text.clone())),
        }
    }
    words
}

/// `text` (whose `units` they are) cut before unit `first`: [`Said::before`] and
/// [`Said::phrase`].
fn split<'t>(text: &'t str, units: &[Unit], first: usize) -> (&'t str, &'t str) {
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
    (before, &text[at..])
}

/// The largest share of differing letters ([`close_tail`]) at which a tail of several words
/// still counts as the phrase.
const CLOSE_SHARE: f32 = 0.34;

/// `text` split as [`Said::before`] and [`Said::phrase`] when its last words are close to
/// `phrase`, a phrase the live draft already heard ([`command`]) that the final decode of the
/// same audio wrote a little differently: over the last N words, N±1 (N: the phrase's
/// words), compared in [`normalize`] form, either at most [`CLOSE_SHARE`] of the joined letters
/// differ or, for three words or more, all but one of the N words are the same. A phrase of
/// one word may differ by one letter only. `None` when no tail is close enough, and for
/// phrases in scripts written without spaces, so that no words are cut on a weak match.
pub fn close_tail<'t>(text: &'t str, phrase: &str) -> Option<(&'t str, &'t str)> {
    let key = normalize(phrase);
    if key.is_empty() || key.chars().any(unspaced) {
        return None;
    }
    let wanted: Vec<&str> = key.split(' ').collect();
    let n = wanted.len();
    let wanted_letters: Vec<char> = wanted.concat().chars().collect();
    let units = units(text);
    let words = words(&units);
    let (_, m) = [n, n.saturating_sub(1), n + 1]
        .into_iter()
        .filter(|&m| m >= 1 && m <= words.len() && (n > 1 || m == 1))
        .filter_map(|m| {
            let tail = &words[words.len() - m..];
            let letters: Vec<char> = tail.iter().flat_map(|w| w.1.chars()).collect();
            let differ = edit_distance(&letters, &wanted_letters);
            let close = if n == 1 {
                differ <= 1
            } else {
                let share = differ as f32 / letters.len().max(wanted_letters.len()) as f32;
                let same = tail.iter().zip(&wanted).filter(|(w, p)| w.1 == **p).count();
                share <= CLOSE_SHARE || (m == n && n >= 3 && same + 1 >= n)
            };
            close.then_some((differ, m))
        })
        .min()?;
    Some(split(text, &units, words[words.len() - m].0))
}

/// The Levenshtein distance of `a` and `b`.
fn edit_distance(a: &[char], b: &[char]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let next = (diagonal + usize::from(ca != cb))
                .min(row[j] + 1)
                .min(row[j + 1] + 1);
            diagonal = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

/// `text` in the form phrases are stored and compared in: its letters and digits, each with
/// the marks after it, in NFC, lowercase and folded ([`fold`]); words joined by one space, no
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
    /// Normalised: NFC, lowercase, [`fold`]; never empty.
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
        super::command(text, &[], &[])
    }

    /// The built-in command `does` is.
    fn cmd(does: Does<'_>) -> Command {
        match does {
            Does::Command(command) => command,
            other => panic!("not a built-in command: {other:?}"),
        }
    }

    /// The command `text` says as a whole.
    fn whole(text: &str) -> Option<Command> {
        command(text)
            .filter(|said| said.before.is_empty())
            .map(|said| cmd(said.does))
    }

    /// The text before the command `text` ends with, and the command.
    fn ends(text: &str) -> Option<(&str, Command)> {
        command(text).map(|said| (said.before, cmd(said.does)))
    }

    #[test]
    fn the_shipped_phrases_are_clean() {
        let lines =
            parse(PHRASES).unwrap_or_else(|line| panic!("line {line} is not a phrase line"));
        let whole_lines: Vec<Line> = lines.iter().filter(|l| !l.ending).copied().collect();
        assert_eq!(table().lines, whole_lines);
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
                seen.insert((l.lang, l.ending, key.clone())),
                "twice: {} {key}",
                l.lang
            );
            if !l.ending {
                let first = *meaning.entry(key.clone()).or_insert(l.command);
                assert_eq!(first, l.command, "two commands: {key}");
                assert!(long_enough(&key), "a single short word: {key}");
            }
            let index = if l.ending {
                let paste = l.command == Command::StopAndPaste;
                Command::ALL.len() + usize::from(!paste)
            } else {
                Command::ALL.iter().position(|&c| c == l.command).unwrap()
            };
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
                phrase: "neue zeile",
                ending: false,
            }])
        );
        assert_eq!(
            parse("de\tand_send\tund senden"),
            Ok(vec![Line {
                lang: "de",
                command: Command::StopAndSend,
                phrase: "und senden",
                ending: true,
            }]),
            "an ending line"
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
        assert_eq!(phrases("en")[1].1[0], "new line");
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
                    command(&shouted).map(|s| cmd(s.does)),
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
    fn every_joined_key_alone_or_ending_a_sentence_is_its_command() {
        assert!(!table().joined.is_empty());
        for (command, key) in &table().joined {
            assert_eq!(whole(key), Some(*command), "{key}");
            let text = format!("Okay, this came first. {key}!");
            assert_eq!(
                ends(&text),
                Some(("Okay, this came first.", *command)),
                "{text}"
            );
            let text = format!("{key} and then more");
            assert_eq!(command_of(&text), None, "{text}");
            let text = format!("{key}, then more.");
            assert_eq!(command_of(&text), None, "{text}");
        }
    }

    /// The command `text` says, whatever came before.
    fn command_of(text: &str) -> Option<Command> {
        command(text).map(|said| cmd(said.does))
    }

    #[test]
    fn a_joined_key_never_says_two_things() {
        let lines = parse(PHRASES).unwrap();
        let whole_keys: HashMap<String, Command> = lines
            .iter()
            .filter(|l| !l.ending)
            .map(|l| (normalize(l.phrase), l.command))
            .collect();
        let mut made: HashMap<String, Command> = HashMap::new();
        for ending in lines.iter().filter(|l| l.ending) {
            for stop in lines
                .iter()
                .filter(|l| !l.ending && l.lang == ending.lang && l.command == Command::Stop)
            {
                let key = normalize(&format!("{} {}", stop.phrase, ending.phrase));
                if let Some(other) = whole_keys.get(&key) {
                    assert_eq!(*other, ending.command, "a whole phrase too: {key}");
                }
                let first = *made.entry(key.clone()).or_insert(ending.command);
                assert_eq!(first, ending.command, "two commands: {key}");
            }
        }
        for (command, key) in &table().joined {
            assert_eq!(made.get(key), Some(command), "{key}");
            assert!(!whole_keys.contains_key(key), "{key}");
        }
    }

    #[test]
    fn an_ending_alone_is_no_command() {
        for text in [
            "и отправь",
            "и отправить",
            "and send it",
            "і надіслати",
            "отправить",
            "вставь",
        ] {
            assert_eq!(command(text), None, "{text}");
        }
    }

    #[test]
    fn a_stop_phrase_with_any_ending_says_stop_and_paste_or_send() {
        use Command::{Stop, StopAndPaste as Paste, StopAndSend as Send};
        for (text, before, want) in [
            ("Остановить запись и отправить.", "", Send),
            ("Готово, остановить запись и вставить", "Готово", Paste),
            ("стоп запись и отправь", "", Send),
            ("закончи запись и отправить", "", Send),
            ("зупинити запис і надіслати", "", Send),
            ("закінчити диктування і вставити", "", Paste),
            ("stop the recording and send it", "", Send),
            ("録音を終了して送信", "", Send),
            ("остановить записи и отправить", "", Send),
            ("Закінчити диктовання і вставити.", "", Paste),
        ] {
            assert_eq!(ends(text), Some((before, want)), "{text}");
        }
        assert_eq!(whole("остановить запись"), Some(Stop));
        assert_eq!(whole("зупинити запис"), Some(Stop));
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
    fn a_stop_with_paste_or_send_said_at_the_end_wins_over_the_plain_stop_inside_it() {
        use Command::{Stop, StopAndPaste as Paste, StopAndSend as Send};
        for (text, before, want) in [
            ("stop and paste", "", Paste),
            ("Stop recording and send.", "", Send),
            (
                "That's the list, stop recording and paste!",
                "That's the list",
                Paste,
            ),
            ("Вот и всё — закончи запись и вставь.", "Вот и всё", Paste),
            ("Готово, закончить запись и отправить", "Готово", Send),
            ("Ну все, закінчи запис і встав", "Ну все", Paste),
            ("Добре, закінчити запис і надіслати", "Добре", Send),
            (
                "これで終わり。録音を停止して貼り付け",
                "これで終わり。",
                Paste,
            ),
            ("好了停止录音并发送", "好了", Send),
            ("خلاص، أوقف التسجيل وأرسل", "خلاص", Send),
            ("זהו, עצור הקלטה והדבק", "זהו", Paste),
        ] {
            assert_eq!(ends(text), Some((before, want)), "{text}");
        }
        for (text, want) in [
            ("stop recording", Stop),
            ("закончить запись", Stop),
            ("録音を停止", Stop),
            ("أوقف التسجيل", Stop),
        ] {
            assert_eq!(whole(text), Some(want), "{text}: the plain stop stays");
        }
        for text in [
            "stop and paste the rest later",
            "stop recording and paste it here",
            "закончи запись и вставь сюда",
            "录音停止して貼り付けてから",
            "and paste",
            "и отправь",
        ] {
            assert_eq!(command(text), None, "{text}: not at the end");
        }
        assert_eq!(
            ends("stop recording, and send"),
            Some(("", Send)),
            "a comma inside is no break"
        );
        let with = |ending| {
            Some(StopWith {
                action: None,
                ending,
            })
        };
        assert_eq!(Stop.stops(), Some(StopWith::default()));
        assert_eq!(Paste.stops(), with(Ending::Paste));
        assert_eq!(Send.stops(), with(Ending::PasteAndSend));
        assert_eq!(Command::DeleteLast.stops(), None);
    }

    #[test]
    fn every_language_says_stop_and_paste_and_send_with_more_than_one_phrase() {
        for (lang, by_command) in &table().by_lang {
            for command in [Command::StopAndPaste, Command::StopAndSend] {
                let said = &by_command.iter().find(|(c, _)| *c == command).unwrap().1;
                assert!(said.len() >= 2, "{lang} {command:?}");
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
            "anew line",
            "Это подстрока, новаястрока.",
            "новая подстрока",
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
        assert_eq!(cmd(said.does), Command::NewLine);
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
        add(own, &[], command, phrase).unwrap().phrase
    }

    #[test]
    fn a_users_phrase_is_at_most_sixty_characters_after_trimming() {
        let phrase = |n: usize| format!("go {}", "x".repeat(n - 3));
        let mut own = Vec::new();
        assert_eq!(phrase(59).chars().count(), 59);
        assert_eq!(added(&mut own, Command::Stop, &phrase(59)), phrase(59));
        assert_eq!(added(&mut own, Command::NewLine, &phrase(60)), phrase(60));
        assert_eq!(
            add(&mut own, &[], Command::Stop, &phrase(61)),
            Err(PhraseError::TooLong)
        );
        let long = format!("go {}", "ж".repeat(58));
        assert_eq!(
            add(&mut own, &[], Command::Stop, &long),
            Err(PhraseError::TooLong),
            "characters, not bytes"
        );
        let padded = format!("  \t{}  \n", phrase(60).replace("go x", "go   x"));
        assert!(padded.chars().count() > 60);
        assert_eq!(
            add(&mut own, &[], Command::NewLine, &padded),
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
                add(&mut own, &[], Command::Stop, phrase),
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
                add(&mut own, &[], Command::Stop, phrase),
                Err(PhraseError::TooShort),
                "{phrase:?}"
            );
        }
        assert_eq!(added(&mut own, Command::Stop, "abcdefgh"), "abcdefgh", "8");
        assert_eq!(added(&mut own, Command::Stop, "go on"), "go on");
        assert_eq!(added(&mut own, Command::NewLine, "linebreak"), "linebreak");
        assert_eq!(
            add(&mut own, &[], Command::NewLine, "停"),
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
                add(&mut own, &[], Command::NewParagraph, phrase),
                Err(PhraseError::Taken(other)),
                "{phrase}"
            );
        }
        assert_eq!(
            add(&mut own, &[], Command::NewLine, "neue zeile"),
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
                add(&mut own, &[], Command::Stop, variant),
                Err(PhraseError::Taken(Command::NewLine)),
                "{variant}"
            );
            assert_eq!(
                add(&mut own, &[], Command::NewLine, variant),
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
        let said = super::command("Okay, all written. That will do!", &own, &[]).unwrap();
        assert_eq!(
            (cmd(said.does), said.before, said.phrase),
            (Command::Stop, "Okay, all written.", "That will do!")
        );
        assert_eq!(
            super::command("写完了下行", &own, &[]).map(|s| (s.before, cmd(s.does))),
            Some(("写完了", Command::NewLine))
        );
        assert_eq!(
            super::command("that will do it", &own, &[]),
            None,
            "not at the end"
        );
        assert_eq!(command("Okay. That will do!"), None, "only with the phrase");
        assert_eq!(
            super::command("new line", &own, &[]).map(|s| cmd(s.does)),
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
        assert_eq!(super::command("Okay. That will do!", &own, &[]), None);
        assert_eq!(remove(&mut own, Command::Stop, "that will do"), None);
        assert_eq!(own.len(), 1);
    }

    #[test]
    fn the_phrase_that_covers_more_text_wins_between_the_users_and_a_built_in_one() {
        let mut own = Vec::new();
        added(&mut own, Command::Stop, "and a new line");
        assert_eq!(
            super::command("Fine and a new line", &own, &[]).map(|s| (s.before, cmd(s.does))),
            Some(("Fine", Command::Stop))
        );
        assert_eq!(
            super::command("Fine, a new line", &own, &[]).map(|s| (s.before, cmd(s.does))),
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

    fn insert(text: &str) -> Effect {
        Effect::Insert { text: text.into() }
    }

    fn stop(action: Option<&str>, ending: Ending) -> Effect {
        Effect::Stop(StopWith {
            action: action.map(str::to_string),
            ending,
        })
    }

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|p| p.to_string()).collect()
    }

    /// `commands` with one more, `id`, or the error.
    fn made(
        commands: &mut Vec<OwnCommand>,
        own: &[UserPhrase],
        id: &str,
        said: &[&str],
        effect: Effect,
    ) -> Result<OwnCommand, CommandError> {
        command_add(commands, own, id.into(), id, &strings(said), effect)
    }

    #[test]
    fn an_own_commands_phrase_ends_a_text_like_a_built_in_one_and_says_its_effect() {
        let mut commands = Vec::new();
        made(
            &mut commands,
            &[],
            "sig",
            &["my signature"],
            insert("Best,\nAlex"),
        )
        .unwrap();
        let with = stop(Some("summarize"), Ending::PasteAndSend);
        made(
            &mut commands,
            &[],
            "send",
            &["ship it now", "send it off"],
            with,
        )
        .unwrap();
        let said = |text| super::command(text, &[], &commands);
        let alone = said("My signature.").unwrap();
        assert_eq!(
            (alone.does, alone.before),
            (Does::Insert("Best,\nAlex"), "")
        );
        let end = said("Thanks for all. MY SIGNATURE!").unwrap();
        assert_eq!(end.before, "Thanks for all.");
        assert_eq!(end.phrase, "MY SIGNATURE!");
        let comma = said("Send it to, my signature").unwrap();
        assert_eq!(comma.before, "Send it to", "the dangling comma goes");
        let StopWith { action, ending } =
            &said("Okay, send it off.").unwrap().does.stops().unwrap();
        assert_eq!(
            (action.as_deref(), *ending),
            (Some("summarize"), Ending::PasteAndSend)
        );
        assert_eq!(said("Okay, ship it now.").unwrap().before, "Okay");
        assert_eq!(said("my signature please"), None, "not at the end");
        assert_eq!(said("signature"), None);
        assert_eq!(
            said("new line").map(|s| cmd(s.does)),
            Some(Command::NewLine),
            "the built-in ones stay"
        );
        assert_eq!(
            Does::Command(Command::Stop).stops(),
            Some(StopWith::default())
        );
        assert_eq!(Does::Command(Command::NewLine).stops(), None);
        assert_eq!(Does::Insert("x").stops(), None);
    }

    #[test]
    fn one_phrase_says_one_thing_across_built_in_own_phrases_and_own_commands() {
        let mut own = Vec::new();
        added(&mut own, Command::Stop, "that will do");
        let mut commands = Vec::new();
        made(
            &mut commands,
            &own,
            "sig",
            &["my signature"],
            insert("Alex"),
        )
        .unwrap();
        let refused = |commands: &mut Vec<OwnCommand>, phrase: &str| {
            made(commands, &own, "new", &[phrase], insert("x")).unwrap_err()
        };
        let phrase = |p: &str, e| CommandError::Phrase(p.into(), e);
        assert_eq!(
            refused(&mut commands, "Neue Zeile!"),
            phrase("Neue Zeile!", PhraseError::Taken(Command::NewLine)),
            "a built-in phrase, any language"
        );
        assert_eq!(
            refused(&mut commands, "закончить запись"),
            phrase("закончить запись", PhraseError::Taken(Command::Stop))
        );
        assert_eq!(
            refused(&mut commands, "THAT will do"),
            phrase("THAT will do", PhraseError::Taken(Command::Stop)),
            "an own phrase of a built-in command"
        );
        assert_eq!(
            refused(&mut commands, "My  signature."),
            phrase("My  signature.", PhraseError::TakenByOwn("sig".into())),
            "another own command"
        );
        assert_eq!(
            add(
                &mut own.clone(),
                &commands,
                Command::NewLine,
                "my signature"
            ),
            Err(PhraseError::TakenByOwn("sig".into())),
            "an own phrase of a built-in command checks the own commands too"
        );
        assert_eq!(
            made(
                &mut commands,
                &own,
                "two",
                &["go on now", "Go on, now!"],
                insert("x")
            ),
            Err(phrase("Go on, now!", PhraseError::Twice)),
            "twice in one command"
        );
        assert_eq!(
            refused(&mut commands, "pause"),
            phrase("pause", PhraseError::TooShort)
        );
        assert_eq!(
            refused(&mut commands, " ? "),
            phrase(" ? ", PhraseError::Empty)
        );
        let long = format!("go {}", "x".repeat(MAX_PHRASE_CHARS - 2));
        assert_eq!(
            refused(&mut commands, &long),
            phrase(&long, PhraseError::TooLong)
        );
        assert_eq!(commands.len(), 1, "nothing refused is kept");
    }

    #[test]
    fn an_own_commands_name_text_and_phrases_are_cleaned_and_bounded() {
        let mut commands = Vec::new();
        let name = |n: usize| format!("N {}", "x".repeat(n - 2));
        let text = |n: usize| format!("a{}b", "\n".repeat(n - 2));
        let ok = command_add(
            &mut commands,
            &[],
            "a".into(),
            &format!("  {}  ", name(MAX_NAME_CHARS).replace("N ", "N \t ")),
            &strings(&["  go   on now "]),
            insert(&format!(" \n{}\t", text(MAX_TEXT_CHARS))),
        )
        .unwrap();
        assert_eq!(ok.name, name(MAX_NAME_CHARS), "40 after joining its spaces");
        assert_eq!(ok.phrases, ["go on now"]);
        assert_eq!(
            ok.effect,
            insert(&text(MAX_TEXT_CHARS)),
            "trimmed; breaks inside stay"
        );
        let try_one = |commands: &mut Vec<OwnCommand>, name: &str, said: &[&str], e: Effect| {
            command_add(commands, &[], "b".into(), name, &strings(said), e)
        };
        for (name, said, effect, error) in [
            (
                " \t",
                &["fine words"][..],
                insert("x"),
                CommandError::EmptyName,
            ),
            (
                &name(MAX_NAME_CHARS + 1)[..],
                &["fine words"][..],
                insert("x"),
                CommandError::NameTooLong,
            ),
            ("ok", &[][..], insert("x"), CommandError::NoPhrase),
            (
                "ok",
                &["fine words"][..],
                insert(" \n "),
                CommandError::EmptyText,
            ),
            (
                "ok",
                &["fine words"][..],
                insert(&text(MAX_TEXT_CHARS + 1)),
                CommandError::TextTooLong,
            ),
        ] {
            assert_eq!(
                try_one(&mut commands, name, said, effect),
                Err(error.clone()),
                "{error:?}"
            );
        }
        let multi = format!("ж{}ж", " ".repeat(5));
        assert_eq!(
            try_one(&mut commands, "ok", &["fine words"], insert(&multi))
                .unwrap()
                .effect,
            insert(&multi),
            "characters, not bytes; spaces inside stay"
        );
        assert_eq!(commands.len(), 2);
    }

    #[test]
    fn an_update_changes_only_what_is_given_and_keeps_its_own_phrases() {
        let mut commands = Vec::new();
        made(
            &mut commands,
            &[],
            "a",
            &["my signature", "sign it off"],
            insert("Alex"),
        )
        .unwrap();
        made(
            &mut commands,
            &[],
            "b",
            &["my address"],
            insert("Baker Street"),
        )
        .unwrap();
        let renamed = command_update(&mut commands, &[], "a", Some(" Sig "), None, None).unwrap();
        assert_eq!(renamed.name, "Sig");
        assert_eq!(
            renamed.phrases,
            ["my signature", "sign it off"],
            "its own: no Twice"
        );
        let order = stop(Some("clean_up"), Ending::Review);
        let changed =
            command_update(&mut commands, &[], "a", None, None, Some(order.clone())).unwrap();
        assert_eq!((changed.name.as_str(), &changed.effect), ("Sig", &order));
        let said = strings(&["My address"]);
        assert_eq!(
            command_update(&mut commands, &[], "a", None, Some(&said), None),
            Err(CommandError::Phrase(
                "My address".into(),
                PhraseError::TakenByOwn("b".into())
            ))
        );
        assert_eq!(
            command_update(&mut commands, &[], "a", None, Some(&[]), None),
            Err(CommandError::NoPhrase)
        );
        assert_eq!(
            command_update(&mut commands, &[], "zz", Some("x"), None, None),
            Err(CommandError::Unknown("zz".into()))
        );
        assert_eq!(commands[0], changed, "a refused update changes nothing");
        let swapped = strings(&["just my address"]);
        command_update(&mut commands, &[], "b", None, Some(&swapped), None).unwrap();
        assert!(
            super::command("my address", &[], &commands).is_none(),
            "the old one goes"
        );
        assert_eq!(
            command_remove(&mut commands, "b").map(|c| c.id).as_deref(),
            Some("b")
        );
        assert_eq!(command_remove(&mut commands, "b"), None);
        assert_eq!(commands.len(), 1);
    }

    #[test]
    fn a_load_drops_only_the_phrases_taken_meanwhile_and_keeps_every_command() {
        let mut own = Vec::new();
        added(&mut own, Command::Stop, "that will do");
        let saved = vec![
            OwnCommand {
                id: "a".into(),
                name: "A".into(),
                phrases: strings(&["new line", " my  signature ", "that will do", "x"]),
                effect: insert("Alex"),
            },
            OwnCommand {
                id: "b".into(),
                name: "B".into(),
                phrases: strings(&["MY SIGNATURE"]),
                effect: stop(Some("gone_action"), Ending::Paste),
            },
            OwnCommand {
                id: "a".into(),
                name: "Again".into(),
                phrases: strings(&["other words"]),
                effect: insert("x"),
            },
        ];
        let loaded = loaded(saved, &own);
        assert_eq!(loaded.len(), 2, "a repeated id goes");
        assert_eq!(loaded[0].phrases, ["my signature"]);
        assert_eq!(
            (loaded[1].phrases.len(), &loaded[1].effect),
            (0, &stop(Some("gone_action"), Ending::Paste)),
            "kept without phrases; its action is not checked here"
        );
    }

    #[test]
    fn effects_and_endings_keep_their_words_in_the_file() {
        let json = serde_json::to_value(insert("Hi")).unwrap();
        assert_eq!(json, serde_json::json!({ "kind": "insert", "text": "Hi" }));
        let json = serde_json::to_value(stop(None, Ending::AsSet)).unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "kind": "stop", "action": null, "ending": "as_set" })
        );
        let short: Effect = serde_json::from_value(serde_json::json!({ "kind": "stop" })).unwrap();
        assert_eq!(
            short,
            stop(None, Ending::AsSet),
            "both stop options may be left out"
        );
        for ending in Ending::ALL {
            assert_eq!(Ending::from_key(ending.key()), Some(ending));
            assert_eq!(
                serde_json::to_value(ending).unwrap(),
                serde_json::json!(ending.key())
            );
        }
        assert_eq!(Ending::from_key("Review"), None);
        for set in AfterStop::ALL {
            assert_eq!(Ending::AsSet.after(set), set);
            assert_eq!(Ending::Review.after(set), AfterStop::Review);
            assert_eq!(Ending::Paste.after(set), AfterStop::Paste);
            assert_eq!(Ending::PasteAndSend.after(set), AfterStop::PasteAndSend);
        }
        assert_eq!(new_id(0x7f3a), "v7f3a");
    }

    #[test]
    fn a_tail_written_as_the_phrase_splits_as_an_exact_match_does() {
        let text = "Send the report, finish and paste.";
        assert_eq!(
            close_tail(text, "finish and paste"),
            Some(("Send the report", "finish and paste."))
        );
        assert_eq!(
            close_tail("Finish and paste.", "finish and paste"),
            Some(("", "Finish and paste.")),
            "the phrase alone leaves nothing before it"
        );
    }

    #[test]
    fn one_misheard_word_of_the_phrase_is_still_cut() {
        assert_eq!(
            close_tail("Send the report. Finish and pace.", "finish and paste"),
            Some(("Send the report.", "Finish and pace."))
        );
        assert_eq!(
            close_tail("Send it, finish and banana", "finish and paste"),
            Some(("Send it", "finish and banana")),
            "three words, two the same"
        );
        assert_eq!(
            close_tail("Send it. Finish, and pace.", "finish and paste"),
            Some(("Send it.", "Finish, and pace.")),
            "a comma inside the phrase"
        );
    }

    #[test]
    fn a_phrase_written_in_one_word_more_or_less_is_cut_whole() {
        assert_eq!(
            close_tail("Send it. Finish and pay stay.", "finish and paste"),
            Some(("Send it.", "Finish and pay stay.")),
            "one word more"
        );
        assert_eq!(
            close_tail("Send it. Finish and paste.", "finish and paste it"),
            Some(("Send it.", "Finish and paste.")),
            "one word less"
        );
        assert_eq!(
            close_tail("Send it to a finish and paste", "finish and paste"),
            Some(("Send it to a", "finish and paste")),
            "the closest tail wins over one that takes a word more"
        );
    }

    #[test]
    fn a_different_ending_is_never_cut() {
        for text in [
            "I will finish the report tomorrow.",
            "Finish and",
            "pace",
            "",
            "Paste it and finish later.",
        ] {
            assert_eq!(close_tail(text, "finish and paste"), None, "{text}");
        }
        assert_eq!(
            close_tail("Stop the music", "stop it"),
            None,
            "two words, one different"
        );
        assert_eq!(close_tail("anything", ""), None, "no phrase");
        assert_eq!(
            close_tail("把它粘贴", "粘贴"),
            None,
            "scripts without spaces are left out"
        );
    }

    #[test]
    fn a_one_word_phrase_takes_one_letter_off_at_most() {
        assert_eq!(
            close_tail("Done. Finished.", "finished"),
            Some(("Done.", "Finished."))
        );
        assert_eq!(
            close_tail("Done. Finishes.", "finished"),
            Some(("Done.", "Finishes."))
        );
        assert_eq!(
            close_tail("Done. Finish.", "finished"),
            None,
            "two letters off"
        );
        assert_eq!(
            close_tail("Done. Fin ished.", "finished"),
            None,
            "never two words"
        );
        assert_eq!(
            close_tail("Finished it", "finished"),
            None,
            "not at the end"
        );
    }

    #[test]
    fn cyrillic_phrases_compare_as_latin_ones_do() {
        assert_eq!(
            close_tail("Пишу звіт. Закінчити запит.", "закінчити запис"),
            Some(("Пишу звіт.", "Закінчити запит."))
        );
        assert_eq!(
            close_tail("Пишу отчёт, закончить запись", "закончить запись"),
            Some(("Пишу отчёт", "закончить запись"))
        );
        assert_eq!(close_tail("Пишу звіт завтра.", "закінчити запис"), None);
    }

    #[test]
    fn a_phrase_with_a_middle_word_written_a_little_differently_is_its_command() {
        let said = command("Пишу отчёт. Закончить записи и отправить.").unwrap();
        assert_eq!(cmd(said.does), Command::StopAndSend);
        assert_eq!(said.before, "Пишу отчёт.");
        assert_eq!(said.phrase, "Закончить записи и отправить.");
        for (text, wanted) in [
            ("закончить записи и вставить", Command::StopAndPaste),
            ("Ну всё, стоп записи и отправить!", Command::StopAndSend),
            ("закінчити записи і надіслати", Command::StopAndSend),
            ("закінчити записи і вставити", Command::StopAndPaste),
            ("Done. Stop recordings and send.", Command::StopAndSend),
            ("Done, end recordinx and paste", Command::StopAndPaste),
        ] {
            assert_eq!(command(text).map(|s| cmd(s.does)), Some(wanted), "{text}");
        }
    }

    #[test]
    fn a_middle_word_may_differ_by_its_length_and_the_phrase_by_two_edits_in_all() {
        let does = |text| command(text).map(|s| cmd(s.does));
        assert_eq!(
            does("закінчити записи і надіслати"),
            Some(Command::StopAndSend),
            "5 letters, 1 edit"
        );
        assert_eq!(
            does("закінчити запи і надіслати"),
            Some(Command::StopAndSend),
            "a letter less"
        );
        assert_eq!(
            does("закінчити записів і надіслати"),
            None,
            "5 letters, 2 edits"
        );
        assert_eq!(
            does("end recordinx and send"),
            Some(Command::StopAndSend),
            "9 letters, 1 edit"
        );
        assert_eq!(
            does("end rekordink and send"),
            Some(Command::StopAndSend),
            "9 letters, 2 edits"
        );
        assert_eq!(does("end rekortink and send"), None, "9 letters, 3 edits");
        assert_eq!(does("stop ant send"), None, "3 letters, 1 edit");
        assert_eq!(
            does("закончить напись и отправить"),
            None,
            "another first letter"
        );
        assert_eq!(does("закончить записи отправить"), None, "a word less");
        assert_eq!(does("закончить записи и и отправить"), None, "a word more");
        let mut own = Vec::new();
        added(&mut own, Command::NewLine, "открой свою папку");
        added(
            &mut own,
            Command::NewParagraph,
            "открой зелёную прекрасную папку",
        );
        let does = |text| super::command(text, &own, &[]).map(|s| cmd(s.does));
        assert_eq!(does("открой свои папку"), None, "4 letters, 1 edit");
        assert_eq!(
            does("открой зелёнуя прекрасню папку"),
            Some(Command::NewParagraph),
            "1 edit in two words"
        );
        assert_eq!(
            does("открой зелёнуя прекрасня папку"),
            None,
            "3 edits in all"
        );
    }

    #[test]
    fn a_phrase_with_its_first_or_last_word_changed_is_no_command() {
        for text in [
            "закончит запись и отправить",
            "закончиь записи и отправить",
            "закончить записи и отправит",
            "закончить запись и тправить",
            "закончить записи и вставит",
            "з нового рядкаа",
            "с новой строчки",
            "stop recording and sent",
            "Stop recordings and sends",
        ] {
            assert_eq!(command(text), None, "{text}");
        }
    }

    #[test]
    fn a_stop_phrase_whose_last_word_comes_in_another_form_is_its_command() {
        assert_eq!(
            ends("Пишу отчёт. Закончить записи."),
            Some(("Пишу отчёт.", Command::Stop))
        );
        for (text, wanted) in [
            ("Закончить записи.", Command::Stop),
            ("закончи записи", Command::Stop),
            ("Ну всё, останови записи!", Command::Stop),
            ("остановить запис", Command::Stop),
            ("завершить записью", Command::Stop),
            ("закончить диктовки", Command::Stop),
            ("я не встиг закінчити записи", Command::Stop),
            ("зупини записи", Command::Stop),
            ("zakończ nagrywania", Command::Stop),
            ("koniec nagrywanie", Command::Stop),
            ("зупинити запису", Command::Stop),
            ("beigt ieraksta", Command::Stop),
            ("закончить записи и вставить", Command::StopAndPaste),
            ("закончи записи и отправь", Command::StopAndSend),
        ] {
            assert_eq!(command(text).map(|s| cmd(s.does)), Some(wanted), "{text}");
        }
    }

    #[test]
    fn a_stop_phrase_with_more_than_its_ending_changed_or_not_at_the_end_is_no_command() {
        for text in [
            "закончить записывать",
            "закончить записку",
            "закончить записям",
            "заверши запит",
            "…і заверши запит.",
            "Потрібно завершити запит.",
            "зупинити запит",
            "закінчити запит",
            "остановить записк",
            "zakończ nagrywanik",
            "записи закончить не могу",
            "закончить записи завтра",
            "надо закончить записи и поехать домой",
            "мы закончили записи",
            "закончил записи",
            "нажми кнопку стоп записи",
            "стоп диктовки",
            "закончить новые записи и",
            "I want to stop recordings",
            "Aufnahmen beenden",
            "Aufnahme beendet",
        ] {
            assert_eq!(command(text), None, "{text}");
        }
    }

    #[test]
    fn a_phrase_of_one_or_two_words_is_said_exactly_only() {
        for text in [
            "стоп записи",
            "закончить зописи",
            "закончить запиши",
            "neue Zeilen",
            "нова строка",
            "новоя строка",
            "stop recordinx",
            "end rekordink",
            "delete lasst",
        ] {
            assert_eq!(command(text), None, "{text}");
        }
    }

    #[test]
    fn an_exact_phrase_wins_over_a_near_one_of_another_command() {
        let mut own = Vec::new();
        added(&mut own, Command::NewLine, "закончить записи и отправить");
        let does = |text| super::command(text, &own, &[]).map(|s| (s.before, cmd(s.does)));
        assert_eq!(
            does("Итак, закончить записи и отправить"),
            Some(("Итак", Command::NewLine))
        );
        assert_eq!(
            does("Итак, закончить запись и отправить"),
            Some(("Итак", Command::StopAndSend))
        );
        assert_eq!(
            does("закончить записа и отправить"),
            None,
            "1 edit from both: a tie"
        );
        assert_eq!(
            does("закончить записии и отправить"),
            Some(("", Command::NewLine)),
            "1 edit from the user's, too many from the built-in one"
        );
        assert_eq!(
            does("закончить записи и вставить"),
            Some(("", Command::StopAndPaste))
        );
    }

    #[test]
    fn near_phrases_of_two_meanings_at_one_distance_say_nothing() {
        let mut commands = Vec::new();
        made(
            &mut commands,
            &[],
            "a",
            &["открыть синюю папку"],
            insert("A"),
        )
        .unwrap();
        made(
            &mut commands,
            &[],
            "b",
            &["открыть синяя папку"],
            insert("B"),
        )
        .unwrap();
        let does = |text| super::command(text, &[], &commands).map(|s| s.does);
        assert_eq!(does("открыть синюю папку"), Some(Does::Insert("A")));
        assert_eq!(does("открыть синяя папку"), Some(Does::Insert("B")));
        assert_eq!(does("открыть синяю папку"), None, "1 edit from both");
        assert_eq!(
            does("открыть синю папку"),
            Some(Does::Insert("A")),
            "1 edit from A, 2 from B"
        );
        let mut own = Vec::new();
        added(&mut own, Command::NewLine, "открыть синяю папку");
        let does = |text| super::command(text, &own, &commands).map(|s| s.does);
        assert_eq!(
            does("открыть синяю папку"),
            Some(Does::Command(Command::NewLine))
        );
        assert_eq!(does("открыть синюя папку"), None, "1 edit from two");
    }

    #[test]
    fn send_and_paste_are_never_taken_for_each_other() {
        for (paste, send) in [
            (
                "закончить записи и вставить",
                "закончить записи и отправить",
            ),
            (
                "закінчити записи і вставити",
                "закінчити записи і відправити",
            ),
            ("stop recordings and paste", "stop recordings and send"),
            ("end recordinx and paste", "end recordinx and send"),
        ] {
            assert_eq!(
                command(paste).map(|s| cmd(s.does)),
                Some(Command::StopAndPaste)
            );
            assert_eq!(
                command(send).map(|s| cmd(s.does)),
                Some(Command::StopAndSend)
            );
        }
    }

    #[test]
    fn a_near_phrase_before_more_words_or_in_a_single_word_or_unspaced_script_is_no_command() {
        let mut own = Vec::new();
        added(&mut own, Command::NewLine, "абракадабра");
        for text in [
            "закончить записи и отправить, а потом поедем",
            "Закончить записи и отправить ему",
            "а потом закончить записи и отправить ещё раз",
            "stop recordings and send them",
            "fermaregistrazioni",
            "абракадабры",
            "абракадабр",
            "録音停上",
            "次の列",
            "เริ่มบรรทัดไหม",
        ] {
            assert_eq!(super::command(text, &own, &[]), None, "{text}");
        }
        assert!(super::command("абракадабра", &own, &[]).is_some());
    }

    #[test]
    fn ordinary_speech_near_a_phrase_is_no_command() {
        for text in [
            "мы вчера закончили записи и отправили",
            "Закончились записи.",
            "надо закончить записку",
            "нужна новая строчная буква",
            "нові рядки",
            "новые строки",
            "мы закончили записи",
            "мы закончили запись",
            "ми закінчили запис",
            "вони закінчили запис і відправили",
            "нажми кнопку стоп записи",
            "мы нашли новые абзацы",
            "Вчера мы закончили запись и отправили её.",
            "Она закончила запись и вставила ссылку",
            "Мы закончили запись и вставили",
            "ми закінчили запис і надіслали",
            "вона закінчила запис і вставила",
            "надо закончить запись и отправиться",
            "надо закончить запись и отправила",
            "треба закінчити запис і відправитись",
            "they stopped recording",
            "please start recording",
            "the new lines",
            "delete lasts",
            "we listened to the end recordings",
            "I want to stop recordings",
            "a new paragraphs",
            "we stopped recording and sent",
            "They stopped recordings and pasted",
            "I had to stop recording and sending",
            "I had to stop recording and pasted",
        ] {
            assert_eq!(command(text), None, "{text}");
        }
        assert_eq!(
            ends("Он не успел закончить запись."),
            Some(("Он не успел", Command::Stop)),
            "exact, as before"
        );
    }

    #[test]
    fn no_built_in_phrase_is_near_one_of_another_command() {
        let lines = &table().lines;
        let keys = &table().keys;
        let mut near = Vec::new();
        for (a, ka) in lines.iter().zip(keys) {
            for (b, kb) in lines.iter().zip(keys) {
                let (wa, wb): (Vec<&str>, Vec<&str>) =
                    (ka.split(' ').collect(), kb.split(' ').collect());
                if a.command != b.command
                    && !ka.chars().any(unspaced)
                    && near_words(&wa, &wb, true).is_some()
                {
                    near.push((a.lang, ka, b.lang, kb));
                }
            }
        }
        assert_eq!(near, [], "near phrases of two commands");
    }
}
