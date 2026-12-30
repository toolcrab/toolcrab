//! One dictation and every change to it. Pure: the caller passes ids, times and results, and
//! writes the record after each change.

use std::fmt;

use serde::{Deserialize, Serialize};
use toolcrab_platform::AppId;
use toolcrab_speech::SAMPLE_RATE;
use toolcrab_speech::filter;
use toolcrab_speech::language::Source;
use toolcrab_speech::pipeline::ChunkText;

use super::replacements::Replacement;
use super::voice::{Command, StopWith};
use super::worker::Failure;

/// Where a dictation is. [`Dictation::recovered`] is a flag beside it, not a state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// The microphone is on; chunks may already be decoded.
    Recording,
    /// Recorded, waiting for the worker.
    Pending,
    /// The worker decodes it.
    Transcribing,
    Done,
    /// Decoding failed; the audio is kept and [`Dictation::retry`] queues it again.
    Failed,
}

/// Why a Pending dictation is not being decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Waiting {
    NoModel,
    Downloading,
}

/// Whether `audio.wav` is still there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Audio {
    Kept,
    /// Removed by retention, or found missing.
    Expired,
}

/// How a chunk's language was chosen ([`Source`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChunkSource {
    Detected,
    Previous,
    Next,
    Remembered,
    Fallback,
    Only,
    Weak,
}

impl From<Source> for ChunkSource {
    fn from(source: Source) -> Self {
        match source {
            Source::Detected => Self::Detected,
            Source::Previous => Self::Previous,
            Source::Next => Self::Next,
            Source::Remembered => Self::Remembered,
            Source::Fallback => Self::Fallback,
            Source::Only => Self::Only,
            Source::Weak => Self::Weak,
        }
    }
}

/// One decoded chunk, as [`ChunkText`] gave it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Chunk {
    /// First sample of the dictation's audio, at [`toolcrab_speech::SAMPLE_RATE`].
    pub start: u32,
    /// The sample after the last one.
    pub end: u32,
    /// A Whisper language code.
    pub lang: String,
    /// The raw probability of the chunk's own detection; `None` when it was not detected.
    pub p: Option<f32>,
    pub source: ChunkSource,
    /// Never empty; the recognition, also for a marked chunk; the text an own command inserts
    /// in place of its phrase ([`crate::voice::Effect::Insert`]).
    pub text: String,
    /// A stock phrase was dropped from the text.
    pub dropped_stock: bool,
    pub decode_ms: u32,
    /// `None`: `text` goes into the dictation's text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark: Option<Mark>,
}

/// Why a chunk's words are not in the dictation's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mark {
    /// Said as a voice command: gives its break ([`Command::NewLine`],
    /// [`Command::NewParagraph`]) or nothing.
    Command(Command),
    /// Taken out by a later [`Command::DeleteLast`].
    Deleted,
}

impl Chunk {
    /// What the chunk gives the text: its words, a break, or `None`.
    fn gives(&self) -> Option<Piece<'_>> {
        match self.mark {
            None => Some(Piece::Words(&self.text)),
            Some(Mark::Command(Command::NewLine)) => Some(Piece::Break("\n")),
            Some(Mark::Command(Command::NewParagraph)) => Some(Piece::Break("\n\n")),
            Some(
                Mark::Command(
                    Command::Stop
                    | Command::StopAndPaste
                    | Command::StopAndSend
                    | Command::DeleteLast,
                )
                | Mark::Deleted,
            ) => None,
        }
    }
}

enum Piece<'a> {
    Words(&'a str),
    Break(&'static str),
}

/// The text `chunks` give ([`Dictation::joined`]).
fn join(chunks: &[Chunk]) -> String {
    let mut out = String::new();
    let mut words: Vec<&str> = Vec::new();
    for piece in chunks.iter().filter_map(Chunk::gives) {
        match piece {
            Piece::Words(text) => words.push(text),
            Piece::Break(text) => {
                out.push_str(&filter::join(&words));
                out.push_str(text);
                words.clear();
            }
        }
    }
    out.push_str(&filter::join(&words));
    out.trim().to_string()
}

impl From<ChunkText> for Chunk {
    fn from(chunk: ChunkText) -> Self {
        Self {
            start: chunk.span.start,
            end: chunk.span.end,
            lang: chunk.lang.0,
            p: chunk.p,
            source: chunk.source.into(),
            text: chunk.text,
            dropped_stock: chunk.dropped_stock,
            decode_ms: chunk.decode_ms,
            mark: None,
        }
    }
}

/// Audio missing from the file: the recorder's [`toolcrab_speech::recorder::RecEvent::Gap`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gap {
    /// The sample of the file where it is missing.
    pub at: u32,
    pub ms: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Dictation {
    /// The session folder's name ([`crate::store::new_id`]).
    pub id: String,
    /// Unix milliseconds.
    pub started_at: u64,
    /// Length of the recording; set at `stop`.
    pub duration_ms: u64,
    pub state: State,
    /// Only with [`State::Pending`].
    pub waiting: Option<Waiting>,
    /// Interrupted by a quit or a crash and picked up at the next start, or by a delete that
    /// failed: never delivered. Stays until a continuation of it is stopped
    /// ([`Dictation::stop`]).
    pub recovered: bool,
    /// Samples already decoded; the next job starts here.
    pub consumed: u32,
    pub chunks: Vec<Chunk>,
    /// The chunks joined ([`Dictation::joined`]), or the user's text once `edited_at` is set.
    pub text: String,
    /// Unix ms of the last [`Dictation::edit`]; `None` while `text` is the recognized one. The
    /// chunks keep the recognition, so joining them gives the original back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_at: Option<u64>,
    /// The language code a translation wrote `text` in; `None`: the chunks tell, as after a
    /// continuation put its words into `text`. An edit keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_lang: Option<String>,
    /// The id of the model that decoded it, from its first [`Dictation::take`].
    pub model: Option<String>,
    /// The app in front at the start; `None` when unknown or when it was Toolcrab itself.
    pub app: Option<AppId>,
    /// The ids of its tags ([`crate::tags::Tag::id`]), each once, in the order they were added.
    #[serde(default)]
    pub labels: Vec<String>,
    pub audio: Audio,
    pub gaps: Vec<Gap>,
    /// Why it failed, in English.
    pub error: Option<String>,
    /// What it failed on; `None` too for a failure from before this was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<Failure>,
    /// The texts before each text action or continuation and each edit after one, oldest first;
    /// [`Dictation::undo`] steps back through them. The first is the text before the first of
    /// them, kept when the stack is capped ([`MAX_VERSIONS`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub versions: Vec<Version>,
    /// A recording that goes on after the dictation was Done, from its start until its words
    /// are in `text` or it is cancelled; `None` otherwise. Meanwhile `text` stays as it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continued: Option<Continuation>,
    /// How its recording was stopped: the action of an own Stop command
    /// ([`crate::voice::Effect::Stop`]) and the ending its delivery follows, decided at the stop,
    /// never [`crate::voice::Ending::AsSet`]. The last stop's: a continuation's replaces it.
    /// `None` or that ending in a file from before the ending was always kept: the setting at the
    /// delivery decides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped_by: Option<StopWith>,
    /// Set when its text is never handed on once decoded; the last stop's, as `stopped_by`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet: Option<Quiet>,
    /// The pairs its text actions' results taught the user's replacements
    /// ([`crate::replacements::learned_names`]), oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub learned: Vec<Replacement>,
    /// Unix ms of its last paste into another app that tagged it [`crate::tags::PROMPT`] or found
    /// it tagged so; `None` for a record from before this was kept, or never pasted so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pasted_at: Option<u64>,
}

/// Why the text of a dictation is not handed on ([`Dictation::quiet`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quiet {
    /// Stopped quietly ([`crate::DictationHandle::stop_quietly`]): a new one without words is
    /// deleted once decoded.
    Stopped,
    /// Its review was closed before its text was done, or it was retried after a quiet stop:
    /// kept, also without words.
    ReviewClosed,
}

/// More words recorded into a Done dictation ([`Dictation::resume`]): appended to its audio and
/// chunks, they go into the kept text at `at` once decoded ([`insert`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Continuation {
    /// The first sample of the new audio; the chunks from here on are the new words.
    pub from: u32,
    /// The text the new words go into: the dictation's text at the start, or empty when the
    /// user emptied the field (then [`Dictation::text`] keeps the one before).
    pub text: String,
    /// A byte offset in `text` on a char boundary.
    pub at: usize,
}

