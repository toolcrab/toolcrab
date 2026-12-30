//! A reading: text from the clipboard, the selection or handed over in the app
//! ([`Source::Given`], with its blocks), cut to [`MAX_READ_CHARS`], prepared into pieces
//! ([`toolcrab_tts::prepare()`]), each spoken on the voice model's holder and played by
//! [`read_aloud`] on the app's arbiter. One reading at a time: a new one stops the one before. Cues
//! tell each end the user would otherwise have to see. No text leaves the reading.
//! The model stays in memory until the last piece is spoken (a [`toolcrab_engine_kit::Hold`]),
//! unloaded then by [`toolcrab_engine_kit::Keep::AtOnce`] while the player plays the rest. A
//! reading that a recording, the other voice or a newer reading overtakes before it sounds is
//! dropped: it would sound after them or silence a newer one. The user may pause, go back, repeat
//! and change the speed of the reading that runs ([`Control`]), a speed change on a sample doing
//! nothing; a pause longer than the limit ends it as a stop. Each unit's text is kept for the
//! user's player ([`ReadPlace`]) until the reading ends; it reaches no answer, log or notice.
//! A sample plays its voice's recording shipped in the app ([`samples`]), never the model, always
//! at 1.0 and with no player.

use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::Duration;

use toolcrab_core::duck::DuckHold;
use toolcrab_core::fault::{Cause, Fault};
use toolcrab_engine_kit::{Clock, NoRoom};
use toolcrab_platform::{BlockKind, TextBlock};
use toolcrab_speech::arbiter::{Arbiter, Era, Floor, Refused, Voice};
use toolcrab_speech::cue::Cue;
use toolcrab_speech::playback::{Output, PlayEnd};
use toolcrab_speech::speech_player::{
    Clip, MAX_SPEED, MIN_SPEED, Pauses, SpeechEvent, SpeechPlayer, played_len, read_aloud,
};
use toolcrab_tts::engine::DEFAULT_SEED;
use toolcrab_tts::voices::{self, recommended_voice};
use toolcrab_tts::{
    Engine, Error, Language, Piece, Portuguese, PrepareOptions, SAMPLE_RATE, SpeechHolder, Unit,
};

use super::samples;
use super::{Inner, Reason, State, VoiceModel, lock};

/// The most characters one reading takes; longer text is cut ([`within_limit`]). About 20 minutes
/// of speech, whose audio the player keeps for the whole reading (about 60 MB).
pub const MAX_READ_CHARS: usize = 20_000;
/// Units spoken ahead of the one playing, so the audio waiting stays small.
const AHEAD: usize = 2;
/// How often a wait for the player looks whether the arbiter took its sound away.
const LOOK: Duration = Duration::from_millis(50);
/// The folder in the model's folder the voices' `.rvq` files are written to.
const VOICES_DIR: &str = "voices";
/// The failure of a reading whose thread panicked.
const BROKE: &str = "the reading broke off";
/// How long a reading may stay paused in one stretch before it ends by itself.
pub const PAUSE_LIMIT: Duration = Duration::from_secs(5 * 60);
/// Characters per second of speech of a unit without a time budget, to judge its voicing.
const CHARS_PER_SECOND: f64 = 14.0;

/// The seconds of speech of `piece`: its time budget, else judged by its characters.
fn seconds_of(piece: &toolcrab_tts::Piece) -> f64 {
    piece
        .duration
        .unwrap_or(piece.text.chars().count() as f64 / CHARS_PER_SECOND)
}

/// The most units voiced before the player starts: on a machine voicing slower than it speaks
/// a longer hold only lengthens the first silence, the later pauses stay.
const MAX_HELD: usize = 2;

/// The fixed part of a unit's voicing, as seconds of speech voiced in the same time: a unit takes
/// as long as [`FIXED_VOICING`] plus its own seconds at one pace. Measured with 16 steps on an
/// Apple GPU: 0.43 s fixed plus 0.068 s per second of speech, so flat at about 0.58 s up to
/// about 3 s of speech; the first-clause word counts of [`toolcrab_tts::prepare()`] rest on the
/// same measurement.
const FIXED_VOICING: f64 = 6.0;

/// Whether the player's start waits for the next unit: the speech ready, `ready` seconds as
/// heard, would end before the next unit is voiced, so a pause would follow it. The next unit's
/// voicing is judged by the last one's: `took` seconds of wall time for `length` seconds of
/// speech, each with [`FIXED_VOICING`] added; at least as long again, longer by its share for a
/// longer unit. `next`: the next unit's seconds of speech, `None` when no unit is left. `held`:
/// the units voiced for this start; at [`MAX_HELD`] the start waits no longer.
fn waits_for_next(held: usize, ready: f64, took: f64, length: f64, next: Option<f64>) -> bool {
    let share = |next: f64| ((FIXED_VOICING + next) / (FIXED_VOICING + length)).max(1.0);
    held < MAX_HELD && next.is_some_and(|next| ready < took * share(next))
}

/// The last reading number given, of every service: a number is never given twice while the app
/// runs, so an old number never reads a newer reading.
static READINGS: AtomicU64 = AtomicU64::new(0);

/// Where a reading's text comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Clipboard,
    /// The text selected in the app in front, when the system gives it directly.
    Selection,
    /// A sample of the app's own, read whole in the reading's `language`.
    Sample(&'static str),
    /// A text handed over in the app ([`crate::Model::read_given`]), read as a selection is.
    Given,
}

/// The sample a reading plays, for the user's own Settings only: never in an answer, the
/// status command, a log or a notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sampled {
    /// The reading's number.
    pub reading: u64,
    pub language: Language,
    /// The id of the voice asked for; `None`: the language's recommended one.
    pub voice: Option<&'static str>,
}

/// What a source holds now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// The text and its blocks ([`toolcrab_platform::SelectionRead::blocks`]); no blocks when the
    /// source tells none.
    Text(String, Vec<TextBlock>),
    /// No text: empty, not text (an image, files) or marked secret.
    Nothing,
    /// The app in front gives its selection only through its own Copy.
    CopyOnly,
}

/// The clipboard and the selection; both may block, so they are read on the reading's thread.
pub trait Sources: Send + Sync {
    /// The clipboard's text.
    fn clipboard(&self) -> Result<Found, Failure>;
    /// The selected text; [`Failure::NeedsAccessibility`] without that permission (macOS).
    fn selection(&self) -> Result<Found, Failure>;
}

/// What the user hears and is told of a reading besides its speech.
pub trait Sounds: Send + Sync {
    /// The output a reading's speech plays on.
    fn output(&self) -> Result<Box<dyn Output>, Failure>;
    /// Plays `cue` and returns at once, from any thread (the main one too), under the service's
    /// lock too: it never calls the service.
    fn cue(&self, cue: Cue);
    /// Tells the user `error` in a notice the screen reader reads ([`ReadError::notified`]);
    /// returns at once, from any thread, under the service's lock too.
    fn notice(&self, error: &ReadError);
}

/// What a reading asks for, as the settings say when it is asked.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading {
    pub source: Source,
    /// The player's speed, 1.0 at the voice's own pace.
    pub speed: f32,
    /// The language of text whose own cannot be told, and the language whose voice (chosen, else
    /// recommended) reads a language without voices.
    pub language: Language,
    /// Whose number words Portuguese text takes.
    pub portuguese: Portuguese,
    /// The voices chosen, at most one per language; a language without one is read in its
    /// recommended voice ([`recommended_voice`]).
    pub voices: Chosen,
}

/// The voices chosen for a reading, in no order.
pub type Chosen = [Option<&'static voices::Voice>; crate::LANGUAGES.len()];

/// Why a reading did not start or ended early.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadError {
    Unready(Reason),
    /// The shared memory budget had no room for the voice model.
    NoRoom(NoRoom),
    /// The clipboard holds no text to read.
    EmptyClipboard,
    NothingSelected,
    /// The app in front gives its selection only through its own Copy.
    CopyFirst,
    /// A dictation records: no voice sounds meanwhile. No cue.
    Recording,
    /// Toolcrab kept the focus after its panels closed, so the selection asked would be its own.
    FocusStayed,
    Failed(Failure),
}

/// Why a reading that could start broke off, or a source gave no text.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The user turned Read aloud off.
    NotRunning,
    /// The clipboard could not be read.
    Clipboard(Fault),
    /// The selection could not be read.
    Selection(Fault),
    /// Reading the selection needs the Accessibility permission (macOS).
    NeedsAccessibility,
    /// The computer has no output device.
    NoOutput,
    /// The output device did not open, did not start or stopped.
    Output(Fault),
    /// The voice's file could not be written.
    VoiceFile(Fault),
    /// The system did not start the speech helper.
    EngineNotStarted(Fault),
    /// The engine did not load the voice model.
    ModelNotLoaded(Fault),
    /// The engine stopped while the reading used it.
    EngineStopped(Fault),
    /// The engine refused a part of the text. Its own reason is dropped: it would tell the text's
    /// length.
    Refused,
    /// Nothing the user can act on: a panic, no thread, a broken sample.
    Internal(Fault),
}

impl Failure {
    /// The raw detail for the log, the CLI and agents, never for the screen: in English, with the
    /// system's own words.
    pub fn detail(&self) -> &str {
        match self {
            Self::NotRunning => "Read aloud is not running",
            Self::NeedsAccessibility => "reading the selection needs the Accessibility permission",
            Self::NoOutput => "no audio output",
            Self::Refused => "the speech engine refused a part of the text",
            Self::Clipboard(fault)
            | Self::Selection(fault)
            | Self::Output(fault)
            | Self::VoiceFile(fault)
            | Self::EngineNotStarted(fault)
            | Self::ModelNotLoaded(fault)
            | Self::EngineStopped(fault)
            | Self::Internal(fault) => &fault.reason,
        }
    }

    fn internal(reason: impl Into<String>) -> ReadError {
        ReadError::Failed(Self::Internal(Fault::other(reason)))
    }

    fn output(reason: impl Into<String>) -> ReadError {
        ReadError::Failed(Self::Output(Fault::other(reason)))
    }
}

/// Why a reading ended by `error` of the engine; `None` when it was cancelled.
fn engine_error(error: Error) -> Option<ReadError> {
    let reason = error.to_string();
    Some(ReadError::Failed(match error {
        Error::Cancelled => return None,
        Error::NoRoom(why) => return Some(ReadError::NoRoom(why)),
        Error::HelperMissing(path) => {
            return Some(ReadError::Unready(Reason::HelperMissing(path)));
        }
        Error::BadRequest(_) => Failure::Refused,
        Error::LoadFailed(_) => Failure::ModelNotLoaded(Fault::other(reason)),
        Error::NotLoaded | Error::HelperDied(_) | Error::GivenUpDied(_) => {
            Failure::EngineStopped(Fault::other(reason))
        }
        Error::Io { kind, .. } => Failure::EngineNotStarted(Fault {
            cause: Cause::from(kind),
            reason,
        }),
    }))
}

impl ReadError {
    /// The cue the user hears for it, if any.
    ///
    /// Decision record: `docs/adr/0093-read-aloud-playback.md`.
    pub fn cue(&self) -> Option<Cue> {
        match self {
            Self::EmptyClipboard | Self::NothingSelected => Some(Cue::NothingToRead),
            Self::Recording => None,
            _ => Some(Cue::Error),
        }
    }

    /// Whether the user is also told it in a notice: every error the error cue sounds for, as a
    /// cue alone does not say why. Nothing to read has a cue of its own.
    pub fn notified(&self) -> bool {
        self.cue() == Some(Cue::Error)
    }
}

/// Where a reading is; [`crate::Model::outcome`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The text is read, prepared or its first piece spoken: nothing heard yet.
    Preparing,
    /// The speech plays; `cut`: the text was longer than [`MAX_READ_CHARS`].
    Speaking {
        cut: bool,
    },
    /// Played to its end.
    Finished {
        cut: bool,
    },
    /// Stopped by [`crate::Model::stop_reading`], a newer reading, a deletion, a recording or
    /// another voice, or dropped before it sounded as a recording began or the other voice took
    /// the floor.
    Stopped,
    /// A newer reading was asked for since.
    Replaced,
    Failed(ReadError),
}

/// How a reading's text is prepared, `language` for text whose own cannot be told.
fn prepare_options(language: Language, portuguese: Portuguese) -> PrepareOptions {
    PrepareOptions {
        default_language: language,
        expand: true,
        portuguese,
    }
}

/// The pieces of sample `text` in `language`: each read in it, as a short sample may look like a
/// neighbour language.
pub(super) fn sample_pieces(text: &str, language: Language, portuguese: Portuguese) -> Vec<Piece> {
    let mut pieces = toolcrab_tts::prepare(text, &prepare_options(language, portuguese));
    for piece in &mut pieces {
        piece.language = language;
        piece.voice_language = language;
    }
    pieces
}

/// Each piece's block kind and list marker ([`UnitText`]), one per piece.
type Shapes = Vec<(BlockKind, String)>;

/// `pieces` of a text with no blocks.
fn plain(pieces: Vec<Piece>) -> (Vec<Piece>, Shapes) {
    let shapes = vec![(BlockKind::Text, String::new()); pieces.len()];
    (pieces, shapes)
}