/// The most entries of [`Dictation::versions`].
pub const MAX_VERSIONS: usize = 20;

/// A text of a dictation that a later step replaced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Version {
    pub text: String,
    /// [`Dictation::edited_at`] with that text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_at: Option<u64>,
    /// [`Dictation::text_lang`] with that text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
    /// The id of the text action ([`crate::actions::Action::id`]) whose result replaced it;
    /// `None` when an edit or a continuation did.
    pub action: Option<String>,
    /// Unix ms of the replacement.
    pub at: u64,
}

/// A change that does not apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Another dictation is recording.
    AlreadyRecording,
    /// A dictation with this id exists.
    IdTaken,
    /// `action` does not apply to a dictation in `state`.
    Wrong { action: Action, state: State },
    /// A chunk starts, or [`Dictation::advance`] goes, before the samples already consumed.
    Backwards { consumed: u32, at: u32 },
    /// A chunk that does not end after its start or has no text.
    BadChunk,
    /// A retry, continuation or playback of a dictation whose audio is gone.
    NoAudio,
    /// An edit to a text that is empty or only whitespace.
    EmptyText,
    /// An undo without an earlier text.
    NothingToUndo,
}

/// The changes [`Refusal::Wrong`] names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Stop,
    Wait,
    Take,
    Append,
    Advance,
    Gap,
    Done,
    Fail,
    Retry,
    Recover,
    Edit,
    Rewrite,
    Undo,
    Continue,
    Cancel,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyRecording => write!(f, "a dictation is already recording"),
            Self::IdTaken => write!(f, "a dictation with this id exists"),
            Self::Wrong { action, state } => {
                let action = format!("{action:?}").to_lowercase();
                let state = format!("{state:?}").to_lowercase();
                write!(f, "cannot {action} a dictation that is {state}")
            }
            Self::Backwards { consumed, at } => {
                write!(f, "sample {at} is before the {consumed} already decoded")
            }
            Self::BadChunk => write!(f, "a chunk needs text and an end after its start"),
            Self::NoAudio => write!(f, "the recording of this dictation is gone"),
            Self::EmptyText => write!(f, "the text is empty; delete the dictation instead"),
            Self::NothingToUndo => write!(f, "there is nothing to undo"),
        }
    }
}

impl std::error::Error for Refusal {}

/// A new dictation `id` that starts recording at `started_at` with `app` in front; refused
/// while one of `existing` records or has the same id.
pub fn start(
    existing: &[Dictation],
    id: String,
    started_at: u64,
    app: Option<AppId>,
) -> Result<Dictation, Refusal> {
    if existing.iter().any(|d| d.state == State::Recording) {
        return Err(Refusal::AlreadyRecording);
    }
    if existing.iter().any(|d| d.id == id) {
        return Err(Refusal::IdTaken);
    }
    Ok(Dictation {
        id,
        started_at,
        duration_ms: 0,
        state: State::Recording,
        waiting: None,
        recovered: false,
        consumed: 0,
        chunks: Vec::new(),
        text: String::new(),
        edited_at: None,
        text_lang: None,
        model: None,
        app,
        labels: Vec::new(),
        audio: Audio::Kept,
        gaps: Vec::new(),
        error: None,
        failure: None,
        versions: Vec::new(),
        continued: None,
        stopped_by: None,
        quiet: None,
        learned: Vec::new(),
        pasted_at: None,
    })
}

/// `text` trimmed at both ends as an edit is ([`Dictation::edit`]), with byte offset `at` in
/// `text` moved into it: an `at` past the end or off a char boundary is the end, one in the
/// trimmed whitespace the nearer end, one strictly inside a word the end of that word.
pub fn caret(text: &str, at: usize) -> (&str, usize) {
    let at = if text.is_char_boundary(at) {
        at
    } else {
        text.len()
    };
    let lead = text.len() - text.trim_start().len();
    let kept = text.trim();
    let at = at.saturating_sub(lead).min(kept.len());
    (kept, word_end(kept, at))
}

/// Apostrophes and hyphens that join the letters on both sides into one word.
const JOINERS: &[char] = &['\'', '’', '-', '‐'];

/// The end of the word that byte offset `at` (a char boundary) of `text` stands strictly
/// inside: a letter or digit, or a joiner between two, on both sides; else `at`.
fn word_end(text: &str, at: usize) -> usize {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let alnum = |i: usize| chars.get(i).is_some_and(|&(_, c)| c.is_alphanumeric());
    let in_word = |i: usize| {
        alnum(i)
            || (chars.get(i).is_some_and(|&(_, c)| JOINERS.contains(&c))
                && i > 0
                && alnum(i - 1)
                && alnum(i + 1))
    };
    let i = chars.partition_point(|&(b, _)| b < at);
    if i == 0 || !in_word(i - 1) || !in_word(i) {
        return at;
    }
    let end = (i..).find(|&j| !in_word(j)).unwrap_or(chars.len());
    chars.get(end).map_or(text.len(), |&(b, _)| b)
}

/// Punctuation that takes no space before it.
const CLOSING: &[char] = &[
    '.', ',', ';', ':', '!', '?', '…', ')', ']', '}', '»', '”', '\n',
];
/// What takes no space after it.
const OPENING: &[char] = &['(', '[', '{', '«', '“', '„', '¿', '¡', '\n'];
/// The ends of a sentence that give way to the punctuation already after the insert.
const SENTENCE_END: &[char] = &['.', '!', '?', '…'];

/// `words` (trimmed) put into `text` at byte offset `at` (the end when past it or off a char
/// boundary). The spaces and tabs around `at` give way to one space on each side, but none at
/// an end of `text`, after a line break or an opening bracket or quote, or before a line break
/// or punctuation. `words` come as a sentence: in the middle of one their first letter goes lower
/// case unless the first word is an acronym or the English "I"; before punctuation, a lower-case
/// letter or a digit their sentence end goes. A proper name first is lower-cased too. Words that
/// come to nothing leave `text` as it is.
pub fn insert(text: &str, at: usize, words: &str) -> String {
    let at = if text.is_char_boundary(at) {
        at
    } else {
        text.len()
    };
    let blank: &[char] = &[' ', '\t'];
    let (left, right) = text.split_at(at);
    let (left, right) = (
        left.trim_end_matches(blank),
        right.trim_start_matches(blank),
    );
    let mut words = words.trim();
    if right.starts_with(CLOSING) && !right.starts_with('\n') || goes_on(right) {
        words = words.trim_end_matches(SENTENCE_END).trim_end();
    }
    if words.is_empty() {
        return text.to_string();
    }
    let lowered: String;
    if mid_sentence(left) && !keeps_capital(words) {
        let mut chars = words.chars();
        lowered = chars.next().map_or_else(String::new, |first| {
            first.to_lowercase().chain(chars).collect()
        });
        words = &lowered;
    }
    let before = if left.is_empty() || left.ends_with(OPENING) {
        ""
    } else {
        " "
    };
    let after = if right.is_empty() || right.starts_with(CLOSING) {
        ""
    } else {
        " "
    };
    format!("{left}{before}{words}{after}{right}")
}

/// Closing brackets and quotes that may follow a sentence end.
const AFTER_END: &[char] = &[')', ']', '}', '»', '”', '"', '\''];

/// Whether `left`, the text before an insert without its trailing spaces and tabs, stops in the
/// middle of a sentence: not empty, and not after a sentence end (closing brackets and quotes
/// after it aside) or a line break.
fn mid_sentence(left: &str) -> bool {
    let left = left.trim_end_matches(AFTER_END);
    !(left.is_empty() || left.ends_with(SENTENCE_END) || left.ends_with('\n'))
}

/// Whether `right`, the text after an insert without its leading spaces and tabs, carries a
/// sentence on: it starts with a lower-case letter or a digit.
fn goes_on(right: &str) -> bool {
    right
        .chars()
        .next()
        .is_some_and(|c| c.is_lowercase() || c.is_numeric())
}