/// The pieces of `text` within `max` characters ([`within_limit`]), their shapes, and whether it
/// was cut. With `blocks`, each block is a paragraph of its own, so no piece spans two, and the
/// list marker the app reports ([`TextBlock::marker`]) is shown, not spoken; a block whose marker
/// is not on a char boundary keeps all its text. Without, the pieces of the text as written.
pub fn prepared(
    text: &str,
    blocks: &[TextBlock],
    max: usize,
    language: Language,
    portuguese: Portuguese,
) -> (Vec<Piece>, Shapes, bool) {
    let options = prepare_options(language, portuguese);
    let (kept, cut) = within_limit(text, max);
    if blocks.is_empty() {
        let (pieces, shapes) = plain(toolcrab_tts::prepare(kept, &options));
        return (pieces, shapes, cut);
    }
    let mut joined = String::new();
    let mut spans: Vec<(Range<usize>, BlockKind, &str)> = Vec::new();
    let mut start = 0;
    for block in blocks {
        let end = block.end.clamp(start, kept.len());
        let whole = kept.get(start..end).unwrap_or_default();
        start = end;
        let (marker, body) = whole
            .split_at_checked(block.marker.min(whole.len()))
            .unwrap_or(("", whole));
        let (marker, body) = (marker.trim(), body.trim());
        if body.is_empty() {
            continue;
        }
        if !joined.is_empty() {
            joined.push_str("\n\n");
        }
        spans.push((joined.len()..joined.len() + body.len(), block.kind, marker));
        joined.push_str(body);
    }
    let pieces = toolcrab_tts::prepare(&joined, &options);
    let mut marked = None;
    let shapes = (pieces.iter())
        .map(|piece| {
            let at = spans
                .partition_point(|(span, _, _)| span.start <= piece.source.start)
                .saturating_sub(1);
            let (_, kind, marker) = spans[at];
            let first = marked.replace(at) != Some(at);
            (kind, if first { marker.into() } else { String::new() })
        })
        .collect();
    (pieces, shapes, cut)
}

/// `text` within `max` characters, and whether it was cut: after the last sentence end or line
/// break in the part kept, else at its last space, else at the limit.
pub(crate) fn within_limit(text: &str, max: usize) -> (&str, bool) {
    let Some((end, _)) = text.char_indices().nth(max) else {
        return (text, false);
    };
    let head = &text[..end];
    let ends_sentence = |at: usize, c: char| {
        let after = text[at + c.len_utf8()..].chars().next();
        match c {
            '\n' | '\r' | '\u{2028}' | '\u{2029}' | '。' | '！' | '？' => true,
            '.' | '!' | '?' | '…' => after.is_none_or(char::is_whitespace),
            _ => false,
        }
    };
    let cut = head
        .char_indices()
        .rev()
        .find(|&(at, c)| ends_sentence(at, c))
        .map(|(at, c)| at + c.len_utf8())
        .or_else(|| head.rfind(char::is_whitespace))
        .filter(|&at| at > 0)
        .unwrap_or(end);
    (&head[..cut], true)
}

/// How a reading ended without an error.
enum Ended {
    Finished,
    Stopped,
}

/// What the user asks of the reading that runs ([`crate::Model::control`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Control {
    /// Stops the sound and keeps the place; the model stays held while units are still spoken.
    Pause,
    Resume,
    /// To the start of the unit before when this one started less than a second ago (as heard),
    /// else to the start of this one.
    Previous,
    /// To the start of the unit playing, however long it has played.
    Repeat,
    /// The player's speed, 1.0 at the voice's own pace; clamped between [`MIN_SPEED`] and
    /// [`MAX_SPEED`], a non-finite one is ignored.
    Speed(f32),
    /// To the start of unit `n` (from 0); units skipped ahead are never voiced. Refused at or
    /// past the units' count, and as nothing read before the text is prepared.
    Seek(usize),
}

/// Why a [`Control`] was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlError {
    /// No reading runs.
    NothingRead,
    /// The text has no such unit.
    NoSuchUnit,
}

/// Where the reading that runs is, for the user's own player only: never in a command's answer,
/// the status, a log or a notice, as it is the user's text.
#[derive(Clone, PartialEq, Eq)]
pub struct ReadPlace {
    /// The reading's number ([`crate::Model::read`]'s).
    pub reading: u64,
    /// The unit playing (one or two sentences), from 0.
    pub unit: usize,
    /// The units of the text.
    pub units: usize,
    /// Every unit of the text in order, as prepared; made once per reading and shared.
    pub texts: Arc<[UnitText]>,
    /// The speech is heard: false before the reading's player starts, after a seek until the
    /// player tells the unit it went to plays, and while `stalled`.
    pub heard: bool,
    /// The player played every unit it was given and waits for the next one to be voiced:
    /// `unit` is the last one heard. Never with `heard`.
    pub stalled: bool,
}

impl ReadPlace {
    /// The text of the unit playing.
    pub fn text(&self) -> &str {
        self.texts
            .get(self.unit)
            .map_or("", |unit| unit.text.as_str())
    }

    /// The code ([`crate::LANGUAGES`]) of the language the unit playing is read in.
    pub fn language(&self) -> &'static str {
        self.texts.get(self.unit).map_or("", |unit| unit.language)
    }
}

/// One unit of a reading's text, for the user's own player only, as [`ReadPlace`].
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "test-support"), derive(Debug))]
pub struct UnitText {
    pub text: String,
    /// The code ([`crate::LANGUAGES`]) of the language the unit is read in.
    pub language: &'static str,
    /// The unit is the last of its paragraph.
    pub paragraph_end: bool,
    /// The kind of the page block the unit is of; `Text` when the source tells no blocks.
    pub kind: BlockKind,
    /// The marker shown before a list item ("•", "1."), on the item's first unit only; never
    /// spoken. Empty on every other unit.
    pub marker: String,
}

/// Called when the unit playing changes, the units are known or a seek's unit plays, on the
/// player's thread too: it must return at once and never call the service.
pub type Moved = Arc<dyn Fn() + Send + Sync>;

/// The player's place and end, as its events tell, and what the user set.
#[derive(Default)]
struct Played {
    /// The unit playing now.
    playing: usize,
    end: Option<PlayEnd>,
    stopped: bool,
    /// [`Clock::now_ms`] when the pause began; `None` while not paused.
    paused_since: Option<u64>,
    /// The player's speed, also for a player started later.
    speed: f32,
    /// The unit of the player's first clip: the player holds units `base..next` unless
    /// `stale`.
    base: usize,
    /// The next unit to voice.
    next: usize,
    /// The unit a seek went to, until the player tells it plays: the units it tells before
    /// are of the old place.
    target: Option<usize>,
    /// A seek moved the place and the player has not told a unit plays since: kept through a
    /// Previous or Repeat that drops `target`, so the speech is not heard before it sounds.
    waiting: bool,
    /// The unit of the latest seek, until [`Job::play_control`] takes it as a jump, or as a clear
    /// when `stale`; a push that clears the player drops it.
    jump: Option<usize>,
    /// The player still holds the units of the place before a seek out of `base..next`.
    stale: bool,
    /// A seek found the player's playback ended: its finish is not the reading's.
    spent: bool,
    /// The feeder took the player's end as the reading's: a seek after it comes too late.
    over: bool,
    /// A player started: the speech sounds from then until the reading ends.
    sounded: bool,
    /// The player told it played every unit it was given ([`SpeechEvent::Waiting`]).
    dry: bool,
    /// The level other apps play at while the speech sounds ([`DuckHold::set`]); `None`: as
    /// they are.
    duck_level: Option<f32>,
    /// Each unit the player told it plays, in order.
    #[cfg(test)]
    told: Vec<usize>,
    /// Each `SpeechEvent::Waiting` the player told, in order.
    #[cfg(test)]
    waits: Vec<bool>,
}