/// Whether the first word of `words` keeps its capital in the middle of a sentence: an acronym
/// (two or more letters, all capitals) or the English "I" (alone, or as in "I'm").
fn keeps_capital(words: &str) -> bool {
    let first = words.split_whitespace().next().unwrap_or("");
    let letters: Vec<char> = first.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.len() >= 2 && letters.iter().all(|c| c.is_uppercase()) {
        return true;
    }
    let mut rest = match first.strip_prefix('I') {
        Some(rest) => rest.chars(),
        None => return false,
    };
    match rest.next() {
        None => true,
        Some('\'' | '’') => rest.next().is_some_and(|c| c.is_ascii_alphabetic()),
        Some(c) => !c.is_alphabetic(),
    }
}

impl Dictation {
    fn only_in(&self, action: Action, states: &[State]) -> Result<(), Refusal> {
        if states.contains(&self.state) {
            Ok(())
        } else {
            Err(Refusal::Wrong {
                action,
                state: self.state,
            })
        }
    }

    /// Recording → Pending, `duration_ms` long, waiting for `waiting` (`None`: the model is
    /// there). It ends what an earlier interruption meant (`recovered`): the user is back.
    pub fn stop(&mut self, duration_ms: u64, waiting: Option<Waiting>) -> Result<(), Refusal> {
        self.only_in(Action::Stop, &[State::Recording])?;
        self.state = State::Pending;
        self.recovered = false;
        self.duration_ms = duration_ms;
        self.waiting = waiting;
        Ok(())
    }

    /// Pending or Transcribing → Pending, waiting for `waiting` (`None`: the model is there);
    /// what is decoded stays.
    pub fn wait(&mut self, waiting: Option<Waiting>) -> Result<(), Refusal> {
        self.only_in(Action::Wait, &[State::Pending, State::Transcribing])?;
        self.state = State::Pending;
        self.waiting = waiting;
        Ok(())
    }

    /// Pending → Transcribing by `model`; the model of the first take is kept.
    pub fn take(&mut self, model: &str) -> Result<(), Refusal> {
        self.only_in(Action::Take, &[State::Pending])?;
        self.state = State::Transcribing;
        self.waiting = None;
        self.model.get_or_insert_with(|| model.to_string());
        Ok(())
    }

    /// Adds a decoded chunk (while recording or transcribing) and moves `consumed` to its end.
    pub fn append(&mut self, chunk: Chunk) -> Result<(), Refusal> {
        self.push(chunk)?;
        self.rejoin();
        Ok(())
    }

    /// `text` follows the chunks, except while a continuation keeps it.
    fn rejoin(&mut self) {
        if self.continued.is_none() {
            self.text = self.joined();
        }
    }

    /// Adds a chunk said as `command`, as [`Dictation::append`] does; it gives the text only its
    /// break. [`Command::DeleteLast`] also marks the nearest earlier chunk that gives anything
    /// [`Mark::Deleted`] (none: nothing more); in a continuation only among its own chunks.
    pub fn command(&mut self, mut chunk: Chunk, command: Command) -> Result<(), Refusal> {
        chunk.mark = Some(Mark::Command(command));
        self.push(chunk)?;
        if command == Command::DeleteLast {
            let before = self.chunks.len() - 1;
            let own = self.new_chunks_at();
            if let Some(last) = self.chunks[own..before]
                .iter_mut()
                .rev()
                .find(|c| c.gives().is_some())
            {
                last.mark = Some(Mark::Deleted);
            }
        }
        self.rejoin();
        Ok(())
    }

    /// The text the chunks give: the words of a run of chunks joined as the engine joins
    /// segments ([`toolcrab_speech::filter::join`]), a break with no space on either side, breaks
    /// at either end left out.
    pub fn joined(&self) -> String {
        join(&self.chunks)
    }

    /// The words of the continuation so far, joined as [`Dictation::joined`] does; empty without
    /// one.
    pub fn added(&self) -> String {
        match self.continued {
            Some(_) => join(&self.chunks[self.new_chunks_at()..]),
            None => String::new(),
        }
    }

    /// The index of the first chunk of the continuation; 0 without one.
    fn new_chunks_at(&self) -> usize {
        match &self.continued {
            Some(c) => self.chunks.partition_point(|chunk| chunk.start < c.from),
            None => 0,
        }
    }

    fn push(&mut self, chunk: Chunk) -> Result<(), Refusal> {
        self.only_in(Action::Append, &[State::Recording, State::Transcribing])?;
        if chunk.end <= chunk.start || chunk.text.trim().is_empty() {
            return Err(Refusal::BadChunk);
        }
        if chunk.start < self.consumed {
            return Err(Refusal::Backwards {
                consumed: self.consumed,
                at: chunk.start,
            });
        }
        self.consumed = chunk.end;
        self.chunks.push(chunk);
        Ok(())
    }

    /// Marks the samples up to `to` as decoded, for the end of a job's window that had no
    /// further chunk; the same `to` again changes nothing.
    pub fn advance(&mut self, to: u32) -> Result<(), Refusal> {
        self.only_in(Action::Advance, &[State::Recording, State::Transcribing])?;
        if to < self.consumed {
            return Err(Refusal::Backwards {
                consumed: self.consumed,
                at: to,
            });
        }
        self.consumed = to;
        Ok(())
    }

    /// Notes audio missing from the file while recording.
    pub fn gap(&mut self, gap: Gap) -> Result<(), Refusal> {
        self.only_in(Action::Gap, &[State::Recording])?;
        self.gaps.push(gap);
        Ok(())
    }

    /// Transcribing → Done. A continuation ends here: its words ([`Dictation::added`]) go into its
    /// text ([`insert`]) as an edit at unix ms `at`, the text before kept in `versions` for
    /// [`Dictation::undo`]; without words the text stays as it was.
    pub fn done(&mut self, at: u64) -> Result<(), Refusal> {
        self.only_in(Action::Done, &[State::Transcribing])?;
        let words = self.added();
        self.state = State::Done;
        self.error = None;
        self.failure = None;
        if let Some(c) = self.continued.take() {
            let merged = insert(&c.text, c.at, &words);
            if merged != c.text {
                self.replace(&merged, None, at, true)?;
                self.text_lang = None;
            }
        }
        Ok(())
    }

    /// The most samples its audio can hold, by [`Self::duration_ms`] (whole milliseconds). What a
    /// file holds after them is the part of a cancelled continuation that could not be cut off.
    pub fn audio_end(&self) -> u32 {
        let per_ms = u64::from(SAMPLE_RATE) / 1000;
        let end = self.duration_ms.saturating_add(1).saturating_mul(per_ms) - 1;
        u32::try_from(end).unwrap_or(u32::MAX)
    }

    /// Done → Recording again: more audio goes after the first `samples` samples of its file,
    /// and once decoded its words go into `text` at byte offset `at` (as [`caret`] takes them).
    /// `text` is the text in review, which the caller saved as the edit; `text` itself stays
    /// until then. Refused without audio.
    pub fn resume(&mut self, text: &str, at: usize, samples: u32) -> Result<(), Refusal> {
        self.only_in(Action::Continue, &[State::Done])?;
        if self.audio == Audio::Expired {
            return Err(Refusal::NoAudio);
        }
        let (text, at) = caret(text, at);
        self.state = State::Recording;
        self.consumed = samples;
        self.continued = Some(Continuation {
            from: samples,
            text: text.into(),
            at,
        });
        Ok(())
    }

    /// Recording → Done for a continuation given up: its chunks and gaps go, the rest is as
    /// before it. The caller cuts the audio back to where the continuation began.
    pub fn cancel(&mut self) -> Result<(), Refusal> {
        let wrong = Refusal::Wrong {
            action: Action::Cancel,
            state: self.state,
        };
        if self.state != State::Recording || self.continued.is_none() {
            return Err(wrong);
        }
        let own = self.new_chunks_at();
        let from = self.continued.take().map_or(0, |c| c.from);
        self.chunks.truncate(own);
        self.gaps.retain(|gap| gap.at < from);
        self.consumed = from;
        self.state = State::Done;
        Ok(())
    }

    /// Transcribing → Failed on `failure` with `error`; the chunks so far stay.
    pub fn fail(&mut self, error: String, failure: Failure) -> Result<(), Refusal> {
        self.only_in(Action::Fail, &[State::Transcribing])?;
        self.state = State::Failed;
        self.error = Some(error);
        self.failure = Some(failure);
        Ok(())
    }