#[derive(Default)]
struct Progress {
    played: Mutex<Played>,
    moved: Condvar,
}

impl Progress {
    /// Whether the place the user sees changed: the unit playing, or whether it is heard.
    fn heard(&self, event: SpeechEvent) -> bool {
        let moved = {
            let mut played = lock(&self.played);
            match event {
                SpeechEvent::Sentence(sentence) => {
                    let unit = played.base + sentence.unit;
                    if played.stale || played.target.is_some_and(|target| target != unit) {
                        return false;
                    }
                    let reached = played.target.take().is_some();
                    let waited = std::mem::take(&mut played.waiting);
                    #[cfg(test)]
                    played.told.push(unit);
                    let moved = played.playing != unit || reached || waited;
                    played.playing = unit;
                    moved
                }
                SpeechEvent::Waiting(dry) => {
                    #[cfg(test)]
                    played.waits.push(dry);
                    std::mem::replace(&mut played.dry, dry) != dry
                }
                SpeechEvent::End(end) => {
                    played.end = Some(end);
                    false
                }
            }
        };
        self.moved.notify_all();
        moved
    }
}

/// What the feeder does next, by the player's end.
enum Turn {
    /// Voice the next unit.
    Voice,
    /// The player finished before a seek reached it: voice from the seek's unit on a fresh
    /// player; the old one's floor is dropped first, while the arbiter still has it as this
    /// reading's ([`OnTaken`]).
    Reopen(Option<Floor<SpeechPlayer>>),
    End(PlayEnd),
}

/// How the latest seek moves the player.
enum PlayerSeek {
    /// To the start of its clip `n`.
    Jump(usize),
    /// Drops the units of the old place.
    Clear,
}

/// One reading. Its locks nest only as `floor`, then the player's or `progress.played`, then
/// `duck` (set only under `played`, by [`Job::hold_duck`]); `texts` and `controls` are taken alone.
/// [`Job::taken`] runs on the player's feeder thread while the arbiter's caller waits in its turn:
/// it takes only `played`, then `duck`.
/// A seek moves `base` and `next` in [`Job::control`] under `played` alone; a push, an end, a
/// seek's move of the player and the feeder's [`Job::turn`] decide under `floor`.
pub(super) struct Job {
    pub(super) id: u64,
    /// Of a voice's sample: no player shows it, it keeps no texts and plays at 1.0 always.
    pub(super) sample: Option<Sampled>,
    /// The arbiter's era when the reading was asked for.
    era: Era,
    cancel: AtomicBool,
    floor: Mutex<Option<Floor<SpeechPlayer>>>,
    progress: Arc<Progress>,
    /// Each unit's text and the code of the language it is read in, from the preparation to
    /// the end.
    texts: Mutex<Arc<[UnitText]>>,
    clock: Arc<dyn Clock>,
    pause_limit_ms: u64,
    /// The controls still to do on the player, in order, and whether a thread does them.
    controls: Mutex<(VecDeque<Control>, bool)>,
    /// Lowers other apps while the speech sounds and not paused; released at the end.
    duck: DuckHold,
}

impl Job {
    pub(super) fn new(
        era: Era,
        reading: &Reading,
        clock: Arc<dyn Clock>,
        pause_limit: Duration,
        duck: DuckHold,
        duck_level: Option<f32>,
    ) -> Self {
        let id = READINGS.fetch_add(1, Ordering::Relaxed) + 1;
        let sample = matches!(reading.source, Source::Sample(_)).then(|| Sampled {
            reading: id,
            language: reading.language,
            voice: reading.voices.iter().flatten().next().map(|voice| voice.id),
        });
        let progress = Progress::default();
        {
            let mut played = lock(&progress.played);
            played.speed = if sample.is_some() { 1.0 } else { reading.speed };
            played.duck_level = duck_level;
        }
        Self {
            id,
            sample,
            era,
            cancel: AtomicBool::new(false),
            floor: Mutex::new(None),
            progress: Arc::new(progress),
            texts: Mutex::default(),
            clock,
            pause_limit_ms: u64::try_from(pause_limit.as_millis()).unwrap_or(u64::MAX),
            controls: Mutex::default(),
            duck,
        }
    }

    /// Holds the duck level while the speech sounds, none while paused or once the reading
    /// ended. Called under `played` after each change it looks at, so the last state wins.
    fn hold_duck(&self, played: &Played) {
        let sounds = played.sounded && !played.stopped && played.paused_since.is_none();
        self.duck.set(played.duck_level.filter(|_| sounds));
    }

    /// A new duck level from the settings, held at once while the speech sounds.
    pub(super) fn set_duck(&self, level: Option<f32>) {
        let mut played = lock(&self.progress.played);
        played.duck_level = level;
        self.hold_duck(&played);
    }

    pub(super) fn paused(&self) -> bool {
        lock(&self.progress.played).paused_since.is_some()
    }

    fn place(&self) -> Option<ReadPlace> {
        let (unit, heard, stalled) = {
            let played = lock(&self.progress.played);
            let sounds = played.sounded && !played.waiting;
            (played.playing, sounds && !played.dry, sounds && played.dry)
        };
        let texts = Arc::clone(&lock(&self.texts));
        (unit < texts.len()).then(|| ReadPlace {
            reading: self.id,
            unit,
            units: texts.len(),
            heard,
            stalled,
            texts: Arc::clone(&texts),
        })
    }

    /// Sets the pause, the speed and a seek's place `control` asks for at once, then does
    /// `control` on the player on a thread of its own, after the ones before it: the player may
    /// open or close the output, and the caller may be the main thread. A player started later
    /// gets the pause and the speed too.
    ///
    /// Decision record: `docs/adr/0093-read-aloud-playback.md`.
    fn control(self: &Arc<Self>, control: Control) {
        let now = matches!(control, Control::Pause).then(|| self.clock.now_ms());
        {
            let mut played = lock(&self.progress.played);
            match control {
                Control::Pause => {
                    played.paused_since = played.paused_since.or(now);
                }
                Control::Resume => played.paused_since = None,
                Control::Speed(speed) if speed.is_finite() => {
                    played.speed = speed.clamp(MIN_SPEED, MAX_SPEED);
                }
                Control::Seek(unit) => {
                    played.playing = unit;
                    played.target = Some(unit);
                    played.waiting = true;
                    played.jump = Some(unit);
                    if !(played.base..played.next).contains(&unit) {
                        played.base = unit;
                        played.next = unit;
                        played.stale = true;
                    }
                }
                Control::Previous | Control::Repeat => played.target = None,
                Control::Speed(_) => {}
            }
            self.hold_duck(&played);
        }
        self.progress.moved.notify_all();
        let mut controls = lock(&self.controls);
        controls.0.push_back(control);
        if std::mem::replace(&mut controls.1, true) {
            return;
        }
        drop(controls);
        let job = self.clone();
        let spawned = std::thread::Builder::new()
            .name("toolcrab-read-aloud-control".into())
            .spawn(move || job.do_controls());
        if let Err(error) = spawned {
            log::warn!("read aloud: the control is done in place: {error}");
            self.do_controls();
        }
    }

    /// Does the queued controls on the player until none is left.
    fn do_controls(&self) {
        loop {
            let control = {
                let mut controls = lock(&self.controls);
                match controls.0.pop_front() {
                    Some(control) => control,
                    None => {
                        controls.1 = false;
                        return;
                    }
                }
            };
            self.play_control(control);
        }
    }