    /// Failed → Pending, to decode again from `consumed`; refused without audio.
    pub fn retry(&mut self) -> Result<(), Refusal> {
        self.only_in(Action::Retry, &[State::Failed])?;
        if self.audio == Audio::Expired {
            return Err(Refusal::NoAudio);
        }
        self.state = State::Pending;
        self.waiting = None;
        self.error = None;
        self.failure = None;
        Ok(())
    }

    /// Replaces the text of a Done dictation with `text` trimmed at both ends, at unix ms `at`;
    /// whether it changed (the same text changes nothing). Refused for any other state: a
    /// Failed one is retried, which rebuilds its text from the chunks.
    /// While `versions` is not empty, the text it replaces is kept there for [`Dictation::undo`].
    pub fn edit(&mut self, text: &str, at: u64) -> Result<bool, Refusal> {
        self.only_in(Action::Edit, &[State::Done])?;
        let keep = !self.versions.is_empty();
        self.replace(text, None, at, keep)
    }

    /// Refuses a text action on a dictation that is not Done.
    pub fn can_rewrite(&self) -> Result<(), Refusal> {
        self.only_in(Action::Rewrite, &[State::Done])
    }

    /// Replaces the text with the result `text` (trimmed) of text action `action` at unix ms
    /// `at`, as an edit; the text before goes onto `versions`. Whether it changed: the same
    /// text changes nothing. With `lang` and a changed text, the text is in that language
    /// afterwards (`text_lang`).
    pub fn rewrite(
        &mut self,
        text: &str,
        action: &str,
        lang: Option<&str>,
        at: u64,
    ) -> Result<bool, Refusal> {
        self.can_rewrite()?;
        let changed = self.replace(text, Some(action), at, true)?;
        if let (true, Some(lang)) = (changed, lang) {
            self.text_lang = Some(lang.to_string());
        }
        Ok(changed)
    }

    fn replace(
        &mut self,
        text: &str,
        action: Option<&str>,
        at: u64,
        keep: bool,
    ) -> Result<bool, Refusal> {
        let text = text.trim();
        if text.is_empty() {
            return Err(Refusal::EmptyText);
        }
        if text == self.text {
            return Ok(false);
        }
        if keep {
            if self.versions.len() >= MAX_VERSIONS {
                self.versions.remove(1);
            }
            self.versions.push(Version {
                text: std::mem::take(&mut self.text),
                edited_at: self.edited_at,
                lang: self.text_lang.clone(),
                action: action.map(str::to_string),
                at,
            });
        }
        self.text = text.to_string();
        self.edited_at = Some(at);
        Ok(true)
    }

    /// Gives a Done dictation the text before its last text action, continuation or edit after one
    /// back.
    pub fn undo(&mut self) -> Result<(), Refusal> {
        self.only_in(Action::Undo, &[State::Done])?;
        let last = self.versions.pop().ok_or(Refusal::NothingToUndo)?;
        self.text = last.text;
        self.edited_at = last.edited_at;
        self.text_lang = last.lang;
        Ok(())
    }

    /// At start, or after a delete that failed: an interrupted dictation (Recording or Transcribing) → Pending and
    /// `recovered`, its chunks kept.
    pub fn recover(&mut self) -> Result<(), Refusal> {
        self.only_in(Action::Recover, &[State::Recording, State::Transcribing])?;
        self.state = State::Pending;
        self.waiting = None;
        self.recovered = true;
        Ok(())
    }
}