    /// Does `control` on the player, if it started; an output that cannot start again ends the
    /// playback as failed, which ends the reading.
    ///
    /// Decision record: `docs/adr/0093-read-aloud-playback.md`.
    fn play_control(&self, control: Control) {
        let failed = {
            let floor = lock(&self.floor);
            let Some(floor) = floor.as_ref() else { return };
            let seek = match control {
                Control::Seek(_) => {
                    let mut played = lock(&self.progress.played);
                    match played.jump.take() {
                        Some(_) if std::mem::take(&mut played.stale) => Some(PlayerSeek::Clear),
                        Some(unit) => Some(PlayerSeek::Jump(unit - played.base)),
                        None => None,
                    }
                }
                _ => None,
            };
            let done = floor.with(|player| {
                match control {
                    Control::Resume => return player.resume().map(|()| true),
                    Control::Pause => player.pause(),
                    Control::Previous => player.previous_sentence(),
                    Control::Repeat => player.restart_sentence(),
                    Control::Speed(speed) => player.set_speed(speed),
                    Control::Seek(_) => {
                        return Ok(match seek {
                            Some(PlayerSeek::Jump(clip)) => player.jump_to_unit(clip),
                            Some(PlayerSeek::Clear) => player.clear(),
                            None => true,
                        });
                    }
                }
                Ok(true)
            });
            match done {
                Some(Err(error)) => Some(error),
                Some(Ok(false)) => {
                    lock(&self.progress.played).spent = true;
                    None
                }
                _ => None,
            }
        };
        if let Some(error) = failed {
            let mut played = lock(&self.progress.played);
            played.end.get_or_insert(PlayEnd::Failed(error.to_string()));
            drop(played);
            self.progress.moved.notify_all();
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    /// The arbiter took the floor away: the unit in work is cancelled and the apps are given
    /// back at once, not at the next push or wait. The reading ends as stopped.
    fn taken(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        {
            let mut played = lock(&self.progress.played);
            played.stopped = true;
            self.hold_duck(&played);
        }
        self.progress.moved.notify_all();
    }

    /// Stops the reading: a speech, a load or a wait under way ends; the floor it held is handed
    /// back for the caller to drop outside its locks ([`silence`]).
    pub(super) fn halt(&self) -> Option<Floor<SpeechPlayer>> {
        self.cancel.store(true, Ordering::SeqCst);
        {
            let mut played = lock(&self.progress.played);
            played.stopped = true;
            self.hold_duck(&played);
        }
        self.progress.moved.notify_all();
        drop(std::mem::take(&mut *lock(&self.texts)));
        lock(&self.floor).take()
    }

    /// The speech still sounds: neither stopped nor taken away by the arbiter.
    fn sounding(&self) -> bool {
        lock(&self.floor).as_ref().is_some_and(Floor::is_on)
    }

    /// Keeps `floor` unless the reading was stopped meanwhile, with the speed and the pause the
    /// user set; whether it was kept.
    fn keep(&self, floor: Floor<SpeechPlayer>) -> bool {
        let mut slot = lock(&self.floor);
        if self.cancelled() {
            drop(slot);
            drop(floor);
            return false;
        }
        let (speed, paused) = {
            let mut played = lock(&self.progress.played);
            played.sounded = true;
            self.hold_duck(&played);
            (played.speed, played.paused_since.is_some())
        };
        floor.with(|player| {
            player.set_speed(speed);
            if paused {
                player.pause();
            }
        });
        *slot = Some(floor);
        true
    }

    /// Hands unit `n`'s `clip` to the player, unless a seek moved the next unit meanwhile;
    /// false once its sound is gone.
    ///
    /// Decision record: `docs/adr/0093-read-aloud-playback.md`.
    fn push(&self, n: usize, clip: Clip) -> bool {
        let floor = lock(&self.floor);
        let Some(floor) = floor.as_ref() else {
            return false;
        };
        let stale = {
            let mut played = lock(&self.progress.played);
            if played.next != n {
                return true;
            }
            played.next += 1;
            let stale = std::mem::take(&mut played.stale);
            if stale {
                played.jump = None;
            }
            stale
        };
        let cleared = floor.with(|player| {
            let cleared = !stale || player.clear();
            player.push(clip);
            cleared
        });
        if cleared == Some(false) {
            lock(&self.progress.played).spent = true;
        }
        cleared.is_some()
    }

    /// The feeder's turn by the player's end. Under `floor`, so a seek [`Self::play_control`]
    /// moves the player with has reached it or marked it `spent`.
    fn turn(&self) -> Turn {
        let mut floor = lock(&self.floor);
        let mut played = lock(&self.progress.played);
        let Some(end) = played.end.clone() else {
            return Turn::Voice;
        };
        if end != PlayEnd::Finished || !(played.stale || played.jump.is_some() || played.spent) {
            played.over = true;
            return Turn::End(end);
        }
        played.end = None;
        played.base = played.playing;
        played.next = played.playing;
        played.stale = false;
        played.jump = None;
        played.spent = false;
        played.dry = false;
        drop(played);
        Turn::Reopen(floor.take())
    }

    /// Ends the player's stream unless a seek left units of the `units` to voice.
    fn end(&self, units: usize) {
        let floor = lock(&self.floor);
        if lock(&self.progress.played).next < units {
            return;
        }
        if let Some(floor) = floor.as_ref() {
            floor.with(SpeechPlayer::end);
        }
    }

    /// Waits until `done` holds of what the player told (true), or the reading stopped, lost
    /// its sound or stayed paused for the limit (false); the output's failure is an error.
    ///
    /// Decision record: `docs/adr/0093-read-aloud-playback.md`.
    fn wait(&self, done: impl Fn(&Played) -> bool) -> Result<bool, ReadError> {
        loop {
            let sounding = self.sounding();
            let mut played = lock(&self.progress.played);
            if played.stopped || self.cancelled() {
                return Ok(false);
            }
            if let Some(PlayEnd::Failed(why)) = &played.end {
                return Err(Failure::output(why.clone()));
            }
            if let Some(since) = played.paused_since {
                let now = self.clock.now_ms();
                let since = *played.paused_since.insert(since.min(now));
                if now - since >= self.pause_limit_ms {
                    return Ok(false);
                }
            }
            if done(&played) {
                return Ok(true);
            }
            if !sounding {
                return Ok(false);
            }
            drop(
                self.progress
                    .moved
                    .wait_timeout(played, LOOK)
                    .unwrap_or_else(|e| e.into_inner()),
            );
        }
    }
}

/// Tells `job` the arbiter took its floor away: moved into the player's event handler, it drops
/// with the player. While the arbiter still has the floor as a reading's, the reading itself
/// dropped its player. A drop before the grant is a player that never started: its failure is
/// the reading's, not a take-away.
struct OnTaken {
    arbiter: Arbiter,
    job: Weak<Job>,
    grant: Arc<Mutex<Grant>>,
}

/// Where the floor [`OnTaken`] watches is.
#[derive(Clone, Copy, PartialEq)]
enum Grant {
    Asked,
    /// The player dropped before [`VoiceModel::take_floor`] saw the grant.
    Dropped,
    Granted,
}

impl Drop for OnTaken {
    fn drop(&mut self) {
        {
            let mut grant = lock(&self.grant);
            if *grant == Grant::Asked {
                *grant = Grant::Dropped;
                return;
            }
        }
        if self.arbiter.sounding() == Some(Voice::ReadAloud) {
            return;
        }
        if let Some(job) = self.job.upgrade() {
            job.taken();
        }
    }
}

/// Drops a reading's floor on a thread of its own: the player's drop waits for its feeder, and
/// the caller may be the main thread. A thread that cannot start drops it in place.
pub(super) fn silence(floor: Option<Floor<SpeechPlayer>>) {
    let Some(floor) = floor else { return };
    let spawned = std::thread::Builder::new()
        .name("toolcrab-read-aloud-stop".into())
        .spawn(move || drop(floor));
    if let Err(error) = spawned {
        log::warn!("read aloud: the speech stopped in place: {error}");
    }
}

/// The language a piece in `language` is read in: it, else `fallback`, else English, the first
/// with a voice.
fn spoken(language: Language, fallback: Language) -> Language {
    [language, fallback]
        .into_iter()
        .find(|language| recommended_voice(*language).is_some())
        .unwrap_or(Language::En)
}

impl<E: Engine + 'static> VoiceModel<E> {
    /// Stops the reading of `inner`, if any; the floor to drop with [`silence`].
    pub(super) fn halt_reading(inner: &mut Inner<E>) -> Option<Floor<SpeechPlayer>> {
        let job = inner.job.take()?;
        if job.id == inner.jobs {
            inner.outcome = Outcome::Stopped;
        }
        job.halt()
    }

    /// Starts reading `reading` on a thread; its number, or why not now (told with [`Self::tell`]).
    /// `given`: the text of [`Source::Given`] and its blocks.
    pub(super) fn begin(
        &self,
        reading: Reading,
        given: Option<(String, Vec<TextBlock>)>,
    ) -> Result<u64, ReadError> {
        let begun = self.begin_job(reading, given);
        if let Err(error) = &begun {
            if let ReadError::Failed(why) = error {
                log::info!("read aloud: a reading did not start: {why:?}");
            }
            self.tell(error);
        }
        begun
    }

    /// Tells the user why a reading was refused or failed: its cue, and a notice when
    /// [`ReadError::notified`]. Silent once the service stopped: the user turned it off.
    pub(super) fn tell(&self, error: &ReadError) {
        if self.is_stopped() {
            return;
        }
        if let Some(cue) = error.cue() {
            self.sounds.cue(cue);
        }
        if error.notified() {
            self.sounds.notice(error);
        }
    }

    fn begin_job(
        &self,
        reading: Reading,
        given: Option<(String, Vec<TextBlock>)>,
    ) -> Result<u64, ReadError> {
        // Before the look at the recording: one that begins between them changes the era.
        let era = self.arbiter.era();
        let recording = self.arbiter.recording();
        let mut inner = lock(&self.inner);
        let old = Self::halt_reading(&mut inner);
        inner.no_room = None;
        let refusal = if self.is_stopped() {
            Some(ReadError::Failed(Failure::NotRunning))
        } else if inner.deleting {
            Some(ReadError::Unready(Reason::NoModel))
        } else {
            match self.status_of(&inner).state {
                State::Unready(reason) => Some(ReadError::Unready(reason)),
                State::Ready if recording => Some(ReadError::Recording),
                State::Ready => None,
            }
        };
        let holder = inner.helper.clone().and_then(Result::ok);
        let started = match (refusal, holder, self.me.upgrade()) {
            (Some(refusal), _, _) => Err(refusal),
            (None, Some(holder), Some(me)) => {
                let job = Arc::new(Job::new(
                    era,
                    &reading,
                    self.clock.clone(),
                    self.pause_limit,
                    self.ducking.holder(),
                    inner.duck,
                ));
                let run = job.clone();
                std::thread::Builder::new()
                    .name("toolcrab-read-aloud".into())
                    .spawn(move || me.run(&run, &holder, reading, given))
                    .map(|_| job)
                    .map_err(|error| Failure::internal(format!("cannot start reading: {error}")))
            }
            (None, _, _) => Err(ReadError::Failed(Failure::NotRunning)),
        };
        let answer = started.map(|job| {
            inner.jobs = job.id;
            inner.outcome = Outcome::Preparing;
            inner.job = Some(job);
            inner.jobs
        });
        self.changed(&inner);
        drop(inner);
        silence(old);
        answer
    }

    /// Stops the reading, if any, and with `only` only reading `only`; silent. The number of the
    /// one stopped.
    pub(super) fn end_reading(&self, only: Option<u64>) -> Option<u64> {
        let (stopped, floor) = {
            let mut inner = lock(&self.inner);
            let stopped = inner.job.as_ref().map(|job| job.id);
            if only.is_some_and(|only| stopped != Some(only)) {
                return None;
            }
            let floor = Self::halt_reading(&mut inner);
            self.changed(&inner);
            (stopped, floor)
        };
        silence(floor);
        stopped
    }

    /// Does `control` on the reading that runs, and publishes its pause; a seek also calls
    /// [`VoiceModel::moved`]. A seek before the text is prepared or after it is gone is
    /// refused as nothing read, one at or past the units' count as no such unit; a control once the
    /// reading's end is decided as nothing read.
    pub(super) fn control_reading(&self, control: Control) -> Result<(), ControlError> {
        let job = lock(&self.inner)
            .job
            .clone()
            .ok_or(ControlError::NothingRead)?;
        if job.sample.is_some() && matches!(control, Control::Speed(_)) {
            return Ok(());
        }
        if let Control::Seek(unit) = control {
            match lock(&job.texts).len() {
                0 => return Err(ControlError::NothingRead),
                units if unit >= units => return Err(ControlError::NoSuchUnit),
                _ => {}
            }
        }
        job.control(control);
        {
            let inner = lock(&self.inner);
            if job.cancelled() || lock(&job.progress.played).over {
                return Err(ControlError::NothingRead);
            }
            self.changed(&inner);
        }
        if matches!(control, Control::Seek(_)) {
            (self.moved)();
        }
        Ok(())
    }

    /// Where the reading that runs is, once its text is prepared.
    pub(super) fn place_of_reading(&self) -> Option<ReadPlace> {
        let job = lock(&self.inner).job.clone()?;
        job.place()
    }

    /// Where reading `id` is; `None` for a number not given yet, and for 0.
    pub(super) fn outcome_of(&self, id: u64) -> Option<Outcome> {
        let inner = lock(&self.inner);
        match id {
            0 => None,
            _ if id == inner.jobs => Some(inner.outcome.clone()),
            _ if id < inner.jobs => Some(Outcome::Replaced),
            _ => None,
        }
    }

    /// The reading's thread: reads, then says how it ended ([`Ending`]).
    fn run(
        &self,
        job: &Arc<Job>,
        holder: &SpeechHolder<E>,
        reading: Reading,
        given: Option<(String, Vec<TextBlock>)>,
    ) {
        let mut ending = Ending {
            model: self,
            job,
            cut: false,
            result: None,
        };
        let result = self.read_out(job, holder, reading, given, &mut ending.cut);
        ending.result = Some(result);
    }

    /// Ends `job` with `result`: frees its floor and the reading, says how it ended. A reading
    /// stopped, replaced or switched off before this ends as stopped, untold: the user ended it.
    ///
    /// Decision record: `docs/adr/0095-read-aloud-status-and-player.md`.
    fn end_job(&self, job: &Arc<Job>, result: Result<Ended, ReadError>, cut: bool) {
        if let Err(error) = &result {
            log::info!("read aloud: the reading ended: {error:?}");
        }
        let floor = {
            let mut inner = lock(&self.inner);
            let current = inner.job.as_ref().is_some_and(|now| Arc::ptr_eq(now, job));
            // Before `halt`, which sets the cancel itself.
            let wanted = current && !job.cancelled() && !self.is_stopped();
            let result = if wanted { result } else { Ok(Ended::Stopped) };
            let floor = job.halt();
            if current {
                inner.job = None;
            }
            if inner.jobs == job.id {
                inner.outcome = match &result {
                    Ok(Ended::Finished) => Outcome::Finished { cut },
                    Ok(Ended::Stopped) => Outcome::Stopped,
                    Err(error) => Outcome::Failed(error.clone()),
                };
                if let Err(ReadError::NoRoom(why)) = &result {
                    inner.no_room = Some(*why);
                }
            }
            match &result {
                Err(error) => self.tell(error),
                Ok(Ended::Finished) if cut => self.sounds.cue(Cue::Cut),
                Ok(_) => {}
            }
            self.changed(&inner);
            floor
        };
        drop(floor);
    }

    /// Decision record: `docs/adr/0093-read-aloud-playback.md`.
    fn read_out(
        &self,
        job: &Arc<Job>,
        holder: &SpeechHolder<E>,
        reading: Reading,
        given: Option<(String, Vec<TextBlock>)>,
        cut: &mut bool,
    ) -> Result<Ended, ReadError> {
        let (found, nothing) = match reading.source {
            Source::Clipboard => (self.sources.clipboard(), ReadError::EmptyClipboard),
            Source::Selection => (self.sources.selection(), ReadError::NothingSelected),
            Source::Given => (
                Ok(given.map_or(Found::Nothing, |(text, blocks)| Found::Text(text, blocks))),
                ReadError::NothingSelected,
            ),
            Source::Sample(text) => (
                Ok(Found::Text(text.into(), Vec::new())),
                Failure::internal("the sample is empty"),
            ),
        };
        let (pieces, shapes) = match (found.map_err(ReadError::Failed)?, reading.source) {
            (Found::Text(text, _), Source::Sample(_)) => (
                sample_pieces(&text, reading.language, reading.portuguese),
                Vec::new(),
            ),
            (Found::Text(text, blocks), _) => {
                let (pieces, shapes, was_cut) = prepared(
                    &text,
                    &blocks,
                    self.max_chars,
                    reading.language,
                    reading.portuguese,
                );
                *cut = was_cut;
                (pieces, shapes)
            }
            (Found::Nothing, _) => (Vec::new(), Vec::new()),
            (Found::CopyOnly, _) => return Err(ReadError::CopyFirst),
        };
        let mut recorded = Vec::new();
        if let Source::Sample(_) = reading.source {
            let voice = self.chosen(reading.language, &reading)?;
            recorded = samples::decode(voice.sample).map_err(Failure::internal)?;
            if recorded.len() != pieces.len() {
                return Err(Failure::internal(
                    "the sample's recording does not match its text",
                ));
            }
        }
        if job.cancelled() {
            return Ok(Ended::Stopped);
        }
        if pieces.is_empty() {
            return Err(nothing);
        }
        if job.sample.is_none() {
            *lock(&job.texts) = pieces
                .iter()
                .zip(shapes)
                .map(|(piece, (kind, marker))| {
                    let spoken = spoken(piece.voice_language, reading.language);
                    UnitText {
                        text: piece.text.clone(),
                        language: crate::code_of(spoken).unwrap_or("en"),
                        paragraph_end: piece.paragraph_end,
                        kind,
                        marker,
                    }
                })
                .collect();
            (self.moved)();
        }
        if self.arbiter.overtaken(Voice::ReadAloud, job.era) {
            return Ok(Ended::Stopped);
        }
        self.sounds.cue(Cue::Accepted);
        let units = pieces.len();
        let mut hold = None;
        let mut voices = HashMap::new();
        let mut started = false;
        // Before the player starts: the clips voiced from unit `held.0` on, for one start, each
        // with the samples of it the player plays.
        let mut held: (usize, Vec<(Clip, usize)>) = (0, Vec::new());
        loop {
            let ahead = |played: &Played| {
                played.end.is_some()
                    || played.next >= units
                    || played.next <= played.playing + AHEAD
            };
            if started && !job.wait(ahead)? {
                return Ok(Ended::Stopped);
            }
            match job.turn() {
                Turn::Voice => {}
                Turn::Reopen(old) => {
                    drop(old);
                    started = false;
                }
                Turn::End(PlayEnd::Finished) => return Ok(Ended::Finished),
                Turn::End(PlayEnd::Failed(why)) => return Err(Failure::output(why)),
            }
            let mut n = lock(&job.progress.played).next;
            if !started {
                if held.0 != n {
                    held = (n, Vec::new());
                }
                n += held.1.len();
            }
            if n >= units {
                job.end(units);
                drop(hold.take());
                if !job.wait(|played| played.end.is_some() || played.next < units)? {
                    return Ok(Ended::Stopped);
                }
                continue;
            }
            let piece = &pieces[n];
            let mut began = None;
            let samples = if let Some(audio) = recorded.get(n) {
                audio.clone()
            } else {
                if hold.is_none() {
                    hold = Some(holder.hold());
                }
                let unit = Unit {
                    text: piece.text.clone(),
                    voice: self.voice(piece.voice_language, &reading, &mut voices)?,
                    duration: piece.duration,
                    steps: self.steps,
                    seed: DEFAULT_SEED,
                };
                let mut samples = Vec::new();
                match toolcrab_tts::speak_with_start(
                    holder,
                    &unit,
                    &mut || began = Some(job.clock.now_ms()),
                    &mut |s| samples.extend_from_slice(s),
                    &job.cancel,
                ) {
                    Ok(_) => {}
                    Err(error) => return engine_error(error).map_or(Ok(Ended::Stopped), Err),
                }
                if job.cancelled() {
                    return Ok(Ended::Stopped);
                }
                samples
            };
            let clip = Clip {
                samples,
                sentences: Vec::new(),
                paragraph_end: piece.paragraph_end,
            };
            if started {
                if !job.push(n, clip) {
                    return Ok(Ended::Stopped);
                }
                continue;
            }
            let rate = f64::from(SAMPLE_RATE);
            let length = clip.samples.len() as f64 / rate;
            let audible = played_len(&clip.samples, SAMPLE_RATE);
            held.1.push((clip, audible));
            let ready: usize = held.1.iter().map(|held| held.1).sum();
            let (speed, moved) = {
                let played = lock(&job.progress.played);
                (f64::from(played.speed), played.next != held.0)
            };
            if moved {
                continue;
            }
            let now = job.clock.now_ms();
            let took = now.saturating_sub(began.unwrap_or(now)) as f64 / 1_000.0;
            let next = pieces.get(n + 1).map(seconds_of);
            if waits_for_next(
                held.1.len(),
                ready as f64 / rate / speed,
                took,
                length,
                next,
            ) {
                continue;
            }
            if !self.take_floor(job, *cut)? {
                return Ok(Ended::Stopped);
            }
            started = true;
            let first = held.0;
            for (k, (clip, _)) in std::mem::take(&mut held.1).into_iter().enumerate() {
                if !job.push(first + k, clip) {
                    return Ok(Ended::Stopped);
                }
            }
        }
    }

    /// Starts the player on the arbiter's floor; false when the reading was stopped or
    /// overtaken meanwhile. Whether it was stopped is asked inside the arbiter's turn: a newer
    /// reading stops this one before it takes the floor, so this one never silences it.
    ///
    /// Decision record: `docs/adr/0093-read-aloud-playback.md`.
    fn take_floor(&self, job: &Arc<Job>, cut: bool) -> Result<bool, ReadError> {
        let output = self.sounds.output().map_err(ReadError::Failed)?;
        let (progress, moved) = (job.progress.clone(), self.moved.clone());
        let grant = Arc::new(Mutex::new(Grant::Asked));
        let on_taken = OnTaken {
            arbiter: self.arbiter.clone(),
            job: Arc::downgrade(job),
            grant: grant.clone(),
        };
        let speed = lock(&job.progress.played).speed;
        let floor = read_aloud(
            &self.arbiter,
            job.era,
            || !job.cancelled(),
            output,
            SAMPLE_RATE,
            speed,
            Pauses::default(),
            move |event| {
                let _on_taken = &on_taken;
                if progress.heard(event) {
                    moved();
                }
            },
        )
        .map_err(|refused| match refused {
            Refused::Recording => ReadError::Recording,
            Refused::Failed(why) => Failure::output(why.to_string()),
        })?;
        if floor.is_some()
            && std::mem::replace(&mut *lock(&grant), Grant::Granted) == Grant::Dropped
        {
            job.taken();
        }
        if !floor.is_some_and(|floor| job.keep(floor)) {
            return Ok(false);
        }
        let mut inner = lock(&self.inner);
        if inner.jobs == job.id {
            inner.outcome = Outcome::Speaking { cut };
            self.changed(&inner);
        }
        Ok(true)
    }

    /// The voice `reading` chose for the language a piece in `language` is read in ([`spoken`]),
    /// else that language's recommended one.
    fn chosen(
        &self,
        language: Language,
        reading: &Reading,
    ) -> Result<&'static voices::Voice, ReadError> {
        let spoken = spoken(language, reading.language);
        reading
            .voices
            .iter()
            .flatten()
            .find(|voice| voice.language == spoken)
            .copied()
            .or_else(|| recommended_voice(spoken))
            .ok_or_else(|| Failure::internal("no voice is shipped"))
    }