/// The log line of a decoded dictation, without its words: `dictation <id> decoded: model
/// turbo, language en+uk, 5000 ms audio, 120 ms decoding, 42 characters`. Each language once,
/// in the order heard; `-` for none or no model.
pub fn decoded_line(d: &Dictation) -> String {
    let mut langs: Vec<&str> = Vec::new();
    for chunk in &d.chunks {
        if !langs.contains(&chunk.lang.as_str()) {
            langs.push(&chunk.lang);
        }
    }
    let langs = if langs.is_empty() {
        "-".to_string()
    } else {
        langs.join("+")
    };
    let decode_ms: u64 = d.chunks.iter().map(|c| u64::from(c.decode_ms)).sum();
    format!(
        "dictation {} decoded: model {}, language {langs}, {} ms audio, {decode_ms} ms decoding, \
         {} characters",
        d.id,
        d.model.as_deref().unwrap_or("-"),
        d.duration_ms,
        d.text.chars().count(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{chunk, in_state, recording};
    use toolcrab_speech::{LangCode, Span};

    #[test]
    fn the_decoded_line_counts_characters_and_names_each_language_once() {
        let mut d = in_state(State::Done);
        assert_eq!(
            decoded_line(&d),
            "dictation 20261125T142233-7f3a decoded: model turbo-q5_0, language -, 5000 ms audio, \
             0 ms decoding, 0 characters"
        );
        let mut uk = chunk(10, 20, "б");
        uk.lang = "uk".into();
        d.chunks = vec![chunk(0, 10, "a"), uk, chunk(20, 30, "c")];
        d.text = "secret пароль".into();
        d.model = None;
        let line = decoded_line(&d);
        assert!(
            line.ends_with("model -, language en+uk, 5000 ms audio, 30 ms decoding, 13 characters"),
            "{line}"
        );
        assert!(!line.contains("secret") && !line.contains("пароль"));
    }

    const ALL: [State; 5] = [
        State::Recording,
        State::Pending,
        State::Transcribing,
        State::Done,
        State::Failed,
    ];

    /// Each action applies in exactly `allowed`; elsewhere it is refused and changes nothing.
    fn only_in(
        action: Action,
        allowed: &[State],
        run: impl Fn(&mut Dictation) -> Result<(), Refusal>,
    ) {
        for state in ALL {
            let mut d = in_state(state);
            let before = d.clone();
            let result = run(&mut d);
            if allowed.contains(&state) {
                assert_eq!(result, Ok(()), "{action:?} in {state:?}");
            } else {
                assert_eq!(result, Err(Refusal::Wrong { action, state }), "{action:?}");
                assert_eq!(d, before, "{action:?} refused in {state:?} changed it");
            }
        }
    }

    #[test]
    fn each_change_applies_only_in_its_states() {
        use State::*;
        only_in(Action::Stop, &[Recording], |d| d.stop(1, None));
        only_in(Action::Wait, &[Pending, Transcribing], |d| {
            d.wait(Some(Waiting::NoModel))
        });
        only_in(Action::Take, &[Pending], |d| d.take("turbo"));
        only_in(Action::Append, &[Recording, Transcribing], |d| {
            d.append(chunk(0, 10, "Hi."))
        });
        only_in(Action::Advance, &[Recording, Transcribing], |d| {
            d.advance(5)
        });
        only_in(Action::Gap, &[Recording], |d| d.gap(Gap { at: 1, ms: 2 }));
        only_in(Action::Done, &[Transcribing], |d| d.done(0));
        only_in(Action::Fail, &[Transcribing], |d| {
            d.fail("x".into(), Failure::Decoder)
        });
        only_in(Action::Retry, &[Failed], |d| d.retry());
        only_in(Action::Recover, &[Recording, Transcribing], |d| d.recover());
        only_in(Action::Edit, &[Done], |d| d.edit("New.", 5).map(drop));
        only_in(Action::Rewrite, &[Done], |d| {
            d.rewrite("New.", "clean_up", None, 5).map(drop)
        });
        only_in(Action::Continue, &[Done], |d| d.resume("Kept.", 0, 80));
    }

    #[test]
    fn an_edit_keeps_the_chunks_trims_only_the_ends_and_refuses_empty_text() {
        let mut d = in_state(State::Transcribing);
        d.append(chunk(0, 10, "Recognized.")).unwrap();
        d.done(0).unwrap();
        assert_eq!(d.edited_at, None);
        assert_eq!(d.edit("  Fixed  text,\nline two. \t", 7), Ok(true));
        assert_eq!(d.text, "Fixed  text,\nline two.", "inside stays as typed");
        assert_eq!(d.edited_at, Some(7));
        assert_eq!(texts_of(&d), ["Recognized."], "the recognition stays");
        assert_eq!(d.edit("Fixed  text,\nline two.", 9), Ok(false));
        assert_eq!(d.edited_at, Some(7), "the same text is no edit");
        let before = d.clone();
        for empty in ["", "   ", "\n\t "] {
            assert_eq!(d.edit(empty, 11), Err(Refusal::EmptyText));
        }
        assert_eq!(d, before);
        assert_eq!(d.edit("Привіт", 12), Ok(true));
        assert_eq!((d.text.as_str(), d.edited_at), ("Привіт", Some(12)));
        let mut empty = in_state(State::Done);
        assert_eq!(
            empty.edit("Typed in.", 3),
            Ok(true),
            "a Done one without words"
        );
        assert_eq!(
            d.retry(),
            Err(Refusal::Wrong {
                action: Action::Retry,
                state: State::Done
            }),
            "an edited one is never decoded again"
        );
    }

    fn texts_of(d: &Dictation) -> Vec<&str> {
        d.chunks.iter().map(|c| c.text.as_str()).collect()
    }

    #[test]
    fn a_dictation_walks_from_recording_to_done() {
        let mut d = recording("a");
        assert_eq!(
            (d.state, d.audio, d.recovered),
            (State::Recording, Audio::Kept, false)
        );
        assert!(d.labels.is_empty() && d.chunks.is_empty() && d.text.is_empty());
        d.append(chunk(0, 16_000, " One.")).unwrap();
        d.gap(Gap {
            at: 16_000,
            ms: 300,
        })
        .unwrap();
        d.stop(4_000, Some(Waiting::Downloading)).unwrap();
        assert_eq!(
            (d.state, d.duration_ms, d.waiting),
            (State::Pending, 4_000, Some(Waiting::Downloading))
        );
        d.wait(Some(Waiting::NoModel)).unwrap();
        assert_eq!(d.waiting, Some(Waiting::NoModel));
        d.take("turbo-q5_0").unwrap();
        assert_eq!((d.state, d.waiting), (State::Transcribing, None));
        assert_eq!(d.model.as_deref(), Some("turbo-q5_0"));
        d.append(chunk(16_000, 48_000, "Two.")).unwrap();
        d.advance(64_000).unwrap();
        d.done(0).unwrap();
        assert_eq!(d.state, State::Done);
        assert_eq!(d.text, "One. Two.");
        assert_eq!(d.consumed, 64_000);
        assert_eq!(
            d.gaps,
            [Gap {
                at: 16_000,
                ms: 300
            }]
        );
    }

    #[test]
    fn start_is_refused_while_another_records_or_the_id_is_taken() {
        let a = recording("a");
        assert_eq!(
            start(std::slice::from_ref(&a), "b".into(), 2, None),
            Err(Refusal::AlreadyRecording)
        );
        let mut stopped = a.clone();
        stopped.stop(1, None).unwrap();
        assert_eq!(
            start(&[stopped.clone()], "a".into(), 2, None),
            Err(Refusal::IdTaken)
        );
        let b = start(&[stopped], "b".into(), 2, None).unwrap();
        assert_eq!((b.id.as_str(), b.started_at, b.app), ("b", 2, None));
        assert!(
            start(&[], "c".into(), 0, None).is_ok(),
            "nothing else exists"
        );
    }

    #[test]
    fn chunks_go_forward_only_and_need_text_and_length() {
        let mut d = recording("a");
        d.append(chunk(100, 200, "One.")).unwrap();
        assert_eq!(d.consumed, 200);
        assert_eq!(
            d.append(chunk(199, 300, "Back.")),
            Err(Refusal::Backwards {
                consumed: 200,
                at: 199
            })
        );
        assert_eq!(
            d.append(chunk(300, 300, "Empty span.")),
            Err(Refusal::BadChunk)
        );
        assert_eq!(
            d.append(chunk(300, 299, "Reversed.")),
            Err(Refusal::BadChunk)
        );
        assert_eq!(d.append(chunk(300, 400, "  ")), Err(Refusal::BadChunk));
        assert_eq!(d.chunks.len(), 1, "refused chunks are not kept");
        d.append(chunk(200, 300, "Right after.")).unwrap();
        assert_eq!(d.text, "One. Right after.");
        assert_eq!(
            d.advance(299),
            Err(Refusal::Backwards {
                consumed: 300,
                at: 299
            })
        );
        d.advance(300).unwrap();
        d.advance(u32::MAX).unwrap();
        assert_eq!(d.consumed, u32::MAX);
    }

    #[test]
    fn the_text_is_joined_like_the_engine_joins_segments() {
        let mut d = recording("a");
        for (i, text) in ["Привіт.", " Hello. ", "Thanks for watching", "Ещё."]
            .iter()
            .enumerate()
        {
            let i = i as u32;
            d.append(chunk(i * 10, i * 10 + 10, text)).unwrap();
        }
        assert_eq!(
            d.text, "Привіт. Hello. Thanks for watching Ещё.",
            "nothing is dropped here"
        );
    }

    /// A recording with `steps` appended in order, 10 samples each: `Ok(text)` a chunk of words,
    /// `Err(command)` a chunk said as `command`.
    fn said(steps: &[Result<&str, Command>]) -> Dictation {
        let mut d = recording("20261125T142233-7f3a");
        for (i, step) in (0u32..).zip(steps) {
            let c = chunk(i * 10, i * 10 + 10, step.unwrap_or("Phrase."));
            match *step {
                Ok(_) => d.append(c).unwrap(),
                Err(command) => d.command(c, command).unwrap(),
            }
        }
        assert_eq!(d.text, d.joined());
        d
    }

    fn marks(d: &Dictation) -> Vec<Option<Mark>> {
        d.chunks.iter().map(|c| c.mark).collect()
    }

    const LINE: Result<&str, Command> = Err(Command::NewLine);
    const PARA: Result<&str, Command> = Err(Command::NewParagraph);
    const DEL: Result<&str, Command> = Err(Command::DeleteLast);
    const STOP: Result<&str, Command> = Err(Command::Stop);

    #[test]
    fn a_break_joins_with_no_space_on_either_side_and_breaks_stack() {
        assert_eq!(said(&[Ok(" One. "), LINE, Ok(" Two. ")]).text, "One.\nTwo.");
        assert_eq!(said(&[Ok("One."), PARA, Ok("Two.")]).text, "One.\n\nTwo.");
        assert_eq!(
            said(&[Ok("One."), LINE, LINE, PARA, Ok("Two.")]).text,
            "One.\n\n\n\nTwo."
        );
        assert_eq!(
            said(&[Ok("A."), Ok(" b."), LINE, Ok("C."), Ok("d.")]).text,
            "A. b.\nC. d.",
            "words around a break join as before"
        );
    }

    #[test]
    fn breaks_at_either_end_are_left_out_until_words_follow() {
        assert_eq!(said(&[LINE, PARA, Ok("One.")]).text, "One.");
        assert_eq!(said(&[LINE]).text, "");
        let mut d = said(&[Ok("One."), LINE]);
        assert_eq!(d.text, "One.", "a break at the end waits for words");
        d.append(chunk(20, 30, "Two.")).unwrap();
        assert_eq!(d.text, "One.\nTwo.");
    }

    #[test]
    fn stop_and_delete_chunks_give_no_text_and_keep_their_place() {
        let d = said(&[Ok("One."), STOP, Ok("Two.")]);
        assert_eq!(d.text, "One. Two.");
        assert_eq!(
            texts_of(&d),
            ["One.", "Phrase.", "Two."],
            "the recognition stays"
        );
        assert_eq!(d.consumed, 30);
        assert_eq!(said(&[STOP]).text, "");
    }

    #[test]
    fn delete_last_takes_out_the_nearest_chunk_that_gives_anything() {
        let d = said(&[Ok("One."), Ok("Two."), DEL]);
        assert_eq!(d.text, "One.");
        assert_eq!(
            marks(&d),
            [
                None,
                Some(Mark::Deleted),
                Some(Mark::Command(Command::DeleteLast))
            ]
        );
        assert_eq!(
            texts_of(&d),
            ["One.", "Two.", "Phrase."],
            "marked, not erased"
        );
        let d = said(&[Ok("One."), PARA, DEL, Ok("Two.")]);
        assert_eq!(d.text, "One. Two.", "a break goes like words");
        let d = said(&[Ok("One."), Ok("Two."), Ok("Three."), DEL, DEL]);
        assert_eq!(d.text, "One.", "each one takes one more");
        let d = said(&[Ok("One."), STOP, DEL]);
        assert_eq!(d.text, "", "a chunk that gives nothing is passed over");
        assert_eq!(marks(&d)[0], Some(Mark::Deleted));
        let d = said(&[Ok("One."), DEL, Ok("Two."), DEL, DEL]);
        assert_eq!(d.text, "", "a deleted chunk is passed over");
        let d = said(&[DEL, Ok("One.")]);
        assert_eq!(d.text, "One.", "nothing to delete does nothing");
        let d = said(&[Ok("One."), DEL, DEL, DEL]);
        assert_eq!(d.text, "");
        assert_eq!(
            marks(&d)[1..],
            [Some(Mark::Command(Command::DeleteLast)); 3],
            "commands are never deleted"
        );
    }

    #[test]
    fn a_refused_command_chunk_changes_nothing() {
        let mut d = said(&[Ok("One."), Ok("Two.")]);
        let before = d.clone();
        assert!(
            d.command(chunk(5, 25, "Delete."), Command::DeleteLast)
                .is_err()
        );
        assert!(d.command(chunk(20, 30, " "), Command::DeleteLast).is_err());
        assert_eq!(d, before);
        let mut done = in_state(State::Done);
        assert!(
            done.command(chunk(0, 10, "New line."), Command::NewLine)
                .is_err()
        );
        assert!(done.chunks.is_empty());
    }

    #[test]
    fn a_failed_dictation_keeps_its_chunks_and_retries_from_where_it_stopped() {
        let mut d = in_state(State::Transcribing);
        d.append(chunk(0, 10, "Kept.")).unwrap();
        d.fail("whisper: out of memory".into(), Failure::Decoder)
            .unwrap();
        assert_eq!(
            (d.state, d.error.as_deref(), d.failure),
            (
                State::Failed,
                Some("whisper: out of memory"),
                Some(Failure::Decoder)
            )
        );
        assert_eq!((d.text.as_str(), d.consumed), ("Kept.", 10));
        d.retry().unwrap();
        assert_eq!(
            (d.state, d.error.clone(), d.failure, d.waiting),
            (State::Pending, None, None, None)
        );
        d.take("turbo").unwrap();
        assert_eq!(
            d.model.as_deref(),
            Some("turbo-q5_0"),
            "the first model is kept"
        );
        d.done(0).unwrap();
        assert_eq!(d.error, None);
    }

    #[test]
    fn a_retry_without_audio_is_refused() {
        let mut d = in_state(State::Failed);
        d.audio = Audio::Expired;
        let before = d.clone();
        assert_eq!(d.retry(), Err(Refusal::NoAudio));
        assert_eq!(d, before);
    }

    #[test]
    fn recover_turns_an_interrupted_dictation_pending_and_keeps_its_chunks() {
        for state in [State::Recording, State::Transcribing] {
            let mut d = in_state(state);
            d.append(chunk(0, 10, "Kept.")).unwrap();
            d.recover().unwrap();
            assert_eq!(
                (d.state, d.recovered, d.waiting),
                (State::Pending, true, None)
            );
            assert_eq!((d.text.as_str(), d.consumed), ("Kept.", 10));
            d.take("turbo").unwrap();
            d.done(0).unwrap();
            assert!(d.recovered, "the flag stays after Done");
        }
    }

    #[test]
    fn a_chunk_maps_one_to_one_from_the_engine() {
        let text = ChunkText {
            span: Span { start: 3, end: 9 },
            lang: LangCode("uk".into()),
            p: None,
            source: Source::Remembered,
            text: "Так.".into(),
            dropped_stock: true,
            decode_ms: 42,
        };
        assert_eq!(
            Chunk::from(text),
            Chunk {
                start: 3,
                end: 9,
                lang: "uk".into(),
                p: None,
                source: ChunkSource::Remembered,
                text: "Так.".into(),
                dropped_stock: true,
                decode_ms: 42,
                mark: None,
            }
        );
        for (source, mapped) in [
            (Source::Detected, ChunkSource::Detected),
            (Source::Previous, ChunkSource::Previous),
            (Source::Next, ChunkSource::Next),
            (Source::Remembered, ChunkSource::Remembered),
            (Source::Fallback, ChunkSource::Fallback),
            (Source::Only, ChunkSource::Only),
            (Source::Weak, ChunkSource::Weak),
        ] {
            assert_eq!(ChunkSource::from(source), mapped);
        }
    }

    #[test]
    fn refusals_read_as_one_line() {
        assert_eq!(
            Refusal::Wrong {
                action: Action::Stop,
                state: State::Done
            }
            .to_string(),
            "cannot stop a dictation that is done"
        );
        assert_eq!(
            Refusal::Backwards { consumed: 5, at: 3 }.to_string(),
            "sample 3 is before the 5 already decoded"
        );
    }

    fn recognized() -> Dictation {
        let mut d = in_state(State::Transcribing);
        d.append(chunk(0, 10, "Recognized.")).unwrap();
        d.done(0).unwrap();
        d
    }

    #[test]
    fn an_action_result_keeps_the_text_before_and_undo_steps_back_to_the_recognition() {
        let mut d = recognized();
        assert_eq!(d.undo(), Err(Refusal::NothingToUndo));
        assert_eq!(d.rewrite("  Clean. ", "clean_up", None, 5), Ok(true));
        assert_eq!((d.text.as_str(), d.edited_at), ("Clean.", Some(5)));
        assert_eq!(texts_of(&d), ["Recognized."], "the recognition stays");
        assert_eq!(
            d.rewrite("Clean.", "summarize", None, 6),
            Ok(false),
            "the same text"
        );
        assert_eq!(
            d.rewrite(" ", "summarize", None, 6),
            Err(Refusal::EmptyText)
        );
        assert_eq!(d.rewrite("Short.", "summarize", None, 7), Ok(true));
        let actions: Vec<_> = d.versions.iter().map(|v| v.action.as_deref()).collect();
        assert_eq!(actions, [Some("clean_up"), Some("summarize")]);
        assert_eq!(d.undo(), Ok(()));
        assert_eq!((d.text.as_str(), d.edited_at), ("Clean.", Some(5)));
        assert_eq!(d.undo(), Ok(()));
        assert_eq!((d.text.as_str(), d.edited_at), ("Recognized.", None));
        assert_eq!(d.text, d.joined(), "the recognized text again");
        assert_eq!(d.undo(), Err(Refusal::NothingToUndo));
        for state in [
            State::Recording,
            State::Pending,
            State::Transcribing,
            State::Failed,
        ] {
            let mut other = in_state(state);
            other.versions = recognized_versions();
            let before = other.clone();
            assert!(other.undo().is_err(), "{state:?}");
            assert_eq!(other, before);
        }
    }

    #[test]
    fn a_translation_sets_the_language_of_the_text_only_when_the_text_changed() {
        let mut d = recognized();
        assert_eq!(d.rewrite("Hallo.", "translate", Some("de"), 5), Ok(true));
        assert_eq!(d.text_lang.as_deref(), Some("de"));
        assert_eq!(d.rewrite("Hallo.", "translate", Some("fr"), 6), Ok(false));
        assert_eq!(d.text_lang.as_deref(), Some("de"), "an identical answer");
        let mut same = recognized();
        assert_eq!(
            same.rewrite("Recognized.", "translate", Some("de"), 5),
            Ok(false)
        );
        assert_eq!(same.text_lang, None);
    }

    fn recognized_versions() -> Vec<Version> {
        vec![Version {
            text: "Old.".into(),
            edited_at: None,
            lang: None,
            action: None,
            at: 1,
        }]
    }

    #[test]
    fn an_edit_after_an_action_is_a_step_of_its_own_and_before_any_none() {
        let mut d = recognized();
        assert_eq!(d.edit("Typed.", 3), Ok(true));
        assert!(d.versions.is_empty(), "an edit alone keeps no versions");
        d.rewrite("Cleaned.", "clean_up", None, 4).unwrap();
        d.edit("Cleaned, then typed.", 5).unwrap();
        assert_eq!(d.versions.last().unwrap().action, None);
        d.undo().unwrap();
        assert_eq!(d.text, "Cleaned.");
        d.undo().unwrap();
        assert_eq!((d.text.as_str(), d.edited_at), ("Typed.", Some(3)));
    }

    #[test]
    fn the_stack_holds_twenty_and_drops_the_oldest_but_never_the_first() {
        let mut d = recognized();
        for i in 0..MAX_VERSIONS {
            d.rewrite(&format!("Step {i}."), "clean_up", None, i as u64)
                .unwrap();
        }
        assert_eq!(d.versions.len(), MAX_VERSIONS);
        assert_eq!(d.versions[1].text, "Step 0.", "nothing dropped at 20");
        d.rewrite("One more.", "clean_up", None, 99).unwrap();
        assert_eq!(d.versions.len(), MAX_VERSIONS);
        assert_eq!(d.versions[0].text, "Recognized.", "the first stays");
        assert_eq!(d.versions[1].text, "Step 1.", "the oldest after it went");
        assert_eq!(d.versions.last().unwrap().text, "Step 19.");
        while d.undo().is_ok() {}
        assert_eq!((d.text.as_str(), d.edited_at), ("Recognized.", None));
    }

    #[test]
    fn the_caret_is_a_byte_offset_moved_into_the_trimmed_text_and_clamped() {
        assert_eq!(caret("Hello world.", 5), ("Hello world.", 5));
        assert_eq!(caret("Hello world.", 0), ("Hello world.", 0));
        assert_eq!(caret("Hello world.", 12), ("Hello world.", 12), "the end");
        assert_eq!(caret("Hello world.", 13), ("Hello world.", 12), "past it");
        assert_eq!(caret("Hello", usize::MAX), ("Hello", 5));
        assert_eq!(
            caret("  Hi there \n", 4),
            ("Hi there", 2),
            "shifted by the lead"
        );
        assert_eq!(caret("  Hi there \n", 1), ("Hi there", 0), "in the lead");
        assert_eq!(caret("  Hi there \n", 11), ("Hi there", 8), "in the tail");
        assert_eq!(caret("Привіт", 4), ("Привіт", 12), "between letters");
        assert_eq!(
            caret("Привіт", 3),
            ("Привіт", 12),
            "inside a letter: the end"
        );
        assert_eq!(caret("a😀b", 2), ("a😀b", 6), "inside an emoji");
        assert_eq!(caret("", 0), ("", 0));
        assert_eq!(caret("", 7), ("", 0));
        assert_eq!(caret("   ", 2), ("", 0));
    }

    #[test]
    fn a_caret_strictly_inside_a_word_moves_to_its_end() {
        let at = |text: &str, at: usize| caret(text, at).1;
        let text = "Please order four chairs";
        assert_eq!(at(text, 16), 17, "fou|r: the end of four");
        assert_eq!(at(text, 13), 13, "the start of a word stays");
        assert_eq!(at(text, 17), 17, "its end stays");
        assert_eq!(at(text, 1), 6, "inside the first word");
        assert_eq!(at(text, 23), 24, "inside the last word: the text end");
        assert_eq!(at("Order 42 now", 7), 8, "digits are a word");
        assert_eq!(at("a1b c", 1), 3, "letters and digits mixed");
        assert_eq!(at("Купи чотири стільці", 15), 21, "Cyrillic: чот|ири");
        assert_eq!(at("Купи чотири стільці", 9), 9, "Cyrillic word start");
        assert_eq!(at("I don't know", 4), 7, "do|n't: past the apostrophe");
        assert_eq!(at("I don't know", 5), 7, "don|'t");
        assert_eq!(at("I don't know", 6), 7, "don'|t");
        assert_eq!(at("I don’t know", 5), 9, "a typographic apostrophe");
        assert_eq!(at("a well-known fact", 6), 12, "well|-known");
        assert_eq!(at("п'ять", 2), 9, "п|'ять");
        assert_eq!(at("Wait - now", 5), 5, "a spaced dash joins nothing");
        assert_eq!(at("Yes, no.", 3), 3, "before a comma");
        assert_eq!(at("end-", 3), 3, "a trailing hyphen is no word");
        assert_eq!(at("x--y", 1), 1, "two hyphens join nothing");
        assert_eq!(at("a😀b", 1), 1, "an emoji is no letter");
    }

    #[test]
    fn insert_spaces_the_words_once_on_each_side_that_needs_it() {
        let cases = [
            (
                "Hello world.",
                0,
                "Well,",
                "Well, Hello world.",
                "the start",
            ),
            ("Hello world.", 5, "big", "Hello big world.", "mid sentence"),
            (
                "Hello world.",
                6,
                "big",
                "Hello big world.",
                "after the space",
            ),
            ("Hello world.", 12, "Bye.", "Hello world. Bye.", "the end"),
            (
                "Hello world.",
                99,
                "Bye.",
                "Hello world. Bye.",
                "past the end",
            ),
            (
                "Hello   world.",
                7,
                "big",
                "Hello big world.",
                "inside spaces",
            ),
            (
                "Hello \t world.",
                6,
                "big",
                "Hello big world.",
                "inside a tab",
            ),
            ("", 0, "  First words. ", "First words.", "empty text"),
            (
                "Hello world.",
                11,
                "again.",
                "Hello world again.",
                "before a period",
            ),
            ("Yes, no.", 3, "maybe", "Yes maybe, no.", "before a comma"),
            (
                "One.\nTwo.",
                5,
                "Half.",
                "One.\nHalf. Two.",
                "after a line break",
            ),
            (
                "One.\nTwo.",
                4,
                "More.",
                "One. More.\nTwo.",
                "before a line break",
            ),
            (
                "Say (it) now.",
                5,
                "all of",
                "Say (all of it) now.",
                "after a bracket",
            ),
            (
                "Привіт світ.",
                12,
                "великий",
                "Привіт великий світ.",
                "Cyrillic mid",
            ),
            ("Hello world.", 5, "  ", "Hello world.", "no words"),
            (
                "Hello, world.",
                5,
                "...",
                "Hello, world.",
                "only a sentence end",
            ),
            (
                "Привіт.",
                3,
                "Так.",
                "Привіт. Так.",
                "inside a letter: the end",
            ),
        ];
        for (text, at, words, want, case) in cases {
            assert_eq!(insert(text, at, words), want, "{case}");
        }
        let mut twice = insert("Hello world.", 5, "big");
        twice = insert(&twice, 9, "and round");
        assert_eq!(twice, "Hello big and round world.", "no double spaces");
        assert!(!twice.contains("  "));
    }

    #[test]
    fn inserted_words_take_the_case_and_the_end_of_the_sentence_they_go_into() {
        let cases = [
            (
                "Please order four chairs",
                17,
                "Comfortable wooden.",
                "Please order four comfortable wooden chairs",
                "mid sentence, it goes on",
            ),
            (
                "Купи чотири стільці",
                21,
                "Зручні дерев'яні.",
                "Купи чотири зручні дерев'яні стільці",
                "Cyrillic mid",
            ),
            (
                "Order chairs. Then tables.",
                0,
                "First.",
                "First. Order chairs. Then tables.",
                "the text start before a capital: as said",
            ),
            (
                "order chairs",
                0,
                "Please.",
                "Please order chairs",
                "the text start before a lower case word",
            ),
            (
                "Order chairs.",
                13,
                "Then tables.",
                "Order chairs. Then tables.",
                "the end, after a sentence end",
            ),
            (
                "Order chairs",
                12,
                "Wooden ones.",
                "Order chairs wooden ones.",
                "the end, mid sentence: the end mark stays",
            ),
            (
                "Order chairs. Then tables.",
                13,
                "Quickly.",
                "Order chairs. Quickly. Then tables.",
                "between sentences",
            ),
            (
                "One\nTwo",
                4,
                "Start.",
                "One\nStart. Two",
                "after a line break: a sentence start",
            ),
            (
                "Він сказав «Так.» потім",
                31,
                "Добре.",
                "Він сказав «Так.» Добре потім",
                "after a closed quote with a sentence end",
            ),
            (
                "Order chairs Then",
                12,
                "Wooden ones.",
                "Order chairs wooden ones. Then",
                "before a capital: the end mark stays",
            ),
            (
                "Order chairs 4 of them",
                12,
                "Wooden.",
                "Order chairs wooden 4 of them",
                "before a digit",
            ),
            (
                "Plug it into port",
                12,
                "USB first.",
                "Plug it into USB first port",
                "an acronym keeps its capitals",
            ),
            (
                "Plug it into port",
                12,
                "A port.",
                "Plug it into a port port",
                "one capital is no acronym",
            ),
            (
                "So this is what",
                10,
                "I think.",
                "So this is I think what",
                "the English I",
            ),
            (
                "So this is what",
                10,
                "I'm sure.",
                "So this is I'm sure what",
                "I with an apostrophe",
            ),
            (
                "So this is what",
                10,
                "It is.",
                "So this is it is what",
                "a word starting with I",
            ),
            (
                "Ось що",
                7,
                "Із радістю.",
                "Ось із радістю що",
                "the Cyrillic І is no English I",
            ),
            (
                "Order chairs and tables",
                12,
                "Big ones. Small ones!",
                "Order chairs big ones. Small ones and tables",
                "only the last sentence end goes",
            ),
            ("", 0, "First words.", "First words.", "empty text: as said"),
            (
                "Call today",
                4,
                "Maria.",
                "Call maria today",
                "a proper name first goes lower case too",
            ),
        ];
        for (text, at, words, want, case) in cases {
            assert_eq!(insert(text, at, words), want, "{case}");
        }
    }

    /// A Done dictation of "One. Two." over samples 0..20, continued at `at` of `kept`.
    fn continued(kept: &str, at: usize) -> Dictation {
        let mut d = in_state(State::Transcribing);
        d.append(chunk(0, 10, "One.")).unwrap();
        d.append(chunk(10, 20, "Two.")).unwrap();
        d.done(5).unwrap();
        d.resume(kept, at, 20).unwrap();
        d
    }

    #[test]
    fn a_continuation_keeps_the_text_while_it_records_and_merges_at_its_done() {
        let mut d = continued("One. Two.", 4);
        assert_eq!((d.state, d.consumed), (State::Recording, 20));
        assert_eq!(
            d.continued,
            Some(Continuation {
                from: 20,
                text: "One. Two.".into(),
                at: 4,
            })
        );
        d.append(chunk(20, 30, " And a half.")).unwrap();
        assert_eq!(d.text, "One. Two.", "kept while it records");
        assert_eq!(d.added(), "And a half.");
        d.gap(Gap { at: 25, ms: 40 }).unwrap();
        d.stop(3_000, None).unwrap();
        d.take("turbo").unwrap();
        d.append(chunk(30, 40, "Really.")).unwrap();
        d.done(77).unwrap();
        assert_eq!(d.text, "One. And a half. Really. Two.");
        assert_eq!((d.edited_at, d.continued.clone()), (Some(77), None));
        assert_eq!(d.duration_ms, 3_000);
        assert_eq!(texts_of(&d), ["One.", "Two.", " And a half.", "Really."]);
        assert_eq!(d.versions.len(), 1);
        d.undo().unwrap();
        assert_eq!((d.text.as_str(), d.edited_at), ("One. Two.", None));
    }

    #[test]
    fn a_continuation_with_words_forgets_the_language_of_the_text_and_an_edit_keeps_it() {
        let mut d = continued("Eins. Zwei.", 11);
        d.text_lang = Some("de".into());
        d.append(chunk(20, 30, " Drei.")).unwrap();
        d.stop(3_000, None).unwrap();
        d.take("turbo").unwrap();
        d.done(8).unwrap();
        assert_eq!(d.text_lang, None);
        d.undo().unwrap();
        assert_eq!(d.text_lang.as_deref(), Some("de"), "undo gives it back");
        d.edit("Eins. Zwei!", 9).unwrap();
        assert_eq!(d.text_lang.as_deref(), Some("de"), "an edit keeps it");
        let mut quiet = continued("Eins.", 5);
        quiet.text_lang = Some("de".into());
        quiet.stop(3_000, None).unwrap();
        quiet.take("turbo").unwrap();
        quiet.done(8).unwrap();
        assert_eq!(
            quiet.text_lang.as_deref(),
            Some("de"),
            "no words, no change"
        );
    }

    #[test]
    fn a_recovered_dictation_counts_as_one_until_a_continuation_of_it_is_stopped() {
        let mut d = continued("One.", 4);
        d.recovered = true;
        let mut cancelled = d.clone();
        cancelled.cancel().unwrap();
        assert!(cancelled.recovered, "given up: as before it");
        let mut interrupted = d.clone();
        interrupted.recover().unwrap();
        assert!(interrupted.recovered);
        d.stop(9_000, None).unwrap();
        assert!(!d.recovered);
        d.take("turbo").unwrap();
        d.recover().unwrap();
        assert!(d.recovered, "interrupted again, while it was decoded");
    }

    #[test]
    fn a_continuation_without_words_leaves_the_text_and_no_version() {
        let mut d = continued("One. Two.", 0);
        d.stop(2_000, None).unwrap();
        d.take("turbo").unwrap();
        d.advance(40).unwrap();
        d.done(9).unwrap();
        assert_eq!((d.text.as_str(), d.edited_at), ("One. Two.", None));
        assert!(d.versions.is_empty() && d.continued.is_none());

        let mut emptied = continued("", 0);
        emptied.stop(2_000, None).unwrap();
        emptied.take("turbo").unwrap();
        emptied.done(9).unwrap();
        assert_eq!(emptied.text, "One. Two.", "an emptied field and no words");

        let mut replaced = continued("  ", 1);
        replaced.append(chunk(20, 30, "New.")).unwrap();
        assert_eq!(replaced.text, "One. Two.", "the one before stays meanwhile");
        replaced.stop(2_000, None).unwrap();
        replaced.take("turbo").unwrap();
        replaced.done(9).unwrap();
        assert_eq!(replaced.text, "New.", "the words alone");
        replaced.undo().unwrap();
        assert_eq!(replaced.text, "One. Two.");
    }

    #[test]
    fn a_cancel_drops_only_the_new_part() {
        let mut d = continued("One. Two.", 4);
        d.gaps.push(Gap { at: 5, ms: 1 });
        let before = {
            let mut b = d.clone();
            b.state = State::Done;
            b.continued = None;
            b
        };
        d.append(chunk(20, 30, "Gone.")).unwrap();
        d.command(chunk(30, 40, "New line."), Command::NewLine)
            .unwrap();
        d.gap(Gap { at: 20, ms: 30 }).unwrap();
        d.cancel().unwrap();
        assert_eq!(d, before, "as before the continuation");
        assert_eq!(
            d.cancel(),
            Err(Refusal::Wrong {
                action: Action::Cancel,
                state: State::Done
            })
        );
        let mut plain = recording("a");
        assert!(
            plain.cancel().is_err(),
            "a new recording is discarded, not cancelled"
        );
        assert_eq!(plain.state, State::Recording);
    }

    #[test]
    fn delete_last_in_a_continuation_reaches_only_its_own_words() {
        let mut d = continued("One. Two.", 9);
        d.command(chunk(20, 30, "Delete that."), Command::DeleteLast)
            .unwrap();
        assert!(
            d.chunks[..2].iter().all(|c| c.mark.is_none()),
            "the kept part"
        );
        d.append(chunk(30, 40, "Three.")).unwrap();
        d.append(chunk(40, 50, "Four.")).unwrap();
        d.command(chunk(50, 60, "Delete that."), Command::DeleteLast)
            .unwrap();
        assert_eq!(d.added(), "Three.");
        assert_eq!(d.text, "One. Two.");
    }

    #[test]
    fn a_continuation_needs_its_audio_and_survives_a_crash() {
        let mut gone = in_state(State::Done);
        gone.audio = Audio::Expired;
        let before = gone.clone();
        assert_eq!(gone.resume("x", 0, 10), Err(Refusal::NoAudio));
        assert_eq!(gone, before);

        let mut d = continued("One. Two.", 0);
        d.append(chunk(20, 30, "Zero.")).unwrap();
        d.recover().unwrap();
        assert!(d.continued.is_some(), "kept across the restart");
        d.take("turbo").unwrap();
        d.done(3).unwrap();
        assert_eq!(d.text, "Zero. One. Two.");
        let json = serde_json::to_string(&continued("Kept.", 5)).unwrap();
        let back: Dictation = serde_json::from_str(&json).unwrap();
        assert_eq!(back.continued.map(|c| (c.from, c.at)), Some((20, 5)));
        let plain = serde_json::to_string(&in_state(State::Done)).unwrap();
        assert!(!plain.contains("continued"), "absent from a plain one");
    }
}