    /// The voice [`Self::chosen`] for a piece in `language`, written to the voices' folder once per
    /// reading.
    fn voice(
        &self,
        language: Language,
        reading: &Reading,
        written: &mut HashMap<&'static str, toolcrab_tts::Voice>,
    ) -> Result<toolcrab_tts::Voice, ReadError> {
        let voice = self.chosen(language, reading)?;
        if let Some(known) = written.get(voice.id) {
            return Ok(known.clone());
        }
        let engine_voice = voice
            .write_to(&self.dir.join(VOICES_DIR))
            .map_err(|error| {
                ReadError::Failed(Failure::VoiceFile(Fault {
                    cause: Cause::from(error.kind()),
                    reason: format!("cannot write the voice file: {error}"),
                }))
            })?;
        written.insert(voice.id, engine_voice.clone());
        Ok(engine_voice)
    }
}

/// The end of a reading's thread, an unwind too: a panic ends the job as failed, so the floor,
/// the output and the reading are freed for the next one.
struct Ending<'a, E: Engine + 'static> {
    model: &'a VoiceModel<E>,
    job: &'a Arc<Job>,
    /// The text was cut to the limit.
    cut: bool,
    /// How the reading ended; `None` until it returned.
    result: Option<Result<Ended, ReadError>>,
}

impl<E: Engine + 'static> Drop for Ending<'_, E> {
    fn drop(&mut self) {
        let result = self
            .result
            .take()
            .unwrap_or_else(|| Err(Failure::internal(BROKE)));
        self.model.end_job(self.job, result, self.cut);
    }
}

#[cfg(test)]
mod tests;
