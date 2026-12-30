//! Dictation as a service, without UI. The app builds one `DictationService`, and each user of it
//! holds a clone. The Dictation module starts and stops it. While it is stopped, a holder gets no
//! handle ([`DictationService::handle`] is `None`), and a handle kept from before the stop is dead.
//!
//! [`service`] is the shared service, [`system`] its real parts on this computer, [`settings`] the
//! `[dictation]` settings. Among the others are the record and its changes ([`dictation`]), its
//! files ([`store`]), the pure decisions taken at start ([`recovery`], [`retention`]) and at the
//! end of each dictation ([`deliver`]), and the worker that turns speech into text ([`worker`]).
//! The crate root has the runtime behind [`DictationHandle`].
//!
//! The controller thread `toolcrab-dictation` owns the dictations, every store write, the
//! [`Outlet`] and the playback of a saved recording. It takes calls from the handles, events from
//! the recorder and the player, reports from the worker ([`worker`]) and the progress of a model
//! download, and publishes a [`Snapshot`] after each change. Everything from outside comes in
//! through [`Deps`].

pub mod builtin;
mod call_mode;
pub mod deliver;
pub mod dictation;
pub mod drafts;
mod fault;
pub mod filter;
pub mod model_files;
pub mod note;
pub mod outlet;
pub mod recovery;
pub mod replacements;
pub mod retention;
pub mod review;
pub mod rewrite;
mod running;
mod service;
mod settings;
pub mod store;
mod system;
pub mod tags;
#[cfg(any(test, feature = "test-support"))]
#[cfg_attr(
    not(test),
    allow(dead_code, reason = "only the tests of this crate use all of it")
)]
pub mod testing;
pub mod voice;
pub mod worker;

pub use actions::{Action, ActionError, SavedActions};
pub use call_mode::AskedAside;
pub use deliver::{Delivery, Moment, NotPasted};
use deliver::{Pending, Phase};
pub use dictation::{Audio, Chunk, Dictation, Gap, Quiet, Refusal, State, Version, Waiting};
pub use fault::{Cause, Fault};
pub use filter::Filter;
pub use holder::{Held, TextHolder};
pub use model_files::ModelRefusal;
pub use note::{NoteState, SavedNote};
pub use outlet::{Kept, Outlet, SystemOutlet};
pub use replacements::{EntryError, Matcher, Replacement};
pub use retention::AudioDays;
pub use review::{AfterStop, Review, ReviewFailure, ReviewHotkey, ReviewState};
pub use rewrite::{ModelRewriter, NoRewriter, RewriteError, Rewriter, RewriterState};
pub use running::{ActionFailure, PARTIAL_EVERY_MS, Running};
pub use service::{DictationService, MakeDeps};
pub use settings::{
    AUTO, DictationSettings, ID, MAX_PAUSE_REMINDER_MINUTES, MAX_SAVED_NOTE_SECONDS,
    PAUSE_REMINDER_CHOICES, SAVED_NOTE_CHOICES,
};
pub use store::{SavedReplacements, Store};
pub use system::system_deps;
pub use tags::{NameError, Tag, TagUse};
pub use text_model::Keep;
pub use toolcrab_fetch::set::{DownloadFailure, FailureCause, Fetch, HttpFetch, ModelState};
pub use toolcrab_llm::ModelKind;
pub use toolcrab_text_service::actions;
pub use toolcrab_text_service::catalog as text_model;
pub use toolcrab_text_service::holder;
pub use toolcrab_text_service::service::{TextModelState, TextModels, TextService};
pub use voice::{CommandError, Effect, Ending, OwnCommand, PhraseError, StopWith, UserPhrase};
pub use worker::Failure;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use toolcrab_core::duck::{DuckHold, Ducking};
use toolcrab_core::notice::{
    Activity, Attention, Glyph, Label, Notice, Notifier, Priority, Pulse, Tone,
};
use toolcrab_fetch::DownloadError;
use toolcrab_fetch::set::Downloads;
use toolcrab_platform::Sounder;
use toolcrab_speech::arbiter::{Arbiter, Floor, RecordingOn, Refused, Voice};
use toolcrab_speech::capture::Capture;
use toolcrab_speech::capture_cpal::{CaptureError, CpalCapture};
use toolcrab_speech::engine::{Recognizer, Vad};
use toolcrab_speech::filter::replaces;
use toolcrab_speech::language::MIN_CONFIDENCE;
use toolcrab_speech::languages::{self, Tier};
use toolcrab_speech::models::{self, SMALL_Q5, VAD};
use toolcrab_speech::pipeline::{Carry, ChunkText, Draft, Policy};
use toolcrab_speech::playback::{Output, PlayEnd, Player, Position};
use toolcrab_speech::playback_cpal::{CpalOutput, OutputError};
use toolcrab_speech::recorder::{BANDS, Meter, RecEvent, Recorder};
use toolcrab_speech::whisper::{Whisper, WhisperVad};
use toolcrab_speech::{LangCode, SAMPLE_RATE, Span, wav};

use drafts::{COMMAND_SILENCE, Drafts};
use model_files::reporter;
use recovery::Decision;
use running::{RewriteEvent, Rewriting, Then};
use store::Remembered;
use toolcrab_text_service::service::Subscription;
use voice::{Command, Does};
use worker::{Job, ModelFiles, Report, Worker};

/// While recording, the worker decodes the final chunks once the recording is this long (3 s):
/// no chunk is final sooner; `None` leaves all decoding to the stop.
pub const LIVE_FROM: Option<u32> = Some(SAMPLE_RATE * 3);
/// ... and again each time this much more is recorded (1 s), when the worker is free; 0.5 s
/// gained little on the saved recordings for twice the VAD work.
pub const LIVE_STEP: u32 = SAMPLE_RATE;
/// A longer recording waits for 1/32 of its length between jobs: each job runs the VAD over the
/// whole window again (about 3 ms per second of audio on an M5 Max).
pub const LIVE_STEP_SHARE: u32 = 32;
/// How often a recording's length is looked at for [`LIVE_FROM`], by the clock, besides each
/// [`RecEvent::Flushed`].
pub const LIVE_CHECK_MS: u64 = 1_000;
/// How often a recording looks again whether a headset plays in its call mode ([`CallMode`]), by
/// the clock: the default output can change while it records.
pub const CALL_MODE_CHECK_MS: u64 = 2_000;
/// How often a recording looks whether its keep-awake still holds ([`KeepAwake::check`]), by the
/// clock.
pub const KEEP_AWAKE_CHECK_MS: u64 = 2_000;
/// Retention runs at the start and this often after it, by the clock.
pub const RETENTION_EVERY_MS: u64 = 6 * 60 * 60 * 1000;
/// From putting the text on the pasteboard to sending the paste keys:
/// [`toolcrab_platform::PASTE_DELAY`] in the clock's milliseconds.
pub const PASTE_DELAY_MS: u64 = toolcrab_platform::PASTE_DELAY.as_millis() as u64;
/// From the paste keys to putting back what the pasteboard held before the copy:
/// [`toolcrab_platform::keeper::RESTORE_DELAY`] in the clock's milliseconds.
pub const RESTORE_DELAY_MS: u64 = toolcrab_platform::keeper::RESTORE_DELAY.as_millis() as u64;
/// From the Enter of a paste-and-send to the put-back: a busy app may read the pasteboard late,
/// and its queued Enter would send what it reads. Ours.
pub const RESTORE_AFTER_SEND_MS: u64 = 3_000;
/// The longest the controller waits without looking at the clock: a real wait does not pass
/// while the machine sleeps, the wall clock does.
const MAX_WAIT: Duration = Duration::from_secs(60);
/// New random id parts tried when an id is taken.
const ID_TRIES: usize = 16;

/// The activity on the closed island while a dictation records.
pub const ACTIVITY: &str = "dictation.recording";
/// The kind of every dictation notice.
pub const NOTICE: &str = "dictation.done";
/// The UI text keys of the notices.
pub const COPIED: &str = "dictation.notice.copied";
pub const SAVED: &str = "dictation.notice.saved";
pub const EMPTY: &str = "dictation.notice.empty";
pub const FAILED: &str = "dictation.notice.failed";
pub const COPY_FAILED: &str = "dictation.notice.copy_failed";
pub const PASTE_FAILED: &str = "dictation.notice.paste_failed";
/// The notice when an edit in review cannot be saved; the review stays open with it.
pub const SAVE_FAILED: &str = "dictation.notice.save_failed";
/// The notice when a discarded recording, or the cancelled part of one, is still on the disk.
pub const DELETE_FAILED: &str = "dictation.notice.delete_failed";
/// The details of [`COPIED`] when a paste was wanted but did not happen.
pub const NOT_PASTED_ACCESS: &str = "dictation.notice.not_pasted_access";
pub const NOT_PASTED_APP: &str = "dictation.notice.not_pasted_app";
pub const NOT_PASTED_ELEVATED: &str = "dictation.notice.not_pasted_elevated";
/// The detail of [`COPIED`] when a paste from review found its app gone.
pub const NOT_PASTED_GONE: &str = "dictation.notice.not_pasted_gone";
/// The notice when a paste-and-send pasted but another app came to the front before its Enter.
pub const NOT_SENT: &str = "dictation.notice.not_sent";
/// The notice when a paste-and-send pasted but its Enter could not be pressed.
pub const ENTER_FAILED: &str = "dictation.notice.enter_failed";
/// The notice when automatic text actions were due but another action was running.
pub const ACTIONS_BUSY: &str = "dictation.notice.actions_busy";
/// The notice every [`DictationSettings::pause_reminder_ms`] while a recording is paused.
pub const STILL_PAUSED: &str = "dictation.notice.still_paused";
/// The system sound played when speech is heard while paused ([`DictationSettings::pause_sound`]).
pub const HEARD_SOUND: &str = "Tink";
/// The least time from one [`HEARD_SOUND`] to the next within a recording.
pub const HEARD_SOUND_EVERY_MS: u64 = 30_000;
/// For this long after [`HEARD_SOUND`] a rising [`RecEvent::Heard`] is ignored: the open microphone
/// hears the sound itself.
pub const HEARD_SOUND_DEAF_MS: u64 = 1_000;
/// The UI text key of [`ACTIVITY`] while the recording is paused.
pub const PAUSED: &str = "dictation.island.paused";

/// The key of the notice detail that says why a dictation was not pasted.
pub fn not_pasted_text(why: NotPasted) -> &'static str {
    match why {
        NotPasted::NoAccess => NOT_PASTED_ACCESS,
        NotPasted::AppChanged => NOT_PASTED_APP,
    }
}

/// The time, behind a trait so tests move it by hand.
pub trait Clock: Send + Sync {
    /// Unix milliseconds.
    fn now_ms(&self) -> u64;
    /// Milliseconds that only move forward, to measure how long work takes; the real clock's
    /// do not follow changes of the wall clock.
    fn steady_ms(&self) -> u64;
    /// Milliseconds that only move forward, on the clock the system's paste keys measure their
    /// limit by ([`toolcrab_platform::linux::remote_desktop::KEYS_LIMIT`], an `Instant`): a
    /// deadline on it holds across a suspend or a step of the wall clock. [`Self::steady_ms`],
    /// unless a test clock moves them apart.
    fn monotonic_ms(&self) -> u64 {
        self.steady_ms()
    }
    /// Calls `wake` each time the time moves other than by passing (a test clock), so waiting
    /// threads look at it again. The real clock never calls it.
    fn on_jump(&self, wake: Box<dyn Fn() + Send + Sync>) {
        drop(wake);
    }
}

/// The service's clock as a model holder's.
pub(crate) struct HoldClock(pub(crate) Arc<dyn Clock>);

impl toolcrab_engine_kit::Clock for HoldClock {
    fn now_ms(&self) -> u64 {
        self.0.now_ms()
    }

    fn on_jump(&self, wake: Box<dyn Fn() + Send + Sync>) {
        self.0.on_jump(wake);
    }
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis() as u64)
    }

    fn steady_ms(&self) -> u64 {
        static START: OnceLock<Instant> = OnceLock::new();
        u64::try_from(START.get_or_init(Instant::now).elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

/// Opens the audio input for a new recording.
pub trait Microphone: Send {
    fn open(&self) -> Result<Box<dyn Capture>, CaptureError>;
}

/// The default input device through cpal.
pub struct CpalMicrophone;

impl Microphone for CpalMicrophone {
    fn open(&self) -> Result<Box<dyn Capture>, CaptureError> {
        Ok(Box::new(CpalCapture::open()?))
    }
}

/// Opens the audio output for a playback.
pub trait Speaker: Send {
    fn open(&self) -> Result<Box<dyn Output>, OutputError>;
}

/// The default output device through cpal.
pub struct CpalSpeaker;

impl Speaker for CpalSpeaker {
    fn open(&self) -> Result<Box<dyn Output>, OutputError> {
        Ok(Box::new(CpalOutput::open()?))
    }
}

/// Loads the recognizer from a model file and the speech detector from the VAD file.
pub trait Engines: Send + Sync {
    #[expect(
        clippy::type_complexity,
        reason = "the recognizer and its speech detector load in one step and stay a pair behind one lock"
    )]
    fn load(&self, model: &Path, vad: &Path)
    -> Result<(Box<dyn Recognizer>, Box<dyn Vad>), String>;
}

/// Whisper and its Silero detector.
pub struct WhisperEngines;

impl Engines for WhisperEngines {
    fn load(
        &self,
        model: &Path,
        vad: &Path,
    ) -> Result<(Box<dyn Recognizer>, Box<dyn Vad>), String> {
        let rec = Whisper::new(model).map_err(|error| error.to_string())?;
        let vad = WhisperVad::new(vad).map_err(|error| error.to_string())?;
        Ok((Box::new(rec), Box::new(vad)))
    }
}

/// Where notices and the recording activity go.
pub trait Glances: Send {
    fn notice(&self, notice: Notice);
    fn set_activity(&self, activity: Activity);
    fn clear_activity(&self, id: &'static str);
}

impl Glances for Notifier {
    fn notice(&self, notice: Notice) {
        Notifier::notice(self, notice);
    }

    fn set_activity(&self, activity: Activity) {
        Notifier::set_activity(self, activity);
    }

    fn clear_activity(&self, id: &'static str) {
        Notifier::clear_activity(self, id);
    }
}

/// Keeps the machine from sleeping while a dictation records.
pub trait KeepAwake: Send {
    /// `true` at the start of a recording, `false` at its end; never twice in a row the same.
    fn hold(&self, on: bool);
    /// Called every [`KEEP_AWAKE_CHECK_MS`] of a recording: a keep-awake that ended by itself is
    /// logged and taken again.
    fn check(&self);
}

/// Tells whether the Bluetooth headset that plays is in its call mode because its own
/// microphone records; it is already quieter then, so other apps are not lowered as well.
pub trait CallMode: Send {
    /// `input`: the recording's device ([`Capture::device_id`]); `None` when unknown.
    fn on(&self, input: Option<&str>) -> bool;
    /// `wake` is called when what [`Self::on`] gives changed by itself (an answer that came aside);
    /// by default it never does.
    fn on_change(&mut self, _wake: Wake) {}
}

/// Called on another thread when something changed by itself.
pub type Wake = Box<dyn Fn() + Send>;

/// [`toolcrab_platform::headset_call_mode`].
pub struct SystemCallMode;

impl CallMode for SystemCallMode {
    fn on(&self, input: Option<&str>) -> bool {
        toolcrab_platform::headset_call_mode(input)
    }
}

/// The system's [`CallMode`]: asked aside on Linux, where the check talks to the sound server,
/// which can stall; macOS reads cheap device properties at once.
pub fn system_call_mode() -> Box<dyn CallMode> {
    if cfg!(target_os = "linux") {
        Box::new(AskedAside::new(SystemCallMode))
    } else {
        Box::new(SystemCallMode)
    }
}

/// A random id part from the standard library's hasher keys and the time.
pub fn random_part() -> u16 {
    use std::hash::BuildHasher;
    std::collections::hash_map::RandomState::new().hash_one(SystemTime::now()) as u16
}

/// What the service takes from outside.
pub struct Deps {
    /// The feature's data folder ([`Store`]).
    pub root: PathBuf,
    /// Where the model files are ([`toolcrab_speech::models`]).
    pub models: PathBuf,
    pub microphone: Box<dyn Microphone>,
    pub speaker: Box<dyn Speaker>,
    pub engines: Box<dyn Engines>,
    pub fetch: Arc<dyn Fetch>,
    pub outlet: Box<dyn Outlet>,
    pub clock: Arc<dyn Clock>,
    /// The random part of a new id ([`store::new_id`]).
    pub random: Box<dyn FnMut() -> u16 + Send>,
    pub glances: Box<dyn Glances>,
    pub keep_awake: Box<dyn KeepAwake>,
    /// Lowers other apps while a dictation records ([`DictationSettings::duck_level`]).
    pub ducking: Ducking,
    /// Keeps `ducking` off while a headset plays in its call mode.
    pub call_mode: Box<dyn CallMode>,
    /// Plays [`HEARD_SOUND`].
    pub sounder: Box<dyn Sounder>,
    /// The language model of the text actions, told whether the chosen text model is there
    /// ([`Rewriter::model_present`]).
    pub rewriter: Arc<dyn Rewriter>,
    /// The app's text model service (its files, downloads and memory).
    pub text: TextService,
    /// The machine's memory in bytes, for the speech model advice; `None` when unknown.
    pub memory: Option<u64>,
    /// The app's one voice at a time: a recording holds a [`RecordingOn`], the probe hushes any
    /// voice, the replay takes the floor.
    pub arbiter: Arbiter,
}

/// Why the microphone does not give what it should; cleared by the next start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MicProblem {
    /// The opening of the recording is silent: muted, the wrong device or no permission. The
    /// recording goes on.
    Silent,
    /// The system has no input device; nothing was recorded.
    NoDevice,
    /// The device failed; the recording, if any, stopped and keeps what it has.
    Failed(String),
    /// The recording could not be written further; it stopped and keeps what it has.
    DiskFull,
}

/// Why the last playback did not start or stopped early; cleared by the next one that starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpeakerProblem {
    /// The system has no output device.
    NoDevice,
    /// The device failed to open or while playing.
    Failed(String),
}

/// The playback in progress. Its position is [`DictationHandle::play_position`], outside the
/// snapshot so it never changes the snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Playing {
    /// The dictation whose recording plays.
    pub id: String,
    /// The length of its audio file, the end of the position. Audio lost to a gap is not in
    /// the file, so this may be shorter than the time the recording ran.
    pub duration_ms: u64,
}

/// A "say the phrase" capture ([`DictationHandle::probe_start`]): heard and decoded once, never a
/// dictation, never delivered, its audio deleted however it ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    /// Counts the probes of this run of the service from 1, so a view tells a result from an
    /// earlier one's.
    pub seq: u64,
    /// Who started it, by an id of the starter's making: only they take its result.
    pub owner: Option<u64>,
    pub state: ProbeState,
}

/// The last probe start that named an owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeAsked {
    pub owner: u64,
    /// Refused because another probe ran, which stays in [`Snapshot::probe`].
    pub refused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeState {
    /// The microphone is open.
    Listening,
    Decoding,
    /// The text the model heard, as it heard it: no voice command acts, no replacement applies.
    Heard(String),
    /// No speech was heard.
    Nothing,
    Failed(ProbeFailure),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeFailure {
    /// A dictation records or is being decoded.
    Busy,
    /// The speech model is not there.
    NoModel,
    Mic(MicProblem),
    /// A file failed.
    Fault(Fault),
    Decode(Failure),
}

/// A probe ends this long after its start at the latest: 6 s. Ours.
pub const PROBE_MAX_MS: u64 = 6_000;
/// A probe ends once its draft has words and this much non-speech after them: 700 ms, past the
/// 500 ms after which Silero closes a span. Ours.
pub const PROBE_SILENCE: u32 = SAMPLE_RATE * 7 / 10;
/// A probe's draft is made each time its recording grew this much: 250 ms. Ours.
pub const PROBE_STEP: u32 = SAMPLE_RATE / 4;
/// The id the worker's reports of a probe carry; never a dictation id ([`store::parse_id`]).
const PROBE: &str = "probe";

/// What the views and the status commands show.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Snapshot {
    /// Newest first.
    pub dictations: Vec<Dictation>,
    /// The id of the dictation that records.
    pub recording: Option<String>,
    /// The recording is paused ([`DictationHandle::pause`]); `None` while it writes or nothing
    /// records.
    pub paused: Option<PausedView>,
    /// It started with Toolcrab itself in front, so there is nothing to paste it into
    /// ([`review::ending`]).
    pub recording_in_toolcrab: bool,
    /// A draft of the recording's words after its text so far, replaced by their chunk; empty
    /// without one.
    pub preview: String,
    /// A language heard in a dictation that is not among the chosen ones
    /// ([`toolcrab_speech::language::hint`]), to suggest adding. It stays until that language is
    /// chosen, `language_hint` is turned off, [`DictationHandle::dismiss_language_hint`] or a new
    /// dictation starts (a continuation does not); not kept across restarts of the service.
    pub language_hint: Option<LangCode>,
    /// The id of the chosen model.
    pub model_id: &'static str,
    pub model: ModelState,
    /// The full size of every file not yet complete, of the chosen model and the speech detector; 0
    /// when both are there. A half-written file counts whole, though the next
    /// [`DictationHandle::model_download`] goes on from its part.
    pub to_fetch: u64,
    /// The catalog models whose file is on the disk, the chosen one too, in catalog order.
    pub downloaded: Vec<&'static str>,
    pub mic: Option<MicProblem>,
    /// What plays; at most one at a time.
    pub playing: Option<Playing>,
    pub speaker: Option<SpeakerProblem>,
    /// The saved dictations are loaded; false before and after the service runs.
    pub loaded: bool,
    /// Every tag with its use count, most used first, then by name.
    pub tags: Vec<TagUse>,
    /// The replacements applied to each new chunk and draft, in the user's order.
    pub replacements: Vec<Replacement>,
    /// The [`heard`](Replacement::heard) of each built-in pair switched off, lowercase
    /// ([`builtin::states`]).
    pub builtin_off: Vec<String>,
    /// The setting `builtin_replacements`: the built-in pairs apply.
    pub builtin_on: bool,
    /// The user's phrases of the voice commands, in the order added; they act beside the
    /// built-in ones while `voice_commands` is on.
    pub voice_phrases: Vec<UserPhrase>,
    /// The user's own voice commands, in the order added; they act as `voice_phrases` do.
    pub voice_commands: Vec<OwnCommandRow>,
    /// The last probe, until the next one or its cancel.
    pub probe: Option<Probe>,
    pub probe_asked: Option<ProbeAsked>,
    /// The dictation in review ([`AfterStop::Review`]); `None` after a restart.
    pub review: Option<Review>,
    /// The line the panel shows after a quiet stop, until its time is up, the next start or
    /// [`DictationHandle::note_close`].
    pub saved_note: Option<SavedNote>,
    /// The text actions the chosen text model is offered: the built-in ones, then the user's
    /// ([`actions::offered`]).
    pub actions: Vec<Action>,
    /// Whether text actions can run; [`RewriterState::Absent`]: they are not offered.
    pub rewriter: RewriterState,
    /// The text action at work; at most one in the app.
    pub action: Option<Running>,
    /// The last text action that gave no text, until the next run; not kept across restarts.
    pub action_failure: Option<ActionFailure>,
    pub text_model: TextModels,
    /// [`Deps::memory`].
    pub memory: Option<u64>,
    /// Changes whenever `dictations` changes, also across restarts of the service, and only
    /// then; so a view rebuilds its rows only when this differs.
    pub revision: u64,
    /// What went wrong with a dictation since the service started and is not handled yet,
    /// oldest first: a decode while the dictation stays Failed, a copy until its text is copied
    /// or pasted. Gone with the dictation; never one from an earlier run.
    pub troubles: Vec<Trouble>,
}

/// A dictation that went wrong ([`Snapshot::troubles`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trouble {
    pub id: String,
    pub why: Why,
    /// When, in unix ms.
    pub at_ms: u64,
}

/// What went wrong with a dictation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// It was not decoded.
    Decode(Failure),
    /// Its text could not be put on the clipboard, so it was neither copied nor pasted.
    Copy,
}

/// A paused recording as the views show it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PausedView {
    /// When it paused, in unix ms.
    pub since_ms: u64,
    /// The microphone hears speech now ([`RecEvent::Heard`]).
    pub heard: bool,
}

/// An own voice command as the views show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnCommandRow {
    pub command: OwnCommand,
    /// Its Stop names a text action that is not there any more: it only stops.
    pub action_missing: bool,
}

/// What a change of an own voice command gives; `None` keeps that part.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandChange {
    pub id: String,
    pub name: Option<String>,
    pub phrases: Option<Vec<String>>,
    pub effect: Option<Effect>,
}

/// The last [`Snapshot::revision`] given out in this process.
static REVISION: AtomicU64 = AtomicU64::new(0);

/// Why a call changed nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Refused(Refusal),
    /// Stop or discard while nothing records.
    NotRecording,
    /// No dictation has this id.
    Unknown(String),
    /// No tag has this name or id.
    UnknownTag(String),
    /// A tag name that cannot be used.
    TagName(NameError),
    /// A rename or delete of the built-in tag ([`tags::PROMPT`]).
    SystemTag,
    /// A filter for untagged dictations that also names tags.
    UntaggedWithTags,
    /// A replacement that cannot be used.
    Replacement(EntryError),
    /// No built-in replacement has these heard words, or no built-in name is this.
    UnknownBuiltin(String),
    /// A phrase of the user's for a voice command that cannot be used.
    VoicePhrase(PhraseError),
    /// An own voice command that cannot be added or changed.
    VoiceCommand(CommandError),
    /// A switch of the built-in pairs that names both the heard words and the name.
    HeardAndWritten,
    /// A model file that is not to be deleted.
    Model(ModelRefusal),
    /// Copy or paste of a dictation without text.
    NoText,
    /// A recording could not start.
    Mic(MicProblem),
    /// A playback could not start.
    Speaker(SpeakerProblem),
    /// A playback asked to start at or after the end of the audio, `duration_ms` long.
    PastEnd {
        duration_ms: u64,
    },
    /// The system refused (a file, the pasteboard).
    Failed(Fault),
    /// [`Self::Failed`] whose reason is in the log already: who gets it does not log it again.
    Logged(Fault),
    /// A probe while a dictation records or is being decoded, or while another probe runs.
    Busy,
    /// A probe without the speech model.
    NoModel,
    /// A review call for a dictation that is not in review.
    NoReview(String),
    /// A review call other than a close while its paste is under way.
    Pasting,
    /// A review call while its continuation records or is decoded ([`ReviewState::Continuing`]).
    Continuing,
    /// A continuation while the review's text counts down to its send ([`ReviewState::Sending`]).
    Sending,
    /// A text action that cannot be added or changed, or is not there.
    Action(ActionError),
    /// A text action run without an action.
    NoActionGiven,
    /// A translation with no language to translate into ([`DictationSettings::translate_target`]).
    NoTargetLanguage,
    /// A text action while another runs, or a change of the text it works on.
    ActionRunning,
    /// A text action without the language model ([`RewriterState::Absent`]).
    NoRewriter,
    /// The service has shut down.
    Stopped,
    /// The text model service is stopped: the Text module is off.
    TextOff,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(refusal) => refusal.fmt(f),
            Self::NotRecording => f.write_str("no dictation is recording"),
            Self::Unknown(id) => write!(f, "no dictation {id}"),
            Self::UnknownTag(tag) => write!(f, "no tag {tag}"),
            Self::TagName(NameError::Empty) => f.write_str("the tag name is empty"),
            Self::TagName(NameError::TooLong) => write!(
                f,
                "the tag name is longer than {} characters",
                tags::MAX_CHARS
            ),
            Self::TagName(NameError::Taken(name)) => write!(f, "a tag {name} exists"),
            Self::SystemTag => f.write_str("the built-in tag cannot be renamed or deleted"),
            Self::UntaggedWithTags => f.write_str("untagged dictations have no tags to match"),
            Self::Replacement(EntryError::Empty) => f.write_str("the heard words are empty"),
            Self::Replacement(EntryError::HeardTooLong) => write!(
                f,
                "the heard words are longer than {} characters",
                replacements::MAX_HEARD_CHARS
            ),
            Self::Replacement(EntryError::WrittenTooLong) => write!(
                f,
                "the written text is longer than {} characters",
                replacements::MAX_WRITTEN_CHARS
            ),
            Self::Replacement(EntryError::Same) => {
                f.write_str("the written text is the heard words")
            }
            Self::UnknownBuiltin(heard) => write!(f, "no built-in replacement {heard}"),
            Self::VoicePhrase(PhraseError::Empty) => f.write_str("the phrase has no words"),
            Self::VoicePhrase(PhraseError::TooLong) => write!(
                f,
                "the phrase is longer than {} characters",
                voice::MAX_PHRASE_CHARS
            ),
            Self::VoicePhrase(PhraseError::TooShort) => f.write_str("the phrase is one short word"),
            Self::VoicePhrase(PhraseError::Taken(other)) => {
                write!(f, "the phrase says {} already", other.key())
            }
            Self::VoicePhrase(PhraseError::TakenByOwn(name)) => {
                write!(f, "the phrase says your command {name} already")
            }
            Self::VoicePhrase(PhraseError::Twice) => {
                f.write_str("the command has this phrase already")
            }
            Self::VoiceCommand(CommandError::Phrase(phrase, error)) => {
                write!(f, "{phrase}: ")?;
                Self::VoicePhrase(error.clone()).fmt(f)
            }
            Self::VoiceCommand(CommandError::EmptyName) => f.write_str("the command has no name"),
            Self::VoiceCommand(CommandError::NameTooLong) => write!(
                f,
                "the command name is longer than {} characters",
                voice::MAX_NAME_CHARS
            ),
            Self::VoiceCommand(CommandError::NoPhrase) => f.write_str("the command has no phrase"),
            Self::VoiceCommand(CommandError::EmptyText) => {
                f.write_str("the text to insert is empty")
            }
            Self::VoiceCommand(CommandError::TextTooLong) => write!(
                f,
                "the text to insert is longer than {} characters",
                voice::MAX_TEXT_CHARS
            ),
            Self::VoiceCommand(CommandError::Unknown(id)) => write!(f, "no voice command {id}"),
            Self::HeardAndWritten => f.write_str("both the heard words and the name are given"),
            Self::Model(refusal) => refusal.fmt(f),
            Self::NoText => f.write_str("the dictation has no text"),
            Self::Mic(MicProblem::NoDevice) => f.write_str("no microphone"),
            Self::Mic(MicProblem::Failed(why)) => write!(f, "the microphone failed: {why}"),
            Self::Mic(problem) => write!(f, "the microphone: {problem:?}"),
            Self::Speaker(SpeakerProblem::NoDevice) => f.write_str("no audio output"),
            Self::Speaker(SpeakerProblem::Failed(why)) => {
                write!(f, "the audio output failed: {why}")
            }
            Self::PastEnd { duration_ms } => {
                write!(f, "the recording is only {duration_ms} ms long")
            }
            Self::Failed(fault) | Self::Logged(fault) => fault.fmt(f),
            Self::Busy => f.write_str("a dictation or another probe is under way"),
            Self::NoModel => f.write_str("the speech model is not there"),
            Self::NoReview(id) => write!(f, "dictation {id} is not in review"),
            Self::Pasting => f.write_str("the text is being pasted"),
            Self::Continuing => f.write_str("more words are being recorded into the text"),
            Self::Sending => f.write_str("the text is about to be sent"),
            Self::Action(error) => write!(f, "text action: {error:?}"),
            Self::NoActionGiven => f.write_str("no text action given"),
            Self::NoTargetLanguage => f.write_str("no language to translate into"),
            Self::ActionRunning => f.write_str("a text action is running"),
            Self::NoRewriter => f.write_str("the text model is not there"),
            Self::Stopped => f.write_str("dictation is not running"),
            Self::TextOff => f.write_str("the text module is off"),
        }
    }
}

impl std::error::Error for Error {}

impl Error {
    /// [`Self::Failed`] as [`Self::Logged`], once its reason is in the log; any other error as it
    /// is.
    ///
    /// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
    fn logged(self) -> Self {
        match self {
            Self::Failed(fault) => Self::Logged(fault),
            other => other,
        }
    }
}

impl From<Refusal> for Error {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}

impl From<toolcrab_text_service::service::Refused> for Error {
    fn from(refused: toolcrab_text_service::service::Refused) -> Self {
        use toolcrab_text_service::service::Refused;
        match refused {
            Refused::Stopped => Self::TextOff,
            Refused::Downloading => Self::Model(ModelRefusal::Downloading),
            Refused::Failed(why) => Self::Failed(Fault::other(why.detail)),
        }
    }
}

/// What `toggle` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Toggled {
    /// A recording started with this id.
    Started(String),
    /// The recording with this id stopped.
    Stopped(String),
}

pub type OnChange = Arc<dyn Fn() + Send + Sync>;

type Reply<T> = Sender<Result<T, Error>>;

enum Call {
    Start(Reply<String>),
    Toggle(Reply<Toggled>),
    /// The ending, whether an agent calls.
    Stop(Ending, bool, Reply<String>),
    StopQuietly(Reply<String>),
    Pause(Reply<()>),
    Resume(Reply<()>),
    NoteClose(Reply<()>),
    Discard(Reply<()>),
    /// The id, whether an agent calls.
    Retry(String, bool, Reply<()>),
    RetryFailed(bool, Reply<usize>),
    Delete(String, Reply<()>),
    Copy(String, Reply<()>),
    Paste(String, Reply<()>),
    Edit(String, String, Reply<bool>),
    /// Id, the edited text, whether Enter follows the paste.
    ReviewPaste(String, Option<String>, bool, Reply<()>),
    ReviewCopy(String, Option<String>, Reply<()>),
    ReviewClose(String, Option<String>, Reply<()>),
    ReviewHold(String, Reply<bool>),
    /// Id, the edited text, the caret in it.
    ReviewContinue(String, Option<String>, Option<usize>, Reply<()>),
    Play(String, Option<u64>, Reply<Playing>),
    PlayStop(Reply<Option<String>>),
    TagAdd(String, String, Reply<Tag>),
    TagRemove(String, String, Reply<()>),
    TagRename(String, String, Reply<Tag>),
    TagDelete(String, Reply<Tag>),
    ReplacementAdd(String, String, Reply<Replacement>),
    ReplacementRemove(String, Reply<Option<Replacement>>),
    /// The folded heard words of built-in pairs, switched together.
    ReplacementBuiltin(Vec<String>, bool, Reply<()>),
    VoicePhraseAdd(Command, String, Reply<UserPhrase>),
    VoicePhraseRemove(Command, String, Reply<Option<UserPhrase>>),
    VoiceCommandAdd(String, Vec<String>, Effect, Reply<OwnCommand>),
    VoiceCommandUpdate(CommandChange, Reply<OwnCommand>),
    VoiceCommandRemove(String, Reply<Option<OwnCommand>>),
    DeletePrompts(Reply<usize>),
    DismissHint(Reply<()>),
    Download(Reply<()>),
    Cancel(Reply<()>),
    ModelDelete(String, Reply<bool>),
    TextDownload(ModelKind, Reply<()>),
    TextCancel(Reply<()>),
    /// Takes the text service's status after a change made on the caller's thread.
    TextLook(Reply<()>),
    Settings(Box<DictationSettings>, Reply<()>),
    ProbeStart(Option<u64>, Reply<u64>),
    ProbeStop(Option<u64>, Reply<()>),
    ProbeCancel(Option<u64>, Reply<()>),
    /// Id, the chain of action ids, the edited text.
    ActionRun(
        String,
        Vec<String>,
        Option<String>,
        Option<String>,
        Reply<()>,
    ),
    ActionCancel(Reply<bool>),
    Undo(String, Reply<()>),
    ActionAdd(String, String, Reply<Action>),
    /// Action id, the new name, the new instruction.
    ActionUpdate(String, Option<String>, Option<String>, Reply<Action>),
    ActionReset(String, Reply<Action>),
    ActionRemove(String, Reply<Action>),
    #[cfg(test)]
    Inject(RecEvent, Reply<()>),
    /// How many troubles are noted, those the snapshot leaves out included.
    #[cfg(test)]
    NotedTroubles(Reply<usize>),
}

enum Msg {
    Call(Call),
    Rec {
        id: String,
        event: RecEvent,
    },
    Work(Report),
    /// Of the speech model's download.
    Progress {
        done: u64,
        total: u64,
    },
    Downloaded(Result<(), DownloadError>),
    /// The text service's status changed.
    TextHeld,
    /// Playback `seq` ended by itself.
    Played {
        seq: u64,
        end: PlayEnd,
    },
    /// A replay's sound was stopped: by the service, or by the arbiter for another voice.
    Silenced,
    /// From the thread of text action step `seq`.
    Rewrite {
        seq: u64,
        event: RewriteEvent,
    },
    /// The clock jumped.
    Tick,
    /// The keys of [`Phase::Answer`] may have their answer.
    KeysAnswered,
    /// What [`CallMode::on`] gives changed by itself.
    CallModeChanged,
    /// Whether the review's window is on screen ([`DictationHandle::review_on_screen`]).
    ReviewOnScreen(bool),
    Shutdown(Sender<()>),
}

/// The recording's times in unix ms.
#[derive(Debug, Clone, Copy)]
struct Timing {
    /// Its start, moved later by each pause once it resumes.
    started_at: u64,
    paused_since: Option<u64>,
}

/// How long a recording started at `started_at` has run at `now`, all in unix ms: it stands
/// still from `paused_since` on. A clock set back never gives more than `now` does.
fn elapsed_ms(now: u64, started_at: u64, paused_since: Option<u64>) -> u64 {
    paused_since
        .unwrap_or(now)
        .min(now)
        .saturating_sub(started_at)
}

/// When the next "still paused" notice of a pause `since` is due, every `every` ms: the first
/// such time after `now`; `None` for `every` 0.
fn next_reminder(since: u64, every: u64, now: u64) -> Option<u64> {
    (every > 0).then(|| since + (now.saturating_sub(since) / every + 1) * every)
}

struct Shared {
    snapshot: Mutex<Snapshot>,
    /// `None` from the shutdown on.
    on_change: Mutex<Option<Vec<OnChange>>>,
    meter: Mutex<Option<Meter>>,
    /// `None` while nothing records.
    timing: Mutex<Option<Timing>>,
    /// Where the playback is; `None` while nothing plays.
    position: Mutex<Option<Position>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Shared {
    fn publish(&self, snapshot: Snapshot) {
        self.store(snapshot);
        let on_change = lock(&self.on_change).clone();
        for on_change in on_change.into_iter().flatten() {
            on_change();
        }
    }

    /// [`Self::publish`] for the last time: the callbacks hear it with [`DictationHandle::runs`]
    /// false already, then they are dropped.
    fn publish_last(&self, snapshot: Snapshot) {
        let on_change = lock(&self.on_change).take();
        self.store(snapshot);
        for on_change in on_change.into_iter().flatten() {
            on_change();
        }
    }

    fn store(&self, mut snapshot: Snapshot) {
        let mut current = lock(&self.snapshot);
        snapshot.revision = if current.dictations == snapshot.dictations && current.revision != 0 {
            current.revision
        } else {
            REVISION.fetch_add(1, Ordering::Relaxed) + 1
        };
        *current = snapshot;
    }
}

/// Cheap-to-clone access to the running service. The changing calls wait for the controller and
/// return what it made of them; [`Self::snapshot`], [`Self::bands`], [`Self::elapsed`] and
/// [`Self::play_position`] do not wait.
#[derive(Clone)]
pub struct DictationHandle {
    calls: Sender<Msg>,
    shared: Arc<Shared>,
    clock: Arc<dyn Clock>,
    text: TextService,
    thread: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl DictationHandle {
    /// Starts the controller and the worker. The saved dictations are loaded on the controller
    /// thread: the first snapshot with [`Snapshot::loaded`] follows soon. Runs until
    /// [`Self::shutdown`].
    pub fn start(deps: Deps, settings: DictationSettings) -> Result<Self> {
        let (calls, inbox) = mpsc::channel();
        let shared = Arc::new(Shared {
            snapshot: Mutex::default(),
            on_change: Mutex::new(Some(Vec::new())),
            meter: Mutex::new(None),
            timing: Mutex::new(None),
            position: Mutex::new(None),
        });
        let clock = deps.clock.clone();
        let tick = calls.clone();
        clock.on_jump(Box::new(move || {
            let _ = tick.send(Msg::Tick);
        }));
        let worker = Worker::start(deps.engines, clock.clone(), calls.clone())?;
        let rewriter = deps.rewriter;
        let text = deps.text;
        let held = calls.clone();
        let text_subscription = text.subscribe(move || {
            let _ = held.send(Msg::TextHeld);
        });
        let mut call_mode = deps.call_mode;
        let changed = calls.clone();
        call_mode.on_change(Box::new(move || {
            let _ = changed.send(Msg::CallModeChanged);
        }));
        let mut controller = Controller {
            store: Store::new(deps.root),
            models: deps.models,
            microphone: deps.microphone,
            speaker: deps.speaker,
            fetch: deps.fetch,
            outlet: deps.outlet,
            clock: deps.clock,
            random: deps.random,
            glances: deps.glances,
            keep_awake: deps.keep_awake,
            ducking: deps.ducking.holder(),
            call_mode,
            sounder: deps.sounder,
            settings,
            remembered: Remembered::default(),
            list: Vec::new(),
            tags: Vec::new(),
            replacements: Vec::new(),
            builtin_off: Vec::new(),
            voice_phrases: Vec::new(),
            voice_commands: Vec::new(),
            matcher: Matcher::default(),
            stale: Vec::new(),
            recording: None,
            draft_stop: None,
            probe: None,
            probe_asked: None,
            probe_seq: 0,
            slow_drafts: Vec::new(),
            language_hint: None,
            queue: VecDeque::new(),
            current: None,
            resume: None,
            model: ModelState::Missing,
            to_fetch: 0,
            downloaded: Vec::new(),
            downloads: Downloads::default(),
            text: text.clone(),
            text_subscription: Some(text_subscription),
            text_models: TextModels::default(),
            memory: deps.memory,
            mic: None,
            playback: None,
            arbiter: deps.arbiter,
            play_seq: 0,
            speaker_problem: None,
            pending: None,
            handovers: VecDeque::new(),
            answer: None,
            answer_asked: 0,
            kept: None,
            put_back_at: None,
            review: None,
            review_on_screen: true,
            saved_note: None,
            notes_closed: HashSet::new(),
            unsaved: RefCell::default(),
            rewriter,
            saved_actions: SavedActions::default(),
            rewriting: None,
            rewrite_seq: 0,
            action_failure: None,
            troubles: Vec::new(),
            retention_at: 0,
            dirty: true,
            worker: Some(worker),
            tx: calls.clone(),
            shared: shared.clone(),
        };
        let thread = thread::Builder::new()
            .name("toolcrab-dictation".into())
            .spawn(move || controller.run(&inbox))?;
        Ok(Self {
            calls,
            shared,
            clock,
            text,
            thread: Arc::new(Mutex::new(Some(thread))),
        })
    }

    /// Downloads the file of text model `kind`; nothing when it is there or coming. Another text
    /// model's download stops (its part is kept) and this one follows. [`Error::TextOff`] while the
    /// Text module is off.
    pub fn text_model_download(&self, kind: ModelKind) -> Result<(), Error> {
        self.call(|reply| Call::TextDownload(kind, reply))
    }

    /// Stops the text model's download; the part kept on disk lets the next one resume.
    pub fn text_model_cancel(&self) -> Result<(), Error> {
        self.call(Call::TextCancel)
    }

    /// Deletes the file of text model `kind`, the chosen one too, after taking it out of memory
    /// (waits for an answer that runs); `false` when it was not there. Refused while it downloads,
    /// and as [`Error::TextOff`] while the Text module is off.
    ///
    /// Decision record: `docs/adr/0088-model-choice-and-deletion.md`.
    pub fn text_model_delete(&self, kind: ModelKind) -> Result<bool, Error> {
        let deleted = self.text.delete(kind).map_err(Error::from);
        let _ = self.call(Call::TextLook);
        deleted
    }

    fn call<T>(&self, call: impl FnOnce(Reply<T>) -> Call) -> Result<T, Error> {
        let (reply, answer) = mpsc::channel();
        self.calls
            .send(Msg::Call(call(reply)))
            .map_err(|_| Error::Stopped)?;
        answer.recv().map_err(|_| Error::Stopped)?
    }

    /// Starts a recording when none runs, else stops it.
    pub fn toggle(&self) -> Result<Toggled, Error> {
        self.call(Call::Toggle)
    }

    /// Starts a recording; its id.
    pub fn start_recording(&self) -> Result<String, Error> {
        self.call(Call::Start)
    }

    /// Stops the recording; its id. It is decoded once the model is there.
    pub fn stop(&self) -> Result<String, Error> {
        self.stop_to(Ending::AsSet, false)
    }

    /// Stops the recording to end as `ending` says, as an own command's [`Effect::Stop`] with that
    /// ending does; its id. For an `agent`'s call it ends as [`StopWith::for_agent`] says.
    pub fn stop_to(&self, ending: Ending, agent: bool) -> Result<String, Error> {
        self.call(|reply| Call::Stop(ending, agent, reply))
    }

    /// Stops the recording to keep it without handing it on: it is decoded and stays in the
    /// list, but nothing is pasted, copied or announced, no review stays open and no text action
    /// runs. A continuation keeps its merged text; a new dictation with no words is deleted with
    /// its audio once decoded.
    pub fn stop_quietly(&self) -> Result<String, Error> {
        self.call(Call::StopQuietly)
    }

    /// Pauses the recording: the microphone stays open but nothing is written, and what was
    /// recorded so far is decoded. Stop, a quiet stop and discard work as ever; a paused
    /// recording that is already paused stays so.
    pub fn pause(&self) -> Result<(), Error> {
        self.call(Call::Pause)
    }

    /// Writes the paused recording again, into the same dictation; what was heard meanwhile is
    /// dropped. Nothing happens while it writes.
    pub fn resume(&self) -> Result<(), Error> {
        self.call(Call::Resume)
    }

    /// Closes the panel's line about the last quiet stop ([`Snapshot::saved_note`]) before its time
    /// is up.
    pub fn note_close(&self) -> Result<(), Error> {
        self.call(Call::NoteClose)
    }

    /// Stops the recording and deletes the dictation with its folder; of a continuation only the
    /// new part goes. What cannot be deleted is [`Error::Logged`] and shows [`DELETE_FAILED`]: the
    /// recording has ended all the same, and its dictation is as the next start would make it
    /// ([`recovery::decide`]), to be deleted again.
    pub fn discard(&self) -> Result<(), Error> {
        self.call(Call::Discard)
    }

    /// Queues a failed dictation again from where it stopped. For an `agent`'s call its delivery is
    /// pinned as [`StopWith::for_agent`] says: never with Enter.
    pub fn retry(&self, id: &str, agent: bool) -> Result<(), Error> {
        self.call(|reply| Call::Retry(id.into(), agent, reply))
    }

    /// Queues again every dictation whose decode failed in this run ([`Snapshot::troubles`]), as
    /// [`Self::retry`] does; how many.
    pub fn retry_failed(&self, agent: bool) -> Result<usize, Error> {
        self.call(|reply| Call::RetryFailed(agent, reply))
    }

    /// Deletes a dictation with its folder; one that records is discarded, one being decoded is
    /// aborted. When its folder cannot be deleted, both end as [`Self::discard`] says; only one that
    /// recorded shows the notice, any other is [`Error::Failed`].
    pub fn delete(&self, id: &str) -> Result<(), Error> {
        self.call(|reply| Call::Delete(id.into(), reply))
    }

    /// Puts the text of a dictation on the pasteboard.
    pub fn copy(&self, id: &str) -> Result<(), Error> {
        self.call(|reply| Call::Copy(id.into(), reply))
    }

    /// Copies the text of a dictation and sends the paste keys [`PASTE_DELAY_MS`] later.
    pub fn paste(&self, id: &str) -> Result<(), Error> {
        self.call(|reply| Call::Paste(id.into(), reply))
    }

    /// Replaces the text of a Done dictation with `text` trimmed at both ends; whether it changed.
    /// Its chunks keep the recognized text and [`Dictation::edited_at`] is set. Its send preview is
    /// held, as [`Self::review_hold`] does.
    ///
    /// Decision record: `docs/adr/0076-dictation-delivery.md`.
    pub fn edit(&self, id: &str, text: &str) -> Result<bool, Error> {
        self.call(|reply| Call::Edit(id.into(), text.into(), reply))
    }

    /// Pastes the dictation in review into the app it started in: `text`, when given, is saved
    /// first as an edit (as [`Self::edit`] does, refused the same way); the text is copied, the app
    /// is brought to the front, then the paste keys and, with `send`, an Enter follow
    /// ([`ReviewState::Pasting`]). The review ends once they are sent, or stays
    /// [`ReviewState::Failed`] with the text on the clipboard. Where [`Review::can_paste`] is false
    /// it copies and closes instead. Refused with [`Error::ActionRunning`] while a text action
    /// works on it.
    pub fn review_paste(&self, id: &str, text: Option<&str>, send: bool) -> Result<(), Error> {
        self.call(|reply| Call::ReviewPaste(id.into(), text.map(Into::into), send, reply))
    }

    /// Saves `text` as [`Self::review_paste`] does, copies the text and ends the review.
    pub fn review_copy(&self, id: &str, text: Option<&str>) -> Result<(), Error> {
        self.call(|reply| Call::ReviewCopy(id.into(), text.map(Into::into), reply))
    }

    /// Ends the review without pasting, also one whose paste is under way; `text`, when given and
    /// not the same, is saved first; one that cannot be written ([`Error::Failed`], with
    /// [`SAVE_FAILED`] shown) keeps the review open. A close before the text is done that cannot be
    /// written says the same but ends the review; a restart may forget it. The dictation stays;
    /// automatic actions at work on it are cancelled and it is not delivered.
    pub fn review_close(&self, id: &str, text: Option<&str>) -> Result<(), Error> {
        self.call(|reply| Call::ReviewClose(id.into(), text.map(Into::into), reply))
    }

    /// Says whether the review's window is on screen (on at start): hidden, a
    /// [`ReviewState::Sending`] is held for good ([`ReviewState::Open`]), and a paste-and-send that
    /// ends while hidden opens no countdown. Does not wait.
    pub fn review_on_screen(&self, on: bool) {
        let _ = self.calls.send(Msg::ReviewOnScreen(on));
    }

    /// Stops the countdown of [`ReviewState::Sending`]: the review becomes [`ReviewState::Open`].
    /// Whether one ran; refused as [`Self::review_paste`] is for a dictation not in review.
    pub fn review_hold(&self, id: &str) -> Result<bool, Error> {
        self.call(|reply| Call::ReviewHold(id.into(), reply))
    }

    /// Records more words into Done dictation `id`, the one in review or, while no review is open,
    /// any (its review then opens), appended to its audio and chunks: `text` (the field's text;
    /// `None`: the dictation's) is saved first as the edit, unless empty, and the new words go into
    /// it at `at`, a byte offset in `text` (`None`, past the end or off a char boundary: the end;
    /// [`dictation::insert`]) once decoded. Meanwhile it records like a start
    /// ([`Snapshot::recording`], Stop, Cancel) and the review is [`ReviewState::Continuing`]; a
    /// Cancel keeps the text as it was. Then the review is [`ReviewState::Open`]: nothing is
    /// pasted, sent or rewritten by itself. Where the review panel cannot show, no review opens and
    /// a text that got new words is delivered once decoded. Refused while anything records, for
    /// another dictation than the one in review, for one not Done, during a paste or a send
    /// countdown, while a text action works on it and once its audio is gone.
    pub fn review_continue(
        &self,
        id: &str,
        text: Option<&str>,
        at: Option<usize>,
    ) -> Result<(), Error> {
        self.call(|reply| Call::ReviewContinue(id.into(), text.map(Into::into), at, reply))
    }

    /// Plays the recording of dictation `id` from `from_ms` (0 when `None`) to its end,
    /// stopping any other playback; refused while a dictation records.
    pub fn play(&self, id: &str, from_ms: Option<u64>) -> Result<Playing, Error> {
        self.call(|reply| Call::Play(id.into(), from_ms, reply))
    }

    /// Stops the playback; the id of the dictation that played, `None` when nothing did.
    pub fn play_stop(&self) -> Result<Option<String>, Error> {
        self.call(Call::PlayStop)
    }

    /// Where the playback is on the audio file's timeline ([`Playing::duration_ms`] is its end);
    /// `None` while nothing plays.
    pub fn play_position(&self) -> Option<Duration> {
        let position = lock(&self.shared.position).clone()?;
        let ms = u64::from(position.sample()) * 1000 / u64::from(SAMPLE_RATE);
        Some(Duration::from_millis(ms))
    }

    /// Every tag with its use count, as [`Snapshot::tags`].
    pub fn tags(&self) -> Vec<TagUse> {
        self.read_snapshot(|snapshot| snapshot.tags.clone())
    }

    /// Puts the tag `name` (found ignoring case, else made) on dictation `id`; the tag. Nothing
    /// changes when it is there already.
    pub fn tag_add(&self, id: &str, name: &str) -> Result<Tag, Error> {
        self.call(|reply| Call::TagAdd(id.into(), name.into(), reply))
    }

    /// Takes the tag `name_or_id` off dictation `id`, when it has it; the tag stays.
    pub fn tag_remove(&self, id: &str, name_or_id: &str) -> Result<(), Error> {
        self.call(|reply| Call::TagRemove(id.into(), name_or_id.into(), reply))
    }

    /// Gives the tag `name_or_id` the name `name`, refused when another tag has it and for the
    /// built-in tag ([`Error::SystemTag`]); the tag.
    pub fn tag_rename(&self, name_or_id: &str, name: &str) -> Result<Tag, Error> {
        self.call(|reply| Call::TagRename(name_or_id.into(), name.into(), reply))
    }

    /// Deletes the tag `name_or_id` and takes it off every dictation, refused for the built-in tag
    /// ([`Error::SystemTag`]); the tag it was.
    pub fn tag_delete(&self, name_or_id: &str) -> Result<Tag, Error> {
        self.call(|reply| Call::TagDelete(name_or_id.into(), reply))
    }

    /// The replacements, as [`Snapshot::replacements`].
    pub fn replacements(&self) -> Vec<Replacement> {
        self.read_snapshot(|snapshot| snapshot.replacements.clone())
    }

    /// Adds `heard → written` ([`replacements::add`]): a `heard` that is there (ignoring case) gets
    /// the new pair in its place; the entry. It applies from the next chunk on.
    pub fn replacement_add(&self, heard: &str, written: &str) -> Result<Replacement, Error> {
        self.call(|reply| Call::ReplacementAdd(heard.into(), written.into(), reply))
    }

    /// Removes the replacement of `heard` (ignoring case); the one removed, `None` when none
    /// had it.
    pub fn replacement_remove(&self, heard: &str) -> Result<Option<Replacement>, Error> {
        self.call(|reply| Call::ReplacementRemove(heard.into(), reply))
    }

    /// Switches the built-in pair of `heard` (ignoring case) on or off; the pair.
    /// [`Error::UnknownBuiltin`] for heard words no built-in pair has.
    pub fn replacement_builtin(&self, heard: &str, on: bool) -> Result<Replacement, Error> {
        let e = builtin::find(heard).ok_or_else(|| Error::UnknownBuiltin(heard.into()))?;
        self.switch_builtin(&[e], on)?;
        Ok(e.clone())
    }

    /// Switches every built-in pair that writes `written` ([`builtin::named`]) on or off at once;
    /// those pairs. [`Error::UnknownBuiltin`] for a name no built-in pair writes.
    pub fn replacement_builtin_name(
        &self,
        written: &str,
        on: bool,
    ) -> Result<Vec<Replacement>, Error> {
        let pairs = builtin::named(written);
        if pairs.is_empty() {
            return Err(Error::UnknownBuiltin(written.into()));
        }
        self.switch_builtin(&pairs, on)?;
        Ok(pairs.into_iter().cloned().collect())
    }

    /// The user's phrases of the voice commands, as [`Snapshot::voice_phrases`].
    pub fn voice_phrases(&self) -> Vec<UserPhrase> {
        self.read_snapshot(|snapshot| snapshot.voice_phrases.clone())
    }

    /// Adds `phrase` for `command` ([`voice::add`]); the entry. It acts from the next chunk on.
    pub fn voice_phrase_add(&self, command: Command, phrase: &str) -> Result<UserPhrase, Error> {
        self.call(|reply| Call::VoicePhraseAdd(command, phrase.into(), reply))
    }

    /// Removes the user's `phrase` of `command` ([`voice::remove`]); the one removed, `None` when
    /// the command has no such phrase of the user's.
    pub fn voice_phrase_remove(
        &self,
        command: Command,
        phrase: &str,
    ) -> Result<Option<UserPhrase>, Error> {
        self.call(|reply| Call::VoicePhraseRemove(command, phrase.into(), reply))
    }

    /// The user's own voice commands, as [`Snapshot::voice_commands`].
    pub fn voice_commands(&self) -> Vec<OwnCommandRow> {
        self.read_snapshot(|snapshot| snapshot.voice_commands.clone())
    }

    /// Adds an own voice command ([`voice::command_add`]) with a new id; refused for a Stop whose
    /// action is not there. It acts from the next chunk on.
    pub fn voice_command_add(
        &self,
        name: &str,
        phrases: &[String],
        effect: Effect,
    ) -> Result<OwnCommand, Error> {
        self.call(|reply| Call::VoiceCommandAdd(name.into(), phrases.to_vec(), effect, reply))
    }

    /// Changes an own voice command as [`Self::voice_command_add`] checks it; the command now.
    pub fn voice_command_update(&self, change: CommandChange) -> Result<OwnCommand, Error> {
        self.call(|reply| Call::VoiceCommandUpdate(change, reply))
    }

    /// Removes own voice command `id`; the one removed, `None` when there is none.
    pub fn voice_command_remove(&self, id: &str) -> Result<Option<OwnCommand>, Error> {
        self.call(|reply| Call::VoiceCommandRemove(id.into(), reply))
    }

    fn switch_builtin(&self, pairs: &[&Replacement], on: bool) -> Result<(), Error> {
        let keys = pairs.iter().map(|e| replacements::fold(&e.heard)).collect();
        self.call(|reply| Call::ReplacementBuiltin(keys, on, reply))
    }

    /// Deletes every Done dictation with the built-in tag ([`tags::PROMPT`]), with its folder; how
    /// many. A playback of one stops first.
    pub fn delete_prompts(&self) -> Result<usize, Error> {
        self.call(Call::DeletePrompts)
    }

    /// Clears [`Snapshot::language_hint`]; a later dictation may raise one again. To never get one,
    /// turn the `language_hint` setting off.
    pub fn dismiss_language_hint(&self) -> Result<(), Error> {
        self.call(Call::DismissHint)
    }

    /// Downloads what the chosen model still needs; nothing when it is there or coming.
    pub fn model_download(&self) -> Result<(), Error> {
        self.call(Call::Download)
    }

    /// Stops a download; the part kept on disk lets the next one resume.
    pub fn model_cancel(&self) -> Result<(), Error> {
        self.call(Call::Cancel)
    }

    /// Deletes the file of model `id` ([`model_files::delete`]); `false` when it was not there.
    pub fn model_delete(&self, id: &str) -> Result<bool, Error> {
        let id = id.to_string();
        self.call(|reply| Call::ModelDelete(id, reply))
    }

    /// Takes new settings: another model is looked for (a download of the old one stops),
    /// another `audio_days` or `prompt_days` applies at once.
    pub fn apply_settings(&self, settings: DictationSettings) -> Result<(), Error> {
        self.call(|reply| Call::Settings(Box::new(settings), reply))
    }

    /// Opens the microphone for a probe ([`Probe`]) of `owner`; its `seq`. It ends on a pause after
    /// speech, [`Self::probe_stop`] or [`PROBE_MAX_MS`], then decodes once in the chosen languages.
    /// Refused while a dictation records or is being decoded and without the model, which also
    /// stands in [`Snapshot::probe`] as its failure, and while another probe runs
    /// ([`Snapshot::probe_asked`]).
    pub fn probe_start(&self, owner: Option<u64>) -> Result<u64, Error> {
        self.call(|reply| Call::ProbeStart(owner, reply))
    }

    /// Ends the listening of `owner`'s probe (`None`: of any) now; what was heard so far is
    /// decoded.
    pub fn probe_stop(&self, owner: Option<u64>) -> Result<(), Error> {
        self.call(|reply| Call::ProbeStop(owner, reply))
    }

    /// Ends `owner`'s probe (`None`: any) and clears [`Snapshot::probe`]; nothing when there is
    /// none.
    pub fn probe_cancel(&self, owner: Option<u64>) -> Result<(), Error> {
        self.call(|reply| Call::ProbeCancel(owner, reply))
    }

    /// Every text action, as [`Snapshot::actions`].
    pub fn actions(&self) -> Vec<Action> {
        self.read_snapshot(|snapshot| snapshot.actions.clone())
    }

    /// Runs the text actions `chain` in order on the text of Done dictation `id`, each on the
    /// result before ([`Snapshot::action`]); `text`, when given, is saved first as [`Self::edit`]
    /// does and is the text the first works on. Each result replaces the text and keeps the one
    /// before for [`Self::undo`]; a failure ([`Snapshot::action_failure`]) or a cancel stops the
    /// chain and keeps the results so far. Refused while another runs, without the language model,
    /// for an unknown action and for a dictation without text. `to` is the language code
    /// `translate` writes in this run; without it `[dictation] translate_to` decides, and a chain
    /// with `translate` and no language to write is refused with [`Error::NoTargetLanguage`]. The
    /// send preview of `id` is held, as [`Self::review_hold`] does.
    pub fn action_run(
        &self,
        id: &str,
        chain: &[String],
        text: Option<&str>,
        to: Option<&str>,
    ) -> Result<(), Error> {
        let chain = chain.to_vec();
        self.call(|reply| {
            Call::ActionRun(
                id.into(),
                chain,
                text.map(Into::into),
                to.map(Into::into),
                reply,
            )
        })
    }

    /// Cancels the text action at work and the rest of its chain: its text is dropped, the
    /// results before stay. Whether one ran.
    pub fn action_cancel(&self) -> Result<bool, Error> {
        self.call(Call::ActionCancel)
    }

    /// Gives dictation `id` the text before its last text action, or its last edit after one,
    /// back; refused when there is none and while an action works on it. Its send preview is held,
    /// as [`Self::review_hold`] does.
    pub fn undo(&self, id: &str) -> Result<(), Error> {
        self.call(|reply| Call::Undo(id.into(), reply))
    }

    /// Adds a text action of the user's; the action.
    pub fn action_add(&self, name: &str, instruction: &str) -> Result<Action, Error> {
        self.call(|reply| Call::ActionAdd(name.into(), instruction.into(), reply))
    }

    /// Changes the name and the instruction given of text action `action`; a built-in one
    /// takes only an instruction. The action.
    pub fn action_update(
        &self,
        action: &str,
        name: Option<&str>,
        instruction: Option<&str>,
    ) -> Result<Action, Error> {
        let (name, instruction) = (name.map(Into::into), instruction.map(Into::into));
        self.call(|reply| Call::ActionUpdate(action.into(), name, instruction, reply))
    }

    /// Gives built-in text action `action` its shipped instruction back; the action.
    pub fn action_reset(&self, action: &str) -> Result<Action, Error> {
        self.call(|reply| Call::ActionReset(action.into(), reply))
    }

    /// Deletes text action `action` of the user's; the one deleted.
    pub fn action_remove(&self, action: &str) -> Result<Action, Error> {
        self.call(|reply| Call::ActionRemove(action.into(), reply))
    }

    pub fn snapshot(&self) -> Snapshot {
        lock(&self.shared.snapshot).clone()
    }

    /// `read` of the latest snapshot without copying it; `read` must not call the handle.
    pub fn read_snapshot<R>(&self, read: impl FnOnce(&Snapshot) -> R) -> R {
        read(&lock(&self.shared.snapshot))
    }

    /// Adds a callback, called on the controller thread after each change of the snapshot; keep
    /// it short. The shutdown is the last change it hears, then it is dropped; one added later is
    /// dropped at once.
    pub fn on_change(&self, callback: impl Fn() + Send + Sync + 'static) {
        if let Some(on_change) = lock(&self.shared.on_change).as_mut() {
            on_change.push(Arc::new(callback));
        }
    }

    /// False once a [`Self::shutdown`] ended the service, whoever asked for it; never waits for the
    /// controller.
    pub fn runs(&self) -> bool {
        lock(&self.shared.on_change).is_some()
    }

    /// The microphone's level per frequency band, lowest first, in dB relative to a full-scale
    /// sine; `f32::NEG_INFINITY` while nothing records.
    pub fn bands(&self) -> [f32; BANDS] {
        lock(&self.shared.meter)
            .as_ref()
            .map_or([f32::NEG_INFINITY; BANDS], Meter::bands)
    }

    /// How long the recording has written, pauses left out; it stands still while paused.
    /// `None` while nothing records.
    pub fn elapsed(&self) -> Option<Duration> {
        let timing = (*lock(&self.shared.timing))?;
        let ms = elapsed_ms(self.clock.now_ms(), timing.started_at, timing.paused_since);
        Some(Duration::from_millis(ms))
    }

    /// How long the recording has been paused; `None` while it writes or nothing records.
    pub fn paused_for(&self) -> Option<Duration> {
        let since = (*lock(&self.shared.timing))?.paused_since?;
        Some(Duration::from_millis(
            self.clock.now_ms().saturating_sub(since),
        ))
    }

    /// Ends the service: a recording stops and stays on disk as recording, a job is aborted and
    /// stays transcribing, so the next start recovers both; a download stops. Waits for the
    /// threads, for a text action at most [`toolcrab_text_service::job::QUIT_WAIT`]; later calls
    /// give [`Error::Stopped`].
    pub fn shutdown(&self) {
        let (reply, done) = mpsc::channel();
        if self.calls.send(Msg::Shutdown(reply)).is_ok() {
            let _ = done.recv();
        }
        if let Some(thread) = lock(&self.thread).take() {
            let _ = thread.join();
        }
    }

    #[cfg(test)]
    fn inject(&self, event: RecEvent) -> Result<(), Error> {
        self.call(|reply| Call::Inject(event, reply))
    }

    #[cfg(test)]
    fn noted_troubles(&self) -> Result<usize, Error> {
        self.call(Call::NotedTroubles)
    }
}

struct Recording {
    id: String,
    recorder: Recorder,
    /// A job during this recording failed: the rest waits for the stop.
    live_off: bool,
    /// The recorded length the last job during the recording went to.
    checked: u32,
    drafts: Drafts,
    /// [`Snapshot::preview`].
    preview: String,
    /// A draft ended with a voice command at this sample: the next job takes every chunk up to
    /// it as final.
    cut_at: Option<u32>,
    /// [`Snapshot::recording_in_toolcrab`].
    in_toolcrab: bool,
    paused: Option<Paused>,
    /// When [`HEARD_SOUND`] last played in this recording, Unix ms.
    sounded_at: Option<u64>,
    /// The microphone's device ([`Capture::device_id`]).
    input: Option<String>,
    /// [`CallMode::on`] said so when last asked; other apps are not lowered.
    call_mode: bool,
    /// When [`CallMode`] was last asked, Unix ms.
    call_checked_at: u64,
    /// When [`KeepAwake`] was last taken or checked, Unix ms.
    awake_checked_at: u64,
    /// The arbiter's recording, ended right after the recorder.
    on_air: RecordingOn,
}

struct Paused {
    /// Unix ms.
    since_ms: u64,
    /// The file's samples at the pause.
    at: u32,
    /// [`PausedView::heard`].
    heard: bool,
    /// When the next [`STILL_PAUSED`] notice is due; `None`: none comes.
    remind_at: Option<u64>,
}

/// Where the next job of dictation `id` goes on from, from its last job's [`Report::Done`].
struct Resume {
    id: String,
    base: u32,
    carry: Carry,
}

/// The job the worker has.
struct Current {
    id: String,
    abort: Arc<AtomicBool>,
    last: bool,
    /// Ends the job's draft ([`Job::draft`]).
    draft: Option<Arc<AtomicBool>>,
}

impl Current {
    fn abort(&self) {
        self.abort.store(true, Ordering::Relaxed);
        self.abort_draft();
    }

    fn abort_draft(&self) {
        if let Some(draft) = &self.draft {
            draft.store(true, Ordering::Relaxed);
        }
    }
}

struct Probing {
    seq: u64,
    owner: Option<u64>,
    state: ProbeState,
    /// Some while it listens.
    recorder: Option<Recorder>,
    started_at: u64,
    /// The recorded length the last draft went to.
    checked: u32,
    /// The length of the recording once it ended, which the decode goes to.
    samples: u32,
    /// The decode was sent.
    sent: bool,
    heard: Vec<String>,
}

struct Playback {
    id: String,
    /// Tells its [`Msg::Played`] from that of an earlier playback.
    seq: u64,
    duration_ms: u64,
    floor: Floor<Replay>,
}

/// The replay's sound on the arbiter's floor; dropping it stops the player and tells the service
/// ([`Msg::Silenced`]), which forgets a playback whose sound is gone.
struct Replay {
    player: Player,
    tx: Sender<Msg>,
}

impl Drop for Replay {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Silenced);
    }
}

struct Controller {
    store: Store,
    models: PathBuf,
    microphone: Box<dyn Microphone>,
    speaker: Box<dyn Speaker>,
    fetch: Arc<dyn Fetch>,
    outlet: Box<dyn Outlet>,
    clock: Arc<dyn Clock>,
    random: Box<dyn FnMut() -> u16 + Send>,
    glances: Box<dyn Glances>,
    keep_awake: Box<dyn KeepAwake>,
    ducking: DuckHold,
    call_mode: Box<dyn CallMode>,
    sounder: Box<dyn Sounder>,
    settings: DictationSettings,
    remembered: Remembered,
    /// Oldest first.
    list: Vec<Dictation>,
    tags: Vec<Tag>,
    replacements: Vec<Replacement>,
    /// [`Snapshot::builtin_off`].
    builtin_off: Vec<String>,
    /// [`Snapshot::voice_phrases`].
    voice_phrases: Vec<UserPhrase>,
    /// The commands of [`Snapshot::voice_commands`].
    voice_commands: Vec<OwnCommand>,
    /// The user's replacements and the built-in pairs that apply, rebuilt when they change.
    matcher: Matcher,
    /// Tag ids that dictation files may still name though no tag has them ([`tags::id_free`]).
    stale: Vec<String>,
    recording: Option<Recording>,
    /// The dictation a draft stopped with a Stop phrase, and the phrase as the draft wrote it: its
    /// final text loses a tail close to it ([`voice::close_tail`]) though the final decode wrote it
    /// differently. Kept until such a tail or the exact phrase is cut, or its last job ends.
    draft_stop: Option<(String, String)>,
    probe: Option<Probing>,
    probe_asked: Option<ProbeAsked>,
    probe_seq: u64,
    /// The models whose drafts were too slow in this run of the service ([`Drafts::took`]).
    slow_drafts: Vec<&'static str>,
    /// [`Snapshot::language_hint`].
    language_hint: Option<LangCode>,
    /// Ids waiting for their final job, in order. While the model is not there no Pending one is
    /// in it, only one whose transcription began while it recorded.
    queue: VecDeque<String>,
    current: Option<Current>,
    resume: Option<Resume>,
    model: ModelState,
    /// [`Snapshot::to_fetch`].
    to_fetch: u64,
    /// [`Snapshot::downloaded`].
    downloaded: Vec<&'static str>,
    /// Of the speech model.
    downloads: Downloads,
    text: TextService,
    /// Sends [`Msg::TextHeld`]; `None` after [`Self::shutdown`].
    text_subscription: Option<Subscription>,
    /// [`TextService::status`] as last taken on this thread: one snapshot never reads two.
    text_models: TextModels,
    /// [`Deps::memory`].
    memory: Option<u64>,
    mic: Option<MicProblem>,
    playback: Option<Playback>,
    arbiter: Arbiter,
    play_seq: u64,
    speaker_problem: Option<SpeakerProblem>,
    /// The paste under way, from a stop, the paste command or review.
    pending: Option<Pending>,
    /// Hand-overs (dictation id, `send`) that came while a paste not from review was under way;
    /// they start in order, each once no such paste is.
    handovers: VecDeque<(String, bool)>,
    /// Where the answer to the keys of [`Phase::Answer`] comes, from the thread that sent them.
    answer: Option<Receiver<anyhow::Result<()>>>,
    /// [`Clock::monotonic_ms`] when those keys were asked for.
    answer_asked: u64,
    /// The copy of the paste under way or just done, with what the pasteboard held before.
    kept: Option<Kept>,
    /// When `kept` goes back on the pasteboard (or it is cleared), once pasted.
    put_back_at: Option<u64>,
    /// [`Snapshot::review`].
    review: Option<Review>,
    /// The review's window is on screen; [`ReviewState::Sending`] exists only then.
    review_on_screen: bool,
    /// [`Snapshot::saved_note`].
    saved_note: Option<SavedNote>,
    /// The dictations whose note the user closed, each until it is decoded or removed: nothing
    /// more is said about them.
    notes_closed: HashSet<String>,
    /// The dictations whose last write failed, each with the reason in the log.
    unsaved: RefCell<HashMap<String, String>>,
    rewriter: Arc<dyn Rewriter>,
    saved_actions: SavedActions,
    rewriting: Option<Rewriting>,
    /// The seq of the last step of a text action.
    rewrite_seq: u64,
    action_failure: Option<ActionFailure>,
    /// [`Snapshot::troubles`], with those handled since.
    troubles: Vec<Trouble>,
    retention_at: u64,
    dirty: bool,
    worker: Option<Worker>,
    tx: Sender<Msg>,
    shared: Arc<Shared>,
}

impl Controller {
    fn run(&mut self, inbox: &Receiver<Msg>) {
        self.look_at_text();
        self.load();
        loop {
            self.due();
            self.live_job();
            self.probe_job();
            self.publish();
            let now = self.clock.now_ms();
            let next = [
                self.pending.as_ref().map(|p| p.at),
                self.put_back_due(),
                self.preview_due(),
                self.note_until(),
                self.rewriting.as_ref().and_then(Rewriting::due),
                Some(self.retention_at),
                self.recording.as_ref().map(|_| now + LIVE_CHECK_MS),
                self.recording
                    .as_ref()
                    .and_then(|r| r.paused.as_ref())
                    .and_then(|p| p.remind_at),
                self.probe
                    .as_ref()
                    .filter(|p| p.recorder.is_some())
                    .map(|p| p.started_at + PROBE_MAX_MS),
            ]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(u64::MAX);
            let wait = Duration::from_millis(next.saturating_sub(now)).min(MAX_WAIT);
            match inbox.recv_timeout(wait) {
                Ok(Msg::Shutdown(reply)) => {
                    self.shutdown();
                    let _ = reply.send(());
                    return;
                }
                Ok(msg) => self.handle(msg),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    fn snapshot(&self, loaded: bool) -> Snapshot {
        Snapshot {
            dictations: self.list.iter().rev().cloned().collect(),
            recording: self.recording.as_ref().map(|r| r.id.clone()),
            paused: self
                .recording
                .as_ref()
                .and_then(|r| r.paused.as_ref())
                .map(|p| PausedView {
                    since_ms: p.since_ms,
                    heard: p.heard,
                }),
            recording_in_toolcrab: self.recording.as_ref().is_some_and(|r| r.in_toolcrab),
            preview: self
                .recording
                .as_ref()
                .map(|r| r.preview.clone())
                .unwrap_or_default(),
            language_hint: self.language_hint.clone(),
            model_id: self.settings.model().id,
            model: self.model.clone(),
            to_fetch: self.to_fetch,
            downloaded: self.downloaded.clone(),
            mic: self.mic.clone(),
            playing: self.playback.as_ref().map(|p| Playing {
                id: p.id.clone(),
                duration_ms: p.duration_ms,
            }),
            speaker: self.speaker_problem.clone(),
            loaded,
            tags: tags::uses(&self.tags, &self.list),
            replacements: self.replacements.clone(),
            builtin_off: self.builtin_off.clone(),
            builtin_on: self.settings.builtin_replacements,
            voice_phrases: self.voice_phrases.clone(),
            voice_commands: self.command_rows(),
            probe: self.probe.as_ref().map(|p| Probe {
                seq: p.seq,
                owner: p.owner,
                state: p.state.clone(),
            }),
            probe_asked: self.probe_asked,
            review: self.review.clone(),
            saved_note: self.saved_note.clone(),
            actions: actions::offered(&self.saved_actions, self.text_models.chosen),
            rewriter: self.rewriter.ready(),
            action: self.rewriting.as_ref().map(Rewriting::running),
            action_failure: self.action_failure.clone(),
            text_model: self.text_models.clone(),
            memory: self.memory,
            revision: 0,
            troubles: self
                .troubles
                .iter()
                .filter(|t| {
                    self.index(&t.id).is_some_and(|i| match t.why {
                        Why::Decode(_) => self.list[i].state == State::Failed,
                        Why::Copy => true,
                    })
                })
                .cloned()
                .collect(),
        }
    }

    /// Reads the saved dictations, recovers the interrupted ones, runs retention and queues
    /// what waits for the model.
    ///
    /// Decision record: `docs/adr/0082-dictation-user-lists.md`.
    fn load(&mut self) {
        self.remove_probe_audio();
        self.remembered = self.store.load_state().unwrap_or_else(|error| {
            log::warn!("dictation state starts empty: {error:#}");
            Remembered::default()
        });
        self.tags = self.store.load_tags().unwrap_or_else(|error| {
            log::warn!("dictation tags start empty: {error:#}");
            Vec::new()
        });
        if tags::with_system(&mut self.tags)
            && let Err(error) = self.store.save_tags(&tags::stored(&self.tags))
        {
            log::error!("cannot save the dictation tags: {error:#}");
        }
        let saved = self.store.load_replacements().unwrap_or_else(|error| {
            log::warn!("dictation replacements start empty: {error:#}");
            Default::default()
        });
        for e in saved.replacements {
            let _ = replacements::add(&mut self.replacements, &e.heard, &e.written);
        }
        for heard in saved.builtin_off {
            if let Some(e) = builtin::find(&heard) {
                let key = replacements::fold(&e.heard);
                if !self.builtin_off.contains(&key) {
                    self.builtin_off.push(key);
                }
            }
        }
        self.rematch();
        let phrases = self.store.load_voice_phrases().unwrap_or_else(|error| {
            log::warn!("the voice phrases start empty: {error:#}");
            Vec::new()
        });
        for p in phrases {
            match voice::add(&mut self.voice_phrases, &[], p.command, &p.phrase) {
                Ok(_) | Err(PhraseError::Twice) => {}
                Err(error) => log::warn!(
                    "the saved voice phrase \"{}\" of {} is skipped: {error:?}",
                    p.phrase,
                    p.command.key()
                ),
            }
        }
        let commands = self.store.load_voice_commands().unwrap_or_else(|error| {
            log::warn!("the own voice commands start empty: {error:#}");
            Vec::new()
        });
        let mut saved_counts: Vec<(String, String, usize)> = Vec::new();
        for c in &commands {
            if !c.id.is_empty() && !saved_counts.iter().any(|(id, ..)| *id == c.id) {
                saved_counts.push((c.id.clone(), c.name.clone(), c.phrases.len()));
            }
        }
        self.voice_commands = voice::loaded(commands, &self.voice_phrases);
        for (id, name, saved) in saved_counts {
            let kept = self
                .voice_commands
                .iter()
                .find(|c| c.id == id)
                .map_or(saved, |c| c.phrases.len());
            if kept < saved {
                log::warn!(
                    "the own voice command \"{name}\" keeps {kept} of its {saved} saved phrases"
                );
            }
        }
        let saved = self.store.load_actions().unwrap_or_else(|error| {
            log::warn!("the text actions start with the built-in ones: {error:#}");
            SavedActions::default()
        });
        self.saved_actions = actions::checked(saved);
        let found = self.store.scan().unwrap_or_else(|error| {
            log::error!("cannot read the dictations: {error:#}");
            Vec::new()
        });
        for found in found {
            let id = found.id.clone();
            match recovery::decide(found) {
                Decision::Keep(d) => self.list.push(d),
                Decision::Save(d) => {
                    self.save(&d);
                    self.list.push(d);
                }
                Decision::Remove => {
                    if let Err(error) = self.store.delete(&id) {
                        log::error!("{error:#}");
                    }
                }
                Decision::Skip => {}
            }
        }
        for d in &mut self.list {
            self.stale.extend(tags::prune(&self.tags, d));
        }
        self.retention();
        self.refresh_model();
    }

    /// Writes the file of a dictation; every write of one that is listed goes through here.
    fn write(&self, d: &Dictation) -> anyhow::Result<()> {
        self.store.save(d)?;
        self.unsaved.borrow_mut().remove(&d.id);
        Ok(())
    }

    /// [`Self::write`] whose failure is only logged: one that repeats for the same reason only
    /// once until a write works.
    ///
    /// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
    fn save(&self, d: &Dictation) {
        if let Err(error) = self.write(d) {
            let why = format!("{error:#}");
            let mut unsaved = self.unsaved.borrow_mut();
            if unsaved.get(&d.id) != Some(&why) {
                log::error!("cannot save dictation {}: {why}", d.id);
                unsaved.insert(d.id.clone(), why);
            }
        }
    }

    fn index(&self, id: &str) -> Option<usize> {
        self.list.iter().position(|d| d.id == id)
    }

    /// Applies `change` to a copy of dictation `id`, writes the copy and only then takes it as
    /// the live item: a refusal or a failed write leaves the item as it was and is the error.
    fn change(
        &mut self,
        id: &str,
        change: impl FnOnce(&mut Dictation) -> Result<(), Refusal>,
    ) -> Result<(), Error> {
        let i = self.index(id).ok_or_else(|| Error::Unknown(id.into()))?;
        let mut next = self.list[i].clone();
        change(&mut next)?;
        self.write(&next)
            .with_context(|| format!("cannot save dictation {id}"))
            .map_err(|error| Error::Failed(Fault::of(error)))?;
        self.list[i] = next;
        self.dirty = true;
        Ok(())
    }

    /// Applies a recording or decoding step to dictation `id` and saves it. The live item keeps
    /// the step when the write fails, which is only logged: the next save writes it.
    fn step(
        &mut self,
        id: &str,
        step: impl FnOnce(&mut Dictation) -> Result<(), Refusal>,
    ) -> Result<(), Error> {
        let i = self.index(id).ok_or_else(|| Error::Unknown(id.into()))?;
        step(&mut self.list[i])?;
        self.save(&self.list[i]);
        self.dirty = true;
        Ok(())
    }

    /// Decision record: `docs/adr/0079-dictation-live-decoding.md`.
    fn handle(&mut self, msg: Msg) {
        self.dirty = true;
        match msg {
            Msg::Call(call) => self.call(call),
            Msg::Rec {
                event: RecEvent::Flushed,
                ..
            } => self.dirty = false,
            Msg::Rec { id, event } if id == PROBE => self.probe_event(event),
            Msg::Rec { id, event } => self.recorder_event(&id, event),
            Msg::Work(report) => self.report(report),
            Msg::Progress { done, total } => {
                self.downloads.progress(done, total);
                self.refresh_model();
            }
            Msg::Downloaded(result) => self.downloaded(result),
            Msg::TextHeld => self.look_at_text(),
            Msg::CallModeChanged => self.hold_ducking(),
            Msg::Played { seq, end } => self.played(seq, end),
            Msg::Silenced => self.silenced(),
            Msg::Rewrite { seq, event } => self.rewrite_event(seq, event),
            Msg::Tick => self.dirty = false,
            Msg::KeysAnswered => self.keys_answer_came(),
            Msg::ReviewOnScreen(on) => self.set_review_on_screen(on),
            Msg::Shutdown(_) => unreachable!("handled by run"),
        }
    }

    /// Runs `call`, publishes the snapshot, then answers: a caller sees its change in
    /// [`DictationHandle::snapshot`] as soon as the call returns.
    ///
    /// Decision record: `docs/adr/0081-dictation-review-and-continuation.md`.
    /// Decision record: `docs/adr/0088-model-choice-and-deletion.md`.
    fn call(&mut self, call: Call) {
        let answer = match call {
            Call::Start(reply) => answer(reply, self.start()),
            Call::Toggle(reply) => {
                let result = if self.recording.is_some() {
                    self.stop(StopWith::default()).map(Toggled::Stopped)
                } else {
                    self.start().map(Toggled::Started)
                };
                answer(reply, result)
            }
            Call::Stop(ending, agent, reply) => {
                let mut with = StopWith {
                    action: None,
                    ending,
                };
                if agent {
                    with = with.for_agent(self.settings.after_stop());
                }
                answer(reply, self.stop(with))
            }
            Call::StopQuietly(reply) => answer(reply, self.stop_quietly()),
            Call::Pause(reply) => answer(reply, self.pause()),
            Call::Resume(reply) => answer(reply, self.resume()),
            Call::NoteClose(reply) => {
                if let Some(note) = &self.saved_note {
                    self.notes_closed.insert(note.id.clone());
                }
                self.note_close();
                answer(reply, Ok(()))
            }
            Call::Discard(reply) => answer(reply, self.discard()),
            Call::Retry(id, agent, reply) => {
                let result = self.retry(&id, agent);
                if result.is_ok() {
                    self.rewait();
                }
                answer(reply, result)
            }
            Call::RetryFailed(agent, reply) => {
                let failed: Vec<String> = self
                    .troubles
                    .iter()
                    .filter(|t| matches!(t.why, Why::Decode(_)))
                    .map(|t| t.id.clone())
                    .collect();
                let retried = failed
                    .iter()
                    .filter(|id| self.retry(id, agent).is_ok())
                    .count();
                if retried > 0 {
                    self.rewait();
                }
                answer(reply, Ok(retried))
            }
            Call::Delete(id, reply) => answer(reply, self.delete(&id)),
            Call::Copy(id, reply) => answer(reply, self.copy(&id, false).map(drop)),
            Call::Paste(id, reply) => {
                let result = self.copy(&id, true).map(|_| {
                    self.deliver_later(Pending {
                        at: self.clock.now_ms() + PASTE_DELAY_MS,
                        phase: Phase::Paste,
                        target: None,
                        dictation: Some(id.clone()),
                        tag: false,
                        send: false,
                        review: false,
                    });
                });
                answer(reply, result)
            }
            Call::Edit(id, text, reply) => {
                let at = self.clock.now_ms();
                let mut changed = false;
                let result = self.not_rewriting(&id).and_then(|()| {
                    self.change(&id, |d| {
                        changed = d.edit(&text, at)?;
                        Ok(())
                    })
                });
                if result.is_ok() {
                    self.review_hold(&id).ok();
                }
                answer(reply, result.map(|()| changed))
            }
            Call::ReviewPaste(id, text, send, reply) => {
                answer(reply, self.review_paste(&id, text.as_deref(), send))
            }
            Call::ReviewCopy(id, text, reply) => {
                let result = self.in_review(&id, false).and_then(|()| {
                    self.review_edit(&id, text.as_deref())?;
                    self.copy(&id, false)
                });
                if result.is_ok() {
                    self.end_review();
                    self.notice_copied(None);
                }
                answer(reply, result.map(drop))
            }
            Call::ReviewClose(id, text, reply) => {
                let mut result = self.in_review(&id, true);
                if result.is_ok() {
                    match self.review_edit(&id, text.as_deref()) {
                        Err(error @ Error::Failed(_)) => result = Err(error),
                        Err(error) => {
                            log::warn!("dictation {id}: the edit in review is dropped: {error}");
                        }
                        Ok(()) => {}
                    }
                }
                let closed = result.is_ok();
                let waiting = self
                    .index(&id)
                    .filter(|&i| closed && self.list[i].state != State::Done);
                if let Some(i) = waiting {
                    result = self.change(&id, |d| {
                        d.quiet = Some(Quiet::ReviewClosed);
                        Ok(())
                    });
                    self.not_saved(&result);
                    self.list[i].quiet = Some(Quiet::ReviewClosed);
                }
                if closed {
                    self.end_review();
                    if self.rewriting.as_ref().is_some_and(|r| r.is_on(&id)) {
                        self.cancel_auto_actions();
                    }
                }
                answer(reply, result)
            }
            Call::ReviewHold(id, reply) => answer(reply, self.review_hold(&id)),
            Call::ReviewContinue(id, text, at, reply) => {
                answer(reply, self.review_continue(&id, text.as_deref(), at))
            }
            Call::Play(id, from_ms, reply) => answer(reply, self.play(&id, from_ms)),
            Call::PlayStop(reply) => answer(reply, Ok(self.stop_playback())),
            Call::TagAdd(id, name, reply) => answer(reply, self.tag_add(&id, &name)),
            Call::TagRemove(id, tag, reply) => answer(reply, self.tag_remove(&id, &tag)),
            Call::TagRename(tag, name, reply) => answer(reply, self.tag_rename(&tag, &name)),
            Call::TagDelete(tag, reply) => answer(reply, self.tag_delete(&tag)),
            Call::ReplacementAdd(heard, written, reply) => {
                let result = self
                    .replacements_add(&[(heard, written)])
                    .map(|mut added| added.remove(0));
                answer(reply, result)
            }
            Call::ReplacementRemove(heard, reply) => {
                let mut next = self.replacements.clone();
                let off = self.builtin_off.clone();
                let result = match replacements::remove(&mut next, &heard) {
                    Some(e) => self.save_replacements(next, off).map(|()| Some(e)),
                    None => Ok(None),
                };
                answer(reply, result)
            }
            Call::ReplacementBuiltin(keys, on, reply) => {
                answer(reply, self.replacement_builtin(&keys, on))
            }
            Call::VoicePhraseAdd(command, phrase, reply) => {
                let mut next = self.voice_phrases.clone();
                let result = voice::add(&mut next, &self.voice_commands, command, &phrase)
                    .map_err(Error::VoicePhrase)
                    .and_then(|p| self.save_voice_phrases(next).map(|()| p));
                answer(reply, result)
            }
            Call::VoicePhraseRemove(command, phrase, reply) => {
                let mut next = self.voice_phrases.clone();
                let result = match voice::remove(&mut next, command, &phrase) {
                    Some(p) => self.save_voice_phrases(next).map(|()| Some(p)),
                    None => Ok(None),
                };
                answer(reply, result)
            }
            Call::VoiceCommandAdd(name, phrases, effect, reply) => {
                let result = self.voice_command_add(&name, &phrases, effect);
                answer(reply, result)
            }
            Call::VoiceCommandUpdate(change, reply) => {
                let result = self.voice_command_update(change);
                answer(reply, result)
            }
            Call::VoiceCommandRemove(id, reply) => {
                let mut next = self.voice_commands.clone();
                let result = match voice::command_remove(&mut next, &id) {
                    Some(c) => self.save_voice_commands(next).map(|()| Some(c)),
                    None => Ok(None),
                };
                answer(reply, result)
            }
            Call::DeletePrompts(reply) => answer(reply, self.delete_prompts()),
            Call::DismissHint(reply) => {
                self.language_hint = None;
                answer(reply, Ok(()))
            }
            Call::Download(reply) => {
                self.start_download();
                answer(reply, Ok(()))
            }
            Call::Cancel(reply) => {
                self.downloads.cancel();
                self.refresh_model();
                answer(reply, Ok(()))
            }
            Call::ModelDelete(id, reply) => {
                let downloading = self.downloads.running();
                let result =
                    model_files::delete(&self.models, &id, self.settings.model().id, downloading);
                self.refresh_model();
                answer(reply, result)
            }
            Call::TextDownload(kind, reply) => {
                let result = self.text.download(kind).map_err(Error::from);
                self.look_at_text();
                answer(reply, result)
            }
            Call::TextCancel(reply) => {
                self.text.cancel();
                self.look_at_text();
                answer(reply, Ok(()))
            }
            Call::TextLook(reply) => {
                self.look_at_text();
                answer(reply, Ok(()))
            }
            Call::Settings(settings, reply) => {
                self.apply(*settings);
                answer(reply, Ok(()))
            }
            Call::ProbeStart(owner, reply) => answer(reply, self.probe_start(owner)),
            Call::ProbeStop(owner, reply) => {
                if self.probe_is_of(owner) {
                    self.probe_listened();
                }
                answer(reply, Ok(()))
            }
            Call::ProbeCancel(owner, reply) => {
                if self.probe_is_of(owner) {
                    self.probe_cancel();
                }
                answer(reply, Ok(()))
            }
            Call::ActionRun(id, chain, text, to, reply) => {
                answer(reply, self.action_run(&id, chain, text.as_deref(), to))
            }
            Call::ActionCancel(reply) => answer(reply, Ok(self.action_cancel())),
            Call::Undo(id, reply) => answer(reply, self.undo(&id)),
            Call::ActionAdd(name, instruction, reply) => {
                answer(reply, self.action_add(&name, &instruction))
            }
            Call::ActionUpdate(action, name, instruction, reply) => {
                let result = self.change_actions(|saved| {
                    actions::update(saved, &action, name.as_deref(), instruction.as_deref())
                });
                answer(reply, result)
            }
            Call::ActionReset(action, reply) => answer(
                reply,
                self.change_actions(|saved| actions::reset(saved, &action)),
            ),
            Call::ActionRemove(action, reply) => answer(
                reply,
                self.change_actions(|saved| actions::remove(saved, &action)),
            ),
            #[cfg(test)]
            Call::NotedTroubles(reply) => answer(reply, Ok(self.troubles.len())),
            #[cfg(test)]
            Call::Inject(event, reply) => {
                let id = self.recording.as_ref().map(|r| r.id.clone());
                let result = id
                    .map(|id| self.recorder_event(&id, event))
                    .ok_or(Error::NotRecording);
                answer(reply, result)
            }
        };
        self.publish();
        answer();
    }

    fn publish(&mut self) {
        if self.dirty {
            self.dirty = false;
            self.shared.publish(self.snapshot(true));
        }
        if let Some(rewriting) = &mut self.rewriting {
            rewriting.let_go();
        }
    }

    /// Decision record: `docs/adr/0076-dictation-delivery.md`.
    fn start(&mut self) -> Result<String, Error> {
        if self.recording.is_some() {
            return Err(Refusal::AlreadyRecording.into());
        }
        self.note_close();
        let now = self.clock.now_ms();
        let in_toolcrab = self.outlet.toolcrab_active();
        let app = self.outlet.frontmost().filter(|_| !in_toolcrab);
        let mut tries = 0;
        let d = loop {
            let id = store::new_id(now, (self.random)());
            let on_disk = self.store.session_dir(&id).is_ok_and(|dir| dir.exists());
            let made = if on_disk {
                Err(Refusal::IdTaken)
            } else {
                dictation::start(&self.list, id, now, app.clone())
            };
            match made {
                Ok(d) => break d,
                Err(Refusal::IdTaken) if tries + 1 < ID_TRIES => tries += 1,
                Err(refusal) => return Err(refusal.into()),
            }
        };
        let (capture, on_air) = self.take_mic()?;
        let audio = self
            .store
            .audio_path(&d.id)
            .map_err(|error| Error::Failed(Fault::of(error)))?;
        self.store
            .save(&d)
            .map_err(|error| Error::Failed(Fault::of(error)))?;
        if let Err(error) = self.record(&d.id, &audio, capture, on_air, None, in_toolcrab) {
            let id = d.id.clone();
            self.list.push(d);
            if let Err(error) = self.remove(&id) {
                log::error!("dictation {id}: not started, and it stays: {error}");
            }
            return Err(error);
        }
        let id = d.id.clone();
        self.list.push(d);
        self.language_hint = None;
        self.end_review();
        self.cancel_auto_actions();
        Ok(id)
    }

    /// The microphone for a dictation, which always wins over a probe, and the arbiter's
    /// recording: any voice stops (the replay too), as the microphone would hear it.
    fn take_mic(&mut self) -> Result<(Box<dyn Capture>, RecordingOn), Error> {
        self.probe_cancel();
        let on_air = self.arbiter.record();
        self.silenced();
        Ok((self.open_mic()?, on_air))
    }

    /// Records `capture` into `audio` for dictation `id`: a new file, or after its first `keep`
    /// samples (a continuation). `in_toolcrab`: [`Snapshot::recording_in_toolcrab`].
    fn record(
        &mut self,
        id: &str,
        audio: &Path,
        capture: Box<dyn Capture>,
        on_air: RecordingOn,
        keep: Option<u32>,
        in_toolcrab: bool,
    ) -> Result<(), Error> {
        let input = capture.device_id();
        let recorder = self.start_recorder(audio, capture, id, keep)?;
        *lock(&self.shared.meter) = Some(recorder.meter());
        *lock(&self.shared.timing) = Some(Timing {
            started_at: self.clock.now_ms(),
            paused_since: None,
        });
        self.glances.set_activity(recording_activity(None));
        self.keep_awake.hold(true);
        self.mic = None;
        let from = keep.unwrap_or(0);
        let mut drafts = self.new_drafts();
        drafts.asked(from);
        self.resume.take_if(|r| r.id == id);
        let what = if keep.is_some() {
            "continued"
        } else {
            "started"
        };
        log::info!("dictation {id}: recording {what}");
        self.recording = Some(Recording {
            id: id.into(),
            recorder,
            live_off: false,
            checked: from,
            drafts,
            preview: String::new(),
            cut_at: None,
            in_toolcrab,
            paused: None,
            sounded_at: None,
            input,
            call_mode: false,
            call_checked_at: 0,
            awake_checked_at: self.clock.now_ms(),
            on_air,
        });
        self.hold_ducking();
        if self.model == ModelState::Ready
            && let Some(worker) = &self.worker
        {
            worker.preload(self.files());
        }
        Ok(())
    }

    /// Holds the settings' ducking level while a recording runs, none while a headset plays in its
    /// call mode ([`CallMode`], asked only with the switch on).
    fn hold_ducking(&mut self) {
        let now = self.clock.now_ms();
        let Some(recording) = self.recording.as_mut() else {
            return;
        };
        let level = self.settings.duck_level();
        let call_mode = level.is_some() && self.call_mode.on(recording.input.as_deref());
        if call_mode != recording.call_mode && level.is_some() {
            let id = &recording.id;
            if call_mode {
                log::debug!(
                    "dictation {id}: other apps stay as they are, the headset is in call mode"
                );
            } else {
                log::debug!("dictation {id}: the headset left call mode, other apps are lowered");
            }
        }
        recording.call_mode = call_mode;
        recording.call_checked_at = now;
        self.ducking.set(level.filter(|_| !call_mode));
    }

    /// Ends the recording on the recorder's side: the file is closed, the activity, the keep
    /// awake, the ducking, the live numbers and the arbiter's recording go. The id and how many
    /// samples the file holds.
    fn end_recording(&mut self) -> Option<(String, u32)> {
        let Recording {
            id,
            recorder,
            on_air,
            ..
        } = self.recording.take()?;
        let flushed = recorder.flushed();
        let stopped = recorder.stop();
        drop(on_air);
        let samples = match stopped {
            Ok(recorded) => recorded.samples,
            Err(error) => {
                log::error!("the recording of {id} ended badly: {error}");
                self.mic.get_or_insert(MicProblem::DiskFull);
                self.store
                    .audio_path(&id)
                    .ok()
                    .and_then(|path| wav::sample_count(&path).ok())
                    .unwrap_or(flushed)
            }
        };
        *lock(&self.shared.meter) = None;
        *lock(&self.shared.timing) = None;
        self.glances.clear_activity(ACTIVITY);
        self.keep_awake.hold(false);
        self.ducking.set(None);
        Some((id, samples))
    }

    /// [`DictationHandle::pause`]. What was written before the pause is cut there
    /// ([`Recording::cut_at`]): its chunks are final and decoded during the pause.
    fn pause(&mut self) -> Result<(), Error> {
        let now = self.clock.now_ms();
        let every = self.settings.pause_reminder_ms();
        let recording = self.recording.as_ref().ok_or(Error::NotRecording)?;
        if recording.paused.is_some() {
            return Ok(());
        }
        let consumed = self
            .index(&recording.id)
            .map_or(0, |i| self.list[i].consumed);
        let recording = self.recording.as_mut().expect("checked above");
        let at = recording.recorder.pause();
        if at > consumed && recording.cut_at.is_none_or(|cut| at > cut) {
            recording.cut_at = Some(at);
        }
        recording.paused = Some(Paused {
            since_ms: now,
            at,
            heard: false,
            remind_at: next_reminder(now, every, now),
        });
        log::info!("dictation {}: paused at sample {at}", recording.id);
        if let Some(timing) = lock(&self.shared.timing).as_mut() {
            timing.paused_since = Some(now);
        }
        self.show_paused();
        Ok(())
    }

    fn resume(&mut self) -> Result<(), Error> {
        let recording = self.recording.as_mut().ok_or(Error::NotRecording)?;
        let Some(paused) = recording.paused.take() else {
            return Ok(());
        };
        recording.recorder.resume();
        log::info!(
            "dictation {}: resumed at sample {}",
            recording.id,
            paused.at
        );
        let now = self.clock.now_ms();
        if let Some(timing) = lock(&self.shared.timing).as_mut() {
            let away = timing
                .paused_since
                .take()
                .map_or(0, |since| now.saturating_sub(since));
            timing.started_at = timing.started_at.saturating_add(away);
        }
        self.show_paused();
        Ok(())
    }

    /// Sets [`ACTIVITY`] as the recording's pause says.
    fn show_paused(&self) {
        let paused = self.recording.as_ref().and_then(|r| r.paused.as_ref());
        self.glances
            .set_activity(recording_activity(paused.map(|p| p.heard)));
    }

    /// Says the paused recording is still paused when that is due, and when it is due next.
    fn remind_paused(&mut self, now: u64) {
        let every = self.settings.pause_reminder_ms();
        let Some(paused) = self.recording.as_mut().and_then(|r| r.paused.as_mut()) else {
            return;
        };
        if !paused.remind_at.is_some_and(|at| at <= now) {
            return;
        }
        paused.remind_at = next_reminder(paused.since_ms, every, now);
        let notice = Notice::new(NOTICE, Glyph::Dictation, Label::key(STILL_PAUSED));
        self.glances.notice(notice);
    }

    /// Stops the recording to end `with` ([`StopWith::default`]: as the button does).
    fn stop(&mut self, with: StopWith) -> Result<String, Error> {
        self.end_with(with, false)
    }

    fn stop_quietly(&mut self) -> Result<String, Error> {
        self.end_with(StopWith::default(), true)
    }

    /// Stops the recording to end `with`, or `quiet`ly ([`DictationHandle::stop_quietly`]).
    ///
    /// Decision record: `docs/adr/0079-dictation-live-decoding.md`.
    /// Decision record: `docs/adr/0081-dictation-review-and-continuation.md`.
    fn end_with(&mut self, with: StopWith, quiet: bool) -> Result<String, Error> {
        let in_toolcrab = self.recording.as_ref().is_some_and(|r| r.in_toolcrab);
        let (id, samples) = self.end_recording().ok_or(Error::NotRecording)?;
        let duration_ms = u64::from(samples) * 1000 / u64::from(SAMPLE_RATE);
        let chunks = self.index(&id).map_or(0, |i| self.list[i].chunks.len());
        log::info!(
            "dictation {id}: recording stopped after {duration_ms} ms, {chunks} chunks decoded"
        );
        let waiting = self.waiting();
        let model = self.settings.model().id;
        let current = self.current.as_ref().filter(|c| c.id == id);
        current.inspect(|c| c.abort_draft());
        let live = current.is_some();
        let mut continued = false;
        let mut after = with.ending.after(self.settings.after_stop());
        self.step(&id, |d| {
            continued = d.continued.is_some();
            after = review::ending(after, in_toolcrab && !continued);
            d.stop(duration_ms, waiting)?;
            d.stopped_by = Some(with.pinned(after));
            d.quiet = quiet.then_some(Quiet::Stopped);
            if live && waiting.is_none() {
                d.take(model)?;
            }
            Ok(())
        })?;
        if waiting.is_none() {
            self.queue.push_back(id.clone());
        }
        if quiet {
            if self.review.as_ref().is_some_and(|r| r.id == id) {
                self.end_review();
            }
            self.note_stopped(&id, continued || waiting.is_some());
        } else if !continued && after.with_panel(self.outlet.panel_offered()) == AfterStop::Review {
            self.open_review(&id, ReviewState::Open, false);
        }
        self.dispatch();
        Ok(id)
    }

    /// Queues failed dictation `id` again; for an `agent` with its delivery pinned
    /// ([`StopWith::for_agent`]). A quiet one stays quiet but is kept from now on, also without
    /// words: it was asked for.
    fn retry(&mut self, id: &str, agent: bool) -> Result<(), Error> {
        let set = self.settings.after_stop();
        self.change(id, |d| {
            d.retry()?;
            if d.quiet.is_some() {
                d.quiet = Some(Quiet::ReviewClosed);
            }
            if agent {
                let with = d.stopped_by.take().unwrap_or_default().for_agent(set);
                d.stopped_by = Some(with);
            }
            Ok(())
        })
    }

    /// Drops the recording: a new dictation goes whole, a continuation only its new part.
    ///
    /// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
    fn discard(&mut self) -> Result<(), Error> {
        let (id, _) = self.end_recording().ok_or(Error::NotRecording)?;
        let from = self
            .index(&id)
            .and_then(|i| self.list[i].continued.as_ref().map(|c| c.from));
        let dropped = match from {
            Some(from) => self.cancel_continuation(&id, from),
            None => self.remove(&id),
        };
        self.not_deleted(&dropped);
        dropped.map_err(Error::logged)
    }

    /// Shows [`DELETE_FAILED`] when `dropped`, the end of a recording to be deleted, failed; its
    /// reason is in the log then.
    fn not_deleted(&self, dropped: &Result<(), Error>) {
        let notice = match dropped {
            Err(Error::Failed(fault)) => failure_notice(DELETE_FAILED, fault),
            Err(Error::Logged(fault)) => error_notice(DELETE_FAILED, fault),
            _ => return,
        };
        self.glances.notice(notice);
    }

    /// The microphone's capture; a failure stands in [`Snapshot::mic`].
    fn open_mic(&mut self) -> Result<Box<dyn Capture>, Error> {
        self.microphone.open().map_err(|error| {
            let problem = match error {
                CaptureError::NoDevice => MicProblem::NoDevice,
                CaptureError::Device(why) => {
                    log::warn!("the microphone does not open: {why}");
                    MicProblem::Failed(why)
                }
            };
            self.mic = Some(problem.clone());
            Error::Mic(problem)
        })
    }

    /// Records `capture` into `audio`, after its first `keep` samples when given; its events come
    /// as [`Msg::Rec`] with `id`.
    fn start_recorder(
        &mut self,
        audio: &Path,
        capture: Box<dyn Capture>,
        id: &str,
        keep: Option<u32>,
    ) -> Result<Recorder, Error> {
        let (events, inbox) = mpsc::channel();
        let started = match keep {
            Some(keep) => Recorder::append(audio, keep, capture, events),
            None => Recorder::start(audio, capture, events),
        };
        let recorder = started.map_err(|error| {
            log::warn!("the recorder does not start: {error}");
            let problem = MicProblem::Failed(error.to_string());
            self.mic = Some(problem.clone());
            Error::Mic(problem)
        })?;
        let tx = self.tx.clone();
        let rec_id = id.to_string();
        let forward = thread::Builder::new()
            .name("toolcrab-dictation-events".into())
            .spawn(move || {
                for event in inbox {
                    let id = rec_id.clone();
                    if tx.send(Msg::Rec { id, event }).is_err() {
                        return;
                    }
                }
            });
        if let Err(error) = forward {
            log::error!("the recorder's events are lost: {error}");
        }
        Ok(recorder)
    }

    /// Whether the probe is `owner`'s; `None` asks for anyone's.
    fn probe_is_of(&self, owner: Option<u64>) -> bool {
        owner.is_none() || self.probe.as_ref().is_some_and(|p| p.owner == owner)
    }

    fn probe_start(&mut self, owner: Option<u64>) -> Result<u64, Error> {
        let refused = self
            .probe
            .as_ref()
            .is_some_and(|p| p.recorder.is_some() || p.state == ProbeState::Decoding);
        if let Some(owner) = owner {
            self.probe_asked = Some(ProbeAsked { owner, refused });
        }
        if refused {
            return Err(Error::Busy);
        }
        self.probe_seq += 1;
        let (seq, started_at) = (self.probe_seq, self.clock.now_ms());
        let (state, recorder, result) = match self.probe_open() {
            Ok(recorder) => (ProbeState::Listening, Some(recorder), Ok(seq)),
            Err(error) => {
                let failure = match &error {
                    Error::Busy => ProbeFailure::Busy,
                    Error::NoModel => ProbeFailure::NoModel,
                    Error::Mic(problem) => ProbeFailure::Mic(problem.clone()),
                    Error::Failed(fault) => {
                        log::warn!("the probe does not start: {fault}");
                        ProbeFailure::Fault(fault.clone())
                    }
                    other => ProbeFailure::Fault(Fault::other(other.to_string())),
                };
                (ProbeState::Failed(failure), None, Err(error))
            }
        };
        self.probe = Some(Probing {
            seq,
            owner,
            state,
            recorder,
            started_at,
            checked: 0,
            samples: 0,
            sent: false,
            heard: Vec::new(),
        });
        result
    }

    /// Decision record: `docs/adr/0077-dictation-errors-and-phrase-probe.md`.
    fn probe_open(&mut self) -> Result<Recorder, Error> {
        let decoding = self.current.as_ref().is_some_and(|c| c.id != PROBE);
        if self.recording.is_some() || decoding {
            return Err(Error::Busy);
        }
        if self.model != ModelState::Ready {
            return Err(Error::NoModel);
        }
        if !self.queue.is_empty() {
            return Err(Error::Busy);
        }
        self.arbiter.hush();
        self.silenced();
        let capture = self.open_mic()?;
        let audio = self.store.probe_path();
        if let Some(dir) = audio.parent() {
            fs::create_dir_all(dir).map_err(|error| {
                let what = format!("cannot make {}", dir.display());
                Error::Failed(Fault::of(anyhow::Error::from(error).context(what)))
            })?;
        }
        let recorder = self
            .start_recorder(&audio, capture, PROBE, None)
            .inspect_err(|_| {
                self.remove_probe_audio();
            })?;
        if let Some(worker) = &self.worker {
            worker.preload(self.files());
        }
        self.mic = None;
        Ok(recorder)
    }

    /// The probe's next job while the worker is free: a draft of its recording each [`PROBE_STEP`]
    /// while it listens ([`Report::Draft`] tells the pause), then one decode of all of it as a
    /// dictation's last chunks.
    fn probe_job(&mut self) {
        let now = self.clock.now_ms();
        if self
            .probe
            .as_ref()
            .is_some_and(|p| p.recorder.is_some() && now >= p.started_at + PROBE_MAX_MS)
        {
            self.probe_listened();
        }
        if self.current.is_some() {
            return;
        }
        let running = self
            .probe
            .as_ref()
            .is_some_and(|p| p.recorder.is_some() || p.state == ProbeState::Decoding);
        if self.model != ModelState::Ready {
            if running {
                self.probe_end(ProbeState::Failed(ProbeFailure::NoModel));
            }
            return;
        }
        let Some(p) = self.probe.as_mut() else { return };
        let (to, last) = match (&p.recorder, &p.state) {
            (Some(recorder), _) => {
                let flushed = recorder.flushed();
                if flushed < p.checked.saturating_add(PROBE_STEP) {
                    return;
                }
                p.checked = flushed;
                (flushed, false)
            }
            (None, ProbeState::Decoding) if !p.sent => {
                p.sent = true;
                (p.samples, true)
            }
            _ => return,
        };
        let abort = Arc::new(AtomicBool::new(false));
        let draft = (!last).then(|| Arc::new(AtomicBool::new(false)));
        let job = Job {
            id: PROBE.into(),
            audio: self.store.probe_path(),
            base: 0,
            from: 0,
            to,
            last,
            files: self.files(),
            policy: self.policy(),
            carry: Carry::default(),
            abort: abort.clone(),
            finals: last,
            draft: draft.clone(),
            drafted_to: 0,
        };
        if let Some(worker) = &self.worker {
            worker.send(job);
        }
        self.current = Some(Current {
            id: PROBE.into(),
            abort,
            last,
            draft,
        });
    }

    /// Ends the probe's listening, at the latest [`PROBE_MAX_MS`] after its start; what it recorded
    /// is decoded next.
    fn probe_listened(&mut self) {
        let Some(p) = self.probe.as_mut() else { return };
        let Some(recorder) = p.recorder.take() else {
            return;
        };
        let flushed = recorder.flushed();
        p.samples = recorder.stop().map_or(flushed, |recorded| recorded.samples);
        p.state = ProbeState::Decoding;
        if let Some(current) = self.current.as_ref().filter(|c| c.id == PROBE) {
            current.abort_draft();
        }
        self.dirty = true;
    }

    /// Ends the probe in `state`: the microphone closes, its job is aborted, its audio deleted.
    fn probe_end(&mut self, state: ProbeState) {
        let Some(p) = self.probe.as_mut() else { return };
        if let Some(recorder) = p.recorder.take() {
            let _ = recorder.stop();
        }
        p.state = state;
        if let Some(current) = self.current.as_ref().filter(|c| c.id == PROBE) {
            current.abort();
        }
        self.remove_probe_audio();
        self.dirty = true;
    }

    fn probe_cancel(&mut self) {
        if self.probe.is_some() {
            self.probe_end(ProbeState::Nothing);
            self.probe = None;
        }
    }

    fn remove_probe_audio(&self) {
        if let Err(error) = fs::remove_file(self.store.probe_path())
            && error.kind() != ErrorKind::NotFound
        {
            log::warn!("cannot delete the probe's audio: {error}");
        }
    }

    /// The microphone's trouble ends a listening probe.
    fn probe_event(&mut self, event: RecEvent) {
        if self.probe.as_ref().is_none_or(|p| p.recorder.is_none()) {
            return;
        }
        let problem = match event {
            RecEvent::Silent => MicProblem::Silent,
            RecEvent::Failed(why) => {
                log::warn!("the microphone failed: {why}");
                MicProblem::Failed(why)
            }
            RecEvent::DiskFull => MicProblem::DiskFull,
            RecEvent::Gap { .. } | RecEvent::Flushed | RecEvent::Heard(_) => return,
        };
        self.mic = Some(problem.clone());
        self.probe_end(ProbeState::Failed(ProbeFailure::Mic(problem)));
    }

    /// A report of the probe's job: its chunks are only collected, so no voice command acts and
    /// no replacement applies.
    fn probe_report(&mut self, report: Report) {
        match report {
            Report::Chunk { chunk, .. } => {
                if let Some(p) = self.probe.as_mut().filter(|p| p.sent) {
                    p.heard.push(chunk.text);
                }
            }
            Report::Draft {
                draft: Some(draft), ..
            } => {
                let words = draft.text.as_deref().is_some_and(|t| !t.trim().is_empty());
                let listening = self.probe.as_ref().is_some_and(|p| p.recorder.is_some());
                if words && listening && draft.silence >= PROBE_SILENCE {
                    self.probe_listened();
                }
            }
            Report::Done { .. } => {
                if self.take_current(PROBE).is_some_and(|c| c.last) {
                    let heard = self
                        .probe
                        .as_ref()
                        .map(|p| toolcrab_speech::filter::join(&p.heard))
                        .unwrap_or_default();
                    self.probe_end(if heard.is_empty() {
                        ProbeState::Nothing
                    } else {
                        ProbeState::Heard(heard)
                    });
                }
            }
            Report::Failed { error, failure, .. } => {
                if self.take_current(PROBE).is_some() {
                    log::warn!("the probe was not decoded: {error}");
                    self.probe_end(ProbeState::Failed(ProbeFailure::Decode(failure)));
                }
            }
            Report::Aborted { .. } => drop(self.take_current(PROBE)),
            Report::Consumed { .. } | Report::Draft { draft: None, .. } => {}
        }
    }

    /// Removes every Done prompt ([`tags::PROMPT`]); how many. One that cannot be removed stays and
    /// the first such error is given once the rest are gone.
    fn delete_prompts(&mut self) -> Result<usize, Error> {
        let ids: Vec<String> = self
            .list
            .iter()
            .filter(|d| d.state == State::Done && d.labels.iter().any(|l| l == tags::PROMPT))
            .map(|d| d.id.clone())
            .collect();
        let mut removed = 0;
        let mut failed = None;
        for id in ids {
            match self.remove(&id) {
                Ok(()) => removed += 1,
                Err(error) => {
                    log::error!("cannot delete dictation {id}: {error}");
                    failed.get_or_insert(error.logged());
                }
            }
        }
        failed.map_or(Ok(removed), Err)
    }

    fn delete(&mut self, id: &str) -> Result<(), Error> {
        if self.recording.as_ref().is_some_and(|r| r.id == id) {
            self.end_recording();
            let removed = self.remove(id);
            self.not_deleted(&removed);
            return removed.map_err(Error::logged);
        }
        if self.index(id).is_none() {
            return Err(Error::Unknown(id.into()));
        }
        self.remove(id)
    }

    /// Aborts the job and the playback of `id`, then deletes its folder and forgets it. One whose
    /// folder stays is kept ([`Self::interrupted`]).
    ///
    /// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
    fn remove(&mut self, id: &str) -> Result<(), Error> {
        if let Some(current) = self.current.as_ref().filter(|c| c.id == id) {
            current.abort();
        }
        if let Some(rewriting) = self.rewriting.as_mut().filter(|r| r.is_on(id)) {
            rewriting.cancel();
        }
        self.stop_playback_of(id);
        if let Err(error) = self.store.delete(id) {
            self.interrupted(id);
            return Err(Error::Failed(Fault::of(error)));
        }
        self.list.retain(|d| d.id != id);
        self.troubles.retain(|t| t.id != id);
        self.notes_closed.remove(id);
        self.unsaved.get_mut().remove(id);
        self.queue.retain(|queued| queued != id);
        self.resume.take_if(|r| r.id == id);
        if self.review.as_ref().is_some_and(|r| r.id == id) {
            self.end_review();
        }
        self.dirty = true;
        Ok(())
    }

    /// Makes of `id`, whose recording or decoding was ended to delete it, what the next start would
    /// ([`recovery::decide`]); one in another state stays as it is.
    fn interrupted(&mut self, id: &str) {
        let Some(i) = self.index(id) else { return };
        if !matches!(self.list[i].state, State::Recording | State::Transcribing) {
            return;
        }
        let left = self.store.left_of(&self.list[i]);
        if let Decision::Keep(d) | Decision::Save(d) = recovery::decide(left) {
            self.save(&d);
            self.list[i] = d;
        }
        self.resume.take_if(|r| r.id == id);
        if self.review.as_ref().is_some_and(|r| r.id == id) {
            self.end_review();
        }
        self.dirty = true;
        self.rewait();
    }

    /// Copies the text of `id`; the text. `for_paste` as in [`Self::put_text`].
    fn copy(&mut self, id: &str, for_paste: bool) -> Result<String, Error> {
        let i = self.index(id).ok_or_else(|| Error::Unknown(id.into()))?;
        let text = self.list[i].text.clone();
        if text.trim().is_empty() {
            return Err(Error::NoText);
        }
        self.put_text(&text, for_paste)
            .map_err(|error| Error::Failed(Fault::other(format!("{error:#}"))))?;
        self.handled(id, false);
        Ok(text)
    }

    /// Puts `text` on the pasteboard. `for_paste`: the paste keys follow, so the text goes
    /// concealed and what the pasteboard held is kept to go back once pasted ([`Self::pasted`]);
    /// not pasted after all, the text stays as a plain copy ([`Self::not_pasted`]).
    fn put_text(&mut self, text: &str, for_paste: bool) -> anyhow::Result<()> {
        if !for_paste {
            self.outlet.copy(text)?;
            self.not_pasted();
            return Ok(());
        }
        let newer = self.outlet.copy_keeping(text)?;
        self.put_back_at = None;
        self.kept = Some(match self.kept.take() {
            Some(earlier) => earlier.carried_over(newer),
            None => newer,
        });
        Ok(())
    }

    /// The paste keys went out at `now`: [`RESTORE_DELAY_MS`] later the kept content goes back, or
    /// the pasteboard is cleared, so the text never stays.
    fn pasted(&mut self, now: u64) {
        self.put_back_at = self.kept.as_ref().map(|_| now + RESTORE_DELAY_MS);
    }

    /// The Enter after the paste went out at `now`: the put-back waits [`RESTORE_AFTER_SEND_MS`].
    fn sent(&mut self, now: u64) {
        if self.put_back_at.is_some() {
            self.put_back_at = Some(now + RESTORE_AFTER_SEND_MS);
        }
    }

    /// [`Self::put_back_at`], unless an Enter is still due after the paste: the put-back never goes
    /// before it.
    fn put_back_due(&self) -> Option<u64> {
        let enter_due = self
            .pending
            .as_ref()
            .is_some_and(|p| matches!(p.phase, Phase::Enter | Phase::Answer { enter: true }));
        self.put_back_at.filter(|_| !enter_due)
    }

    /// What the pasteboard held before the pasted copy goes back now (or it is cleared).
    fn put_back(&mut self) {
        self.put_back_at = None;
        if let Some(kept) = self.kept.take()
            && let Err(error) = self.outlet.put_back(kept)
        {
            log::warn!("the clipboard is not put back after the paste: {error:#}");
        }
    }

    /// No paste follows the copy: its text stays on the pasteboard as a plain copy.
    fn not_pasted(&mut self) {
        self.put_back_at = None;
        if let Some(kept) = self.kept.take()
            && let Err(error) = self.outlet.unconceal(&kept)
        {
            log::warn!("the copy that was not pasted stays concealed: {error:#}");
        }
    }

    fn play(&mut self, id: &str, from_ms: Option<u64>) -> Result<Playing, Error> {
        let i = self.index(id).ok_or_else(|| Error::Unknown(id.into()))?;
        if self.arbiter.recording() {
            return Err(Refusal::AlreadyRecording.into());
        }
        if self.list[i].audio == Audio::Expired {
            return Err(Refusal::NoAudio.into());
        }
        let path = self
            .store
            .audio_path(id)
            .map_err(|error| Error::Failed(Fault::of(error)))?;
        let samples = match wav::sample_count(&path) {
            Ok(samples) => samples,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Err(Refusal::NoAudio.into());
            }
            Err(error) => {
                let error = anyhow::Error::from(error).context("the recording cannot be read");
                return Err(Error::Failed(Fault::of(error)));
            }
        };
        let duration_ms = u64::from(samples) * 1000 / u64::from(SAMPLE_RATE);
        let from_ms = from_ms.unwrap_or(0);
        if from_ms >= duration_ms {
            return Err(Error::PastEnd { duration_ms });
        }
        self.play_seq += 1;
        let seq = self.play_seq;
        let from = u32::try_from(from_ms * u64::from(SAMPLE_RATE) / 1000).unwrap_or(u32::MAX);
        let (speaker, tx) = (&self.speaker, self.tx.clone());
        let taken = self.arbiter.take(Voice::Replay, || {
            let output = speaker.open().map_err(|error| match error {
                OutputError::NoDevice => SpeakerProblem::NoDevice,
                OutputError::Device(why) => SpeakerProblem::Failed(why),
            })?;
            let ended = tx.clone();
            let player = Player::start(&path, from, output, move |end| {
                let _ = ended.send(Msg::Played { seq, end });
            })
            .map_err(|error| SpeakerProblem::Failed(error.to_string()))?;
            Ok(Replay { player, tx })
        });
        self.silenced();
        let floor = match taken {
            Ok(floor) => floor,
            Err(Refused::Recording) => return Err(Refusal::AlreadyRecording.into()),
            Err(Refused::Failed(problem)) => return Err(self.speaker_failed(problem)),
        };
        *lock(&self.shared.position) = floor.with(|r| r.player.position());
        self.playback = Some(Playback {
            id: id.into(),
            seq,
            duration_ms,
            floor,
        });
        self.speaker_problem = None;
        self.dirty = true;
        Ok(Playing {
            id: id.into(),
            duration_ms,
        })
    }

    fn speaker_failed(&mut self, problem: SpeakerProblem) -> Error {
        if let SpeakerProblem::Failed(why) = &problem {
            log::warn!("the audio output failed: {why}");
        }
        self.speaker_problem = Some(problem.clone());
        self.dirty = true;
        Error::Speaker(problem)
    }

    /// Stops the playback; the id of the dictation that played.
    fn stop_playback(&mut self) -> Option<String> {
        let Playback { id, floor, .. } = self.playback.take()?;
        *lock(&self.shared.position) = None;
        floor.stop();
        self.dirty = true;
        Some(id)
    }

    /// Forgets the playback whose sound the arbiter stopped for another voice or a recording.
    fn silenced(&mut self) {
        if self.playback.as_ref().is_some_and(|p| !p.floor.is_on()) {
            self.stop_playback();
        }
    }

    fn stop_playback_of(&mut self, id: &str) {
        if self.playback.as_ref().is_some_and(|p| p.id == id) {
            self.stop_playback();
        }
    }

    /// Playback `seq` reached its end or failed.
    fn played(&mut self, seq: u64, end: PlayEnd) {
        if self.playback.as_ref().is_none_or(|p| p.seq != seq) {
            return;
        }
        self.stop_playback();
        if let PlayEnd::Failed(why) = end {
            log::warn!("the playback stopped: {why}");
            self.speaker_problem = Some(SpeakerProblem::Failed(why));
        }
    }

    fn tag(&self, name_or_id: &str) -> Result<Tag, Error> {
        tags::resolve(&self.tags, name_or_id)
            .cloned()
            .ok_or_else(|| Error::UnknownTag(name_or_id.into()))
    }

    /// The tag `name_or_id`, refused for the built-in one.
    fn user_tag(&self, name_or_id: &str) -> Result<Tag, Error> {
        let tag = self.tag(name_or_id)?;
        if tag.is_system() {
            return Err(Error::SystemTag);
        }
        Ok(tag)
    }

    /// Writes the replacements file, then takes `list` and `builtin_off`.
    fn save_replacements(
        &mut self,
        list: Vec<Replacement>,
        builtin_off: Vec<String>,
    ) -> Result<(), Error> {
        let saved = SavedReplacements {
            replacements: list,
            builtin_off,
        };
        self.store
            .save_replacements(&saved)
            .map_err(|error| Error::Failed(Fault::of(error)))?;
        self.replacements = saved.replacements;
        self.builtin_off = saved.builtin_off;
        self.dirty = true;
        self.rematch();
        Ok(())
    }

    /// Adds each pair ([`replacements::add`]) and writes the file once; the entries, or the first
    /// refusal with nothing written.
    pub(crate) fn replacements_add(
        &mut self,
        pairs: &[(String, String)],
    ) -> Result<Vec<Replacement>, Error> {
        let mut next = self.replacements.clone();
        let added = pairs
            .iter()
            .map(|(heard, written)| replacements::add(&mut next, heard, written))
            .collect::<Result<Vec<_>, _>>()
            .map_err(Error::Replacement)?;
        let off = self.builtin_off.clone();
        self.save_replacements(next, off)?;
        Ok(added)
    }

    /// The pairs `before → after` teaches ([`replacements::learned_names`]) whose heard words no
    /// known pair has (the user's or a built-in one switched on), added to the user's; those added.
    /// A failed write is logged and adds none.
    pub(crate) fn learn_names(&mut self, before: &str, after: &str) -> Vec<Replacement> {
        let builtin = builtin::enabled(self.settings.builtin_replacements, &self.builtin_off);
        let known: HashSet<String> = replacements::merged(&self.replacements, builtin)
            .iter()
            .map(|e| replacements::fold(&e.heard))
            .collect();
        let new: Vec<(String, String)> = replacements::learned_names(before, after)
            .into_iter()
            .filter(|(heard, _)| !known.contains(&replacements::fold(heard)))
            .collect();
        if new.is_empty() {
            return Vec::new();
        }
        self.replacements_add(&new).unwrap_or_else(|error| {
            log::error!("cannot save the learned replacements: {error}");
            Vec::new()
        })
    }

    /// Takes the folded heard words `keys` out of [`Self::builtin_off`] or adds those missing.
    fn replacement_builtin(&mut self, keys: &[String], on: bool) -> Result<(), Error> {
        let mut off = self.builtin_off.clone();
        if on {
            off.retain(|k| !keys.contains(k));
        } else {
            for key in keys {
                if !off.contains(key) {
                    off.push(key.clone());
                }
            }
        }
        if off == self.builtin_off {
            return Ok(());
        }
        self.save_replacements(self.replacements.clone(), off)
    }

    /// Writes the voice phrases file, then takes `phrases`.
    fn save_voice_phrases(&mut self, phrases: Vec<UserPhrase>) -> Result<(), Error> {
        self.store
            .save_voice_phrases(&phrases)
            .map_err(|error| Error::Failed(Fault::of(error)))?;
        self.voice_phrases = phrases;
        self.dirty = true;
        Ok(())
    }

    /// Writes the own voice commands file, then takes `commands`.
    fn save_voice_commands(&mut self, commands: Vec<OwnCommand>) -> Result<(), Error> {
        self.store
            .save_voice_commands(&commands)
            .map_err(|error| Error::Failed(Fault::of(error)))?;
        self.voice_commands = commands;
        self.dirty = true;
        Ok(())
    }

    /// Refuses a Stop whose action is not there.
    fn check_effect(&self, effect: &Effect) -> Result<(), Error> {
        match effect {
            Effect::Stop(StopWith {
                action: Some(action),
                ..
            }) => actions::find(&self.saved_actions, action)
                .map(drop)
                .map_err(Error::Action),
            _ => Ok(()),
        }
    }

    fn voice_command_add(
        &mut self,
        name: &str,
        phrases: &[String],
        effect: Effect,
    ) -> Result<OwnCommand, Error> {
        self.check_effect(&effect)?;
        let id = (0..ID_TRIES)
            .map(|_| voice::new_id((self.random)()))
            .find(|id| !self.voice_commands.iter().any(|c| c.id == *id))
            .ok_or_else(|| Error::Failed(Fault::other("no free voice command id; try again")))?;
        let mut next = self.voice_commands.clone();
        let made = voice::command_add(&mut next, &self.voice_phrases, id, name, phrases, effect)
            .map_err(Error::VoiceCommand)?;
        self.save_voice_commands(next).map(|()| made)
    }

    fn voice_command_update(&mut self, change: CommandChange) -> Result<OwnCommand, Error> {
        if let Some(effect) = &change.effect {
            self.check_effect(effect)?;
        }
        let mut next = self.voice_commands.clone();
        let made = voice::command_update(
            &mut next,
            &self.voice_phrases,
            &change.id,
            change.name.as_deref(),
            change.phrases.as_deref(),
            change.effect,
        )
        .map_err(Error::VoiceCommand)?;
        self.save_voice_commands(next).map(|()| made)
    }

    /// [`Snapshot::voice_commands`].
    fn command_rows(&self) -> Vec<OwnCommandRow> {
        self.voice_commands
            .iter()
            .map(|c| OwnCommandRow {
                action_missing: matches!(
                    &c.effect,
                    Effect::Stop(StopWith { action: Some(a), .. })
                        if actions::find(&self.saved_actions, a).is_err()
                ),
                command: c.clone(),
            })
            .collect()
    }

    /// Prepares [`Self::matcher`] for the user's replacements and the built-in pairs that apply.
    fn rematch(&mut self) {
        let builtin = builtin::enabled(self.settings.builtin_replacements, &self.builtin_off);
        self.matcher = Matcher::new(&replacements::merged(&self.replacements, builtin));
    }

    /// Writes the tags file, then takes `tags`.
    fn save_tags(&mut self, tags: Vec<Tag>) -> Result<(), Error> {
        self.store
            .save_tags(&tags::stored(&tags))
            .map_err(|error| Error::Failed(Fault::of(error)))?;
        self.tags = tags;
        self.dirty = true;
        Ok(())
    }

    /// Writes dictation `i` with `labels`, then takes them.
    fn set_labels(&mut self, i: usize, labels: Vec<String>) -> Result<(), Error> {
        let mut d = self.list[i].clone();
        d.labels = labels;
        tags::prune(&self.tags, &mut d);
        self.write(&d)
            .map_err(|error| Error::Failed(Fault::of(error)))?;
        self.list[i] = d;
        self.dirty = true;
        Ok(())
    }

    fn new_tag_id(&mut self) -> Result<String, Error> {
        for _ in 0..ID_TRIES {
            let id = tags::new_id((self.random)());
            if tags::id_free(&self.tags, &self.stale, &id) {
                return Ok(id);
            }
        }
        Err(Error::Failed(Fault::other("no free tag id; try again")))
    }

    /// The tags file is written before the dictation, so a crash between them leaves at most
    /// an unused tag.
    fn tag_add(&mut self, id: &str, name: &str) -> Result<Tag, Error> {
        let i = self.index(id).ok_or_else(|| Error::Unknown(id.into()))?;
        let tag = match tags::by_name(&self.tags, name) {
            Some(tag) => tag.clone(),
            None => {
                let name = tags::clean(name).map_err(Error::TagName)?;
                let tag = Tag {
                    id: self.new_tag_id()?,
                    name,
                    created_at: self.clock.now_ms(),
                };
                let mut next = self.tags.clone();
                next.push(tag.clone());
                self.save_tags(next)?;
                tag
            }
        };
        if !self.list[i].labels.contains(&tag.id) {
            let mut labels = self.list[i].labels.clone();
            labels.push(tag.id.clone());
            self.set_labels(i, labels)?;
        }
        Ok(tag)
    }

    fn tag_remove(&mut self, id: &str, name_or_id: &str) -> Result<(), Error> {
        let i = self.index(id).ok_or_else(|| Error::Unknown(id.into()))?;
        let tag = self.tag(name_or_id)?;
        if self.list[i].labels.contains(&tag.id) {
            let mut labels = self.list[i].labels.clone();
            labels.retain(|label| *label != tag.id);
            self.set_labels(i, labels)?;
        }
        Ok(())
    }

    fn tag_rename(&mut self, name_or_id: &str, name: &str) -> Result<Tag, Error> {
        let tag = self.user_tag(name_or_id)?;
        let name = tags::clean(name).map_err(Error::TagName)?;
        if let Some(other) = tags::by_name(&self.tags, &name).filter(|other| other.id != tag.id) {
            return Err(Error::TagName(NameError::Taken(other.name.clone())));
        }
        let renamed = Tag { name, ..tag };
        let next = self
            .tags
            .iter()
            .map(|t| {
                if t.id == renamed.id {
                    renamed.clone()
                } else {
                    t.clone()
                }
            })
            .collect();
        self.save_tags(next)?;
        Ok(renamed)
    }

    /// The tags file goes first: once it is written the tag is gone, and the dictations that still
    /// name it after a crash read as without it ([`tags::prune`]).
    fn tag_delete(&mut self, name_or_id: &str) -> Result<Tag, Error> {
        let tag = self.user_tag(name_or_id)?;
        let next = self
            .tags
            .iter()
            .filter(|t| t.id != tag.id)
            .cloned()
            .collect();
        self.save_tags(next)?;
        for i in 0..self.list.len() {
            if self.list[i].labels.contains(&tag.id) {
                let mut labels = self.list[i].labels.clone();
                labels.retain(|label| *label != tag.id);
                if let Err(error) = self.set_labels(i, labels) {
                    log::error!("dictation {}: {error}", self.list[i].id);
                    self.list[i].labels.retain(|label| *label != tag.id);
                    self.stale.push(tag.id.clone());
                }
            }
        }
        Ok(tag)
    }

    fn recorder_event(&mut self, id: &str, event: RecEvent) {
        if self.recording.as_ref().is_none_or(|r| r.id != id) {
            return;
        }
        match event {
            RecEvent::Gap { at, ms } => {
                if let Err(error) = self.step(id, |d| d.gap(Gap { at, ms })) {
                    log::error!("dictation {id}: {error}");
                }
            }
            RecEvent::Silent => self.mic = Some(MicProblem::Silent),
            RecEvent::Heard(on) => self.heard(on),
            RecEvent::Flushed => {}
            RecEvent::DiskFull | RecEvent::Failed(_) => {
                self.mic = Some(match event {
                    RecEvent::Failed(why) => {
                        log::warn!("the microphone failed: {why}");
                        MicProblem::Failed(why)
                    }
                    _ => MicProblem::DiskFull,
                });
                if let Err(error) = self.stop(StopWith::default()) {
                    log::error!("dictation {id}: {error}");
                }
            }
        }
    }

    /// [`RecEvent::Heard`] while paused: the island stirs, and with `pause_sound` a rising edge
    /// plays [`HEARD_SOUND`] at most every [`HEARD_SOUND_EVERY_MS`].
    fn heard(&mut self, on: bool) {
        let now = self.clock.now_ms();
        let Some(recording) = self.recording.as_mut() else {
            return;
        };
        let sounded = recording.sounded_at;
        let Some(paused) = recording.paused.as_mut().filter(|p| p.heard != on) else {
            return;
        };
        let since_sound = sounded.map(|at| now.saturating_sub(at));
        if on && since_sound.is_some_and(|ms| ms < HEARD_SOUND_DEAF_MS) {
            return;
        }
        paused.heard = on;
        if on
            && self.settings.pause_sound
            && since_sound.is_none_or(|ms| ms >= HEARD_SOUND_EVERY_MS)
        {
            recording.sounded_at = Some(now);
            self.sounder.play();
        }
        self.show_paused();
    }

    /// What a dictation that stops now waits for; `None` when the model is there.
    fn waiting(&self) -> Option<Waiting> {
        match self.model {
            ModelState::Ready => None,
            ModelState::Downloading { .. } => Some(Waiting::Downloading),
            ModelState::Missing | ModelState::Failed(_) => Some(Waiting::NoModel),
        }
    }

    fn files(&self) -> ModelFiles {
        ModelFiles {
            model: self.models.join(self.settings.model().file),
            vad: self.models.join(VAD.file),
        }
    }

    /// Reads which model files are there and what the model's state is by them, the only place that
    /// sets it, and looks at the waiting dictations again.
    fn refresh_model(&mut self) {
        let installed = models::installed(&self.models);
        self.downloaded = model_files::downloaded(&installed);
        let chosen = self.settings.model();
        let missing = model_files::missing(chosen, &installed);
        self.to_fetch = missing.iter().map(|file| file.bytes).sum();
        self.model = self.downloads.state(chosen.id, missing.is_empty());
        self.dirty = true;
        self.rewait();
    }

    /// Sets what each Pending dictation waits for; with the model there, queues those not yet
    /// queued oldest first and starts the next job, without it takes them out of the queue.
    fn rewait(&mut self) {
        let waiting = self.waiting();
        let pending: Vec<String> = self
            .list
            .iter()
            .filter(|d| d.state == State::Pending)
            .map(|d| d.id.clone())
            .collect();
        for id in pending {
            let i = self.index(&id).expect("listed above");
            if self.list[i].waiting != waiting {
                let _ = self.step(&id, |d| d.wait(waiting));
            }
            if waiting.is_some() {
                self.queue.retain(|queued| *queued != id);
            } else if !self.queue.contains(&id) {
                self.queue.push_back(id);
            }
        }
        self.dispatch();
    }

    fn policy(&self) -> Policy {
        let languages = self.settings.languages();
        let fallback = self.settings.fallback();
        let remembered = self
            .remembered
            .last_language
            .clone()
            .map(LangCode)
            .filter(|lang| languages.contains(lang));
        let detect_every_chunk = self.settings.model().id != SMALL_Q5
            && languages
                .iter()
                .all(|lang| languages::tier(lang) == Some(Tier::Main));
        Policy {
            languages,
            fallback,
            remembered,
            detect_every_chunk,
        }
    }

    /// `finals` and `draft` as in [`Job`].
    ///
    /// Decision record: `docs/adr/0079-dictation-live-decoding.md`.
    fn send_job(
        &mut self,
        d: &Dictation,
        to: u32,
        last: bool,
        finals: bool,
        draft: bool,
    ) -> Result<(), String> {
        let audio = self
            .store
            .audio_path(&d.id)
            .map_err(|error| format!("{error:#}"))?;
        let abort = Arc::new(AtomicBool::new(false));
        let draft = draft.then(|| Arc::new(AtomicBool::new(false)));
        let drafted_to = self
            .recording
            .as_ref()
            .filter(|r| r.id == d.id)
            .map_or(0, |r| r.drafts.speech_to());
        let (base, mut carry) = match self.resume.take_if(|r| r.id == d.id) {
            Some(r) => (r.base, r.carry),
            None => (d.consumed, carry_of(d)),
        };
        carry.listen &= self.settings.language_hint;
        let job = Job {
            id: d.id.clone(),
            audio,
            base,
            from: d.consumed,
            to,
            last,
            files: self.files(),
            policy: self.policy(),
            carry,
            abort: abort.clone(),
            finals,
            draft: draft.clone(),
            drafted_to,
        };
        if let Some(worker) = &self.worker {
            worker.send(job);
        }
        let ended = last && self.recording.as_ref().is_none_or(|r| r.id != d.id);
        self.current = Some(Current {
            id: d.id.clone(),
            abort,
            last: ended,
            draft,
        });
        Ok(())
    }

    /// Gives the worker, when it is free, the next queued dictation; without the model, has the
    /// queued ones wait for it instead ([`Self::rewait`] queues them again).
    ///
    /// Decision record: `docs/adr/0079-dictation-live-decoding.md`.
    fn dispatch(&mut self) {
        if self.current.is_some() {
            return;
        }
        let waiting = self.waiting();
        if waiting.is_some() {
            for id in std::mem::take(&mut self.queue) {
                if let Err(error) = self.step(&id, |d| d.wait(waiting)) {
                    log::error!("dictation {id}: {error}");
                }
            }
            return;
        }
        let model = self.settings.model().id;
        while let Some(id) = self.queue.pop_front() {
            let Some(i) = self.index(&id) else { continue };
            match self.list[i].state {
                State::Pending => {
                    if let Err(error) = self.step(&id, |d| d.take(model)) {
                        log::error!("dictation {id}: {error}");
                        continue;
                    }
                }
                State::Transcribing => {}
                _ => continue,
            }
            let d = self.list[i].clone();
            let sent = self
                .store
                .audio_path(&id)
                .map_err(|error| format!("{error:#}"))
                .and_then(|path| {
                    wav::sample_count(&path)
                        .map_err(|error| format!("the recording cannot be read: {error}"))
                })
                .and_then(|samples| self.send_job(&d, samples, true, true, false));
            match sent {
                Ok(()) => return,
                Err(error) => self.failed(&id, error, Failure::Audio),
            }
        }
    }

    /// A job for the final chunks of the recording once it grew enough, and for a draft of the rest
    /// when one is due ([`Drafts::due`]), when the worker is free; a cut ([`Recording::cut_at`])
    /// goes first, alone. Final chunks due while the worker makes a draft of this recording end
    /// that draft.
    fn live_job(&mut self) {
        let Some(after) = LIVE_FROM else { return };
        if self.model != ModelState::Ready {
            return;
        }
        let drafts_wanted = self.drafts_wanted();
        let Some(recording) = self.recording.as_mut().filter(|r| !r.live_off) else {
            return;
        };
        let flushed = recording.recorder.flushed();
        let step = LIVE_STEP.max(recording.checked / LIVE_STEP_SHARE);
        let finals = flushed >= after && flushed >= recording.checked.saturating_add(step);
        if let Some(current) = &self.current {
            if finals && current.id == recording.id && !current.last {
                current.abort_draft();
            }
            return;
        }
        let cut = recording.cut_at.take();
        let draft = cut.is_none() && drafts_wanted && recording.drafts.due(flushed);
        let finals = finals || cut.is_some();
        if !finals && !draft {
            return;
        }
        if finals {
            recording.checked = flushed;
        }
        if draft {
            recording.drafts.asked(flushed);
        }
        let id = recording.id.clone();
        let Some(i) = self.index(&id) else {
            return;
        };
        let d = self.list[i].clone();
        let to = cut.unwrap_or(flushed);
        if let Err(error) = self.send_job(&d, to, cut.is_some(), finals, draft) {
            log::error!("dictation {}: {error}", d.id);
        }
    }

    /// `[dictation] live_draft`, where the panel that shows a draft can show.
    fn drafts_wanted(&self) -> bool {
        self.settings.live_draft && self.outlet.panel_offered()
    }

    fn new_drafts(&self) -> Drafts {
        if self.drafts_wanted() && !self.slow_drafts.contains(&self.settings.model().id) {
            Drafts::default()
        } else {
            Drafts::off()
        }
    }

    /// The draft of recording `id` up to `to`, made in `took_ms`; `None`: ended for final chunks,
    /// which neither paces nor counts ([`Drafts::took`]).
    ///
    /// Decision record: `docs/adr/0079-dictation-live-decoding.md`.
    fn drafted(&mut self, id: &str, to: u32, draft: Option<Draft>, took_ms: u64) {
        let model = self.settings.model().id;
        let drafts_wanted = self.drafts_wanted();
        let Some(recording) = self.recording.as_mut().filter(|r| r.id == id) else {
            return;
        };
        if recording.drafts.took(to, took_ms, draft.is_none()) {
            log::warn!("drafts are off for {model}: {took_ms} ms for a draft");
            if !self.slow_drafts.contains(&model) {
                self.slow_drafts.push(model);
            }
        }
        if recording.drafts.is_off() || !drafts_wanted {
            recording.preview.clear();
            return;
        }
        let Some(draft) = draft else { return };
        let on = self.settings.voice_commands;
        let (own, commands) = (&self.voice_phrases, &self.voice_commands);
        let said = draft
            .text
            .as_deref()
            .and_then(|t| command(t, on, own, commands));
        let now = said_now(said, draft.silence).filter(|_| recording.drafts.is_last_ask(to));
        if said.is_none() || now.is_some() {
            recording.drafts.decoded(draft.speech_to);
        }
        match now.map(|does| does.stops().ok_or(())) {
            Some(Ok(with)) => {
                let phrase = said.map(|said| said.phrase.to_owned()).unwrap_or_default();
                match self.stop(with) {
                    Ok(_) => self.draft_stop = Some((id.to_owned(), phrase)),
                    Err(error) => log::error!("dictation {id} cannot stop: {error}"),
                }
                return;
            }
            Some(Err(())) => recording.cut_at = Some(to),
            None => {}
        }
        if said.is_some_and(|said| said.before.is_empty()) {
            recording.preview.clear();
            return;
        }
        let text = draft.text.map(|t| self.matcher.apply(&t));
        if let Some(text) = text.filter(|t| replaces(&recording.preview, t)) {
            recording.preview = text;
        }
    }

    /// Decision record: `docs/adr/0079-dictation-live-decoding.md`.
    fn report(&mut self, report: Report) {
        if report.id() == PROBE {
            self.probe_report(report);
            self.dispatch();
            return;
        }
        let aborted = |id: &str| {
            self.current
                .as_ref()
                .is_none_or(|c| c.id != id || c.abort.load(Ordering::Relaxed))
        };
        match report {
            Report::Chunk { id, .. } | Report::Consumed { id, .. } if aborted(&id) => {}
            Report::Chunk { id, chunk } => {
                if let Some(recording) = self.recording.as_mut().filter(|r| r.id == id) {
                    recording.preview.clear();
                    recording.drafts.cleared();
                }
                match self.final_chunk(&id, chunk) {
                    Err(error) => log::error!("dictation {id}: {error}"),
                    Ok(Some(with)) if self.recording.as_ref().is_some_and(|r| r.id == id) => {
                        if let Err(error) = self.stop(with) {
                            log::error!("dictation {id} cannot stop: {error}");
                        }
                    }
                    Ok(_) => {}
                }
            }
            Report::Consumed { id, to } => {
                if let Err(error) = self.step(&id, |d| d.advance(to)) {
                    log::error!("dictation {id}: {error}");
                }
            }
            Report::Done {
                id,
                mut carry,
                base,
            } => {
                if let Some(current) = self.take_current(&id) {
                    if let Some(lang) = carry.hint.take() {
                        carry.listen = false;
                        self.hinted(lang);
                    }
                    if current.last {
                        self.remember(carry);
                        let (continued, added) = self.index(&id).map_or((false, false), |i| {
                            let d = &self.list[i];
                            (d.continued.is_some(), !d.added().is_empty())
                        });
                        let at = self.clock.now_ms();
                        let done = self.step(&id, |d| d.done(at));
                        if done.is_ok()
                            && let Some(i) = self.index(&id)
                        {
                            log::info!("{}", dictation::decoded_line(&self.list[i]));
                        }
                        if done.is_ok() {
                            self.handled(&id, true);
                        }
                        match done {
                            Ok(()) if continued && (!added || self.outlet.panel_offered()) => {
                                self.merged(&id, added);
                            }
                            Ok(()) => self.deliver(&id, continued),
                            Err(error) => log::error!("dictation {id}: {error}"),
                        }
                    } else {
                        self.resume = Some(Resume { id, base, carry });
                    }
                }
            }
            Report::Failed { id, error, failure } => match self.take_current(&id) {
                Some(current) if current.last => self.failed(&id, error, failure),
                Some(_) => {
                    log::warn!("dictation {id} waits for its stop: {error}");
                    if let Some(recording) = self.recording.as_mut().filter(|r| r.id == id) {
                        recording.live_off = true;
                    }
                }
                None => {}
            },
            Report::Draft {
                id,
                to,
                draft,
                took_ms,
            } => self.drafted(&id, to, draft, took_ms),
            Report::Aborted { id } => drop(self.take_current(&id)),
        }
        self.dispatch();
    }

    /// Adds final chunk `chunk` to `id`; returns how the recording stops when the chunk ends with a
    /// Stop ([`voice::command`], while they are on). The words before the phrase go in first, as a
    /// chunk of their own over their share of the samples by characters, so that the command comes
    /// after them and [`Command::DeleteLast`] takes them out. An own command's insert is a chunk of
    /// words in place of the phrase, without replacements.
    fn final_chunk(&mut self, id: &str, mut chunk: ChunkText) -> Result<Option<StopWith>, Error> {
        let on = self.settings.voice_commands;
        let own = (&self.voice_phrases, &self.voice_commands);
        let heard = self.draft_stop.as_ref().filter(|(of, _)| of == id);
        let said = command(&chunk.text, on, own.0, own.1).or_else(|| {
            let (before, phrase) = voice::close_tail(&chunk.text, &heard?.1)?;
            let does = Does::Command(Command::Stop);
            Some(voice::Said {
                does,
                before,
                phrase,
            })
        });
        let Some(said) = said else {
            self.words(id, chunk)?;
            return Ok(None);
        };
        let stops = said.does.stops();
        if stops.is_some() {
            self.draft_stop.take_if(|(of, _)| of == id);
        }
        let does = match said.does {
            Does::Command(command) => Ok(command),
            Does::Stop(_) => Ok(Command::Stop),
            Does::Insert(text) => Err(text.to_owned()),
        };
        let (before, phrase) = (said.before.to_owned(), said.phrase.to_owned());
        let Span { start, end } = chunk.span;
        if !before.is_empty() && end - start >= 2 {
            let chars = |t: &str| t.chars().count() as u64;
            let share = chars(&before) * u64::from(end - start) / chars(&chunk.text);
            let mid = (u64::from(start) + share).clamp(u64::from(start + 1), u64::from(end - 1));
            let mid = u32::try_from(mid).unwrap_or(end - 1);
            let mut words = chunk.clone();
            words.span.end = mid;
            words.text = before;
            self.words(id, words)?;
            chunk.span.start = mid;
            chunk.text = phrase;
        }
        match does {
            Ok(command) => self.step(id, |d| d.command(chunk.into(), command))?,
            Err(text) => {
                chunk.text = text;
                self.step(id, |d| d.append(chunk.into()))?;
            }
        }
        Ok(stops)
    }

    /// Adds a final chunk of words to `id`, replaced ([`replacements::apply`]).
    fn words(&mut self, id: &str, mut chunk: ChunkText) -> Result<(), Error> {
        chunk.text = self.matcher.apply(&chunk.text);
        if chunk.text.trim().is_empty() {
            let end = chunk.span.end;
            self.step(id, |d| d.advance(end))
        } else {
            self.step(id, |d| d.append(chunk.into()))
        }
    }

    fn take_current(&mut self, id: &str) -> Option<Current> {
        let current = self.current.take_if(|current| current.id == id);
        if current.as_ref().is_some_and(|current| current.last) {
            self.draft_stop.take_if(|(of, _)| of == id);
        }
        current.filter(|current| !current.abort.load(Ordering::Relaxed))
    }

    /// Decision record: `docs/adr/0077-dictation-errors-and-phrase-probe.md`.
    fn failed(&mut self, id: &str, error: String, failure: Failure) {
        if self.review.as_ref().is_some_and(|r| r.id == id) {
            self.end_review();
        }
        log::warn!("dictation {id}: not decoded: {error}");
        if self.step(id, |d| d.fail(error, failure)).is_ok() {
            self.trouble(id, Why::Decode(failure));
            let notice = Notice::new(NOTICE, Glyph::Dictation, Label::key(FAILED));
            self.glances
                .notice(notice.detail(Label::key(failure.text())));
        }
    }

    /// Notes `why` for `id` at now, in place of what was noted for it before
    /// ([`Snapshot::troubles`]).
    fn trouble(&mut self, id: &str, why: Why) {
        self.handled(id, matches!(why, Why::Decode(_)));
        let at_ms = self.clock.now_ms();
        let id = id.to_string();
        self.troubles.push(Trouble { id, why, at_ms });
    }

    /// Forgets what was noted for `id` of one sort: a decode (`decode`) or a copy.
    fn handled(&mut self, id: &str, decode: bool) {
        self.troubles
            .retain(|t| t.id != id || matches!(t.why, Why::Decode(_)) != decode);
    }

    /// Takes `lang` as [`Snapshot::language_hint`] while hints are on and it is not chosen.
    fn hinted(&mut self, lang: LangCode) {
        if self.settings.language_hint && !self.settings.languages().contains(&lang) {
            self.language_hint = Some(lang);
        }
    }

    fn remember(&mut self, carry: Carry) {
        let Some(lang) = carry.last_confident else {
            return;
        };
        if self.remembered.last_language.as_ref() != Some(&lang.0) {
            self.remembered.last_language = Some(lang.0);
            if let Err(error) = self.store.save_state(&self.remembered) {
                log::error!("cannot save the dictation state: {error:#}");
            }
        }
    }

    /// Hands the text of a dictation that just became Done to the outlet, or says why not, as its
    /// stop decided ([`Dictation::stopped_by`]), not as the setting says now; after its automatic
    /// actions unless `continued` (it had them already). A quiet one ([`Dictation::quiet`]) goes
    /// nowhere. One to be reviewed whose review is not open any more (a restart, a newer review, a
    /// failed decode) gets its actions and only [`SAVED`].
    fn deliver(&mut self, id: &str, continued: bool) {
        let Some(d) = self.index(id).map(|i| &self.list[i]) else {
            return;
        };
        if let Some(quiet) = d.quiet {
            let closed = self.notes_closed.remove(id);
            let empty = quiet == Quiet::Stopped && !continued && d.text.trim().is_empty();
            let removed = empty
                && self
                    .remove(id)
                    .inspect_err(|error| {
                        log::warn!("dictation {id}: the empty one stays: {error}");
                    })
                    .is_ok();
            self.note_decoded(id, removed, closed);
            return;
        }
        if d.recovered {
            return;
        }
        let notice = |key| Notice::new(NOTICE, Glyph::Dictation, Label::key(key));
        let in_review = self.review.as_ref().is_some_and(|r| r.id == id);
        if d.text.trim().is_empty() {
            self.glances.notice(notice(EMPTY));
            if in_review {
                self.end_review();
            }
            return;
        }
        let with = d.stopped_by.clone().unwrap_or_default();
        let ending = with
            .ending
            .after(self.settings.after_stop())
            .with_panel(self.outlet.panel_offered());
        let then = match ending {
            _ if in_review => Then::Stay,
            AfterStop::Review => Then::Stay,
            AfterStop::Paste => Then::Paste,
            AfterStop::PasteAndSend => Then::Send,
        };
        let running = !continued && self.auto_actions(id, then, with.action.as_deref());
        if running {
            return;
        }
        match then {
            Then::Stay if in_review => {}
            Then::Stay => self.glances.notice(notice(SAVED)),
            Then::Paste | Then::Send => self.hand_over(id, then == Then::Send),
        }
    }

    /// Whether a paste not from review is under way.
    fn pasting(&self) -> bool {
        self.pending.as_ref().is_some_and(|p| !p.review)
    }

    /// Copies the text of `id` and pastes it, with an Enter after when `send`, as
    /// [`deliver::decide`] says, or says why not. While another paste not from review is under way,
    /// its copy would take that paste's place on the pasteboard: it waits in [`Self::handovers`]
    /// instead.
    pub(crate) fn hand_over(&mut self, id: &str, send: bool) {
        if self.pasting() {
            self.handovers.push_back((id.into(), send));
            return;
        }
        let Some(d) = self.index(id).map(|i| &self.list[i]) else {
            return;
        };
        let notice = |key| Notice::new(NOTICE, Glyph::Dictation, Label::key(key));
        let moment = self.outlet.moment();
        let delivery = deliver::decide(d, self.settings.copy, self.settings.auto_paste, &moment);
        if delivery == Delivery::Nothing {
            self.glances.notice(notice(SAVED));
            return;
        }
        let (text, target) = (d.text.clone(), d.app.clone());
        let copied = self.put_text(&text, delivery == Delivery::CopyAndPaste);
        let Some(d) = self.index(id).map(|i| &self.list[i]) else {
            return;
        };
        match (copied, delivery) {
            (Err(error), _) => {
                self.trouble(id, Why::Copy);
                log::warn!("dictation {id}: not copied: {error:#}");
                self.glances.notice(notice(COPY_FAILED));
            }
            (Ok(()), Delivery::CopyAndPaste) => {
                self.deliver_later(Pending {
                    at: self.clock.now_ms() + PASTE_DELAY_MS,
                    phase: Phase::Paste,
                    target,
                    dictation: Some(id.into()),
                    tag: true,
                    send,
                    review: false,
                });
            }
            (Ok(()), _) => {
                let wanted = self.settings.auto_paste && self.outlet.paste_offered();
                let copied = match deliver::not_pasted(d, wanted, &moment) {
                    None => notice(COPIED),
                    Some(why) => notice(COPIED).detail(Label::key(not_pasted_text(why))),
                };
                self.glances.notice(copied);
            }
        }
    }

    /// Does what the clock says is due: a delayed paste, its put-back, retention.
    fn due(&mut self) {
        let now = self.clock.now_ms();
        self.rewrite_due(now);
        if self.pending.as_ref().is_some_and(|p| p.at <= now) {
            self.delivery_due(now);
        }
        while !self.pasting() {
            let Some((id, send)) = self.handovers.pop_front() else {
                break;
            };
            self.hand_over(&id, send);
        }
        if self.put_back_due().is_some_and(|at| at <= now) {
            self.put_back();
        }
        self.preview_ended(now);
        self.note_due(now);
        self.remind_paused(now);
        if let Some(recording) = &mut self.recording
            && now.abs_diff(recording.awake_checked_at) >= KEEP_AWAKE_CHECK_MS
        {
            recording.awake_checked_at = now;
            self.keep_awake.check();
        }
        if self.settings.duck_level().is_some()
            && self
                .recording
                .as_ref()
                .is_some_and(|r| now.abs_diff(r.call_checked_at) >= CALL_MODE_CHECK_MS)
        {
            self.hold_ducking();
        }
        if self.retention_at <= now {
            self.retention();
        }
    }

    /// Stamps the paste of dictation `id`, when it is still there ([`Dictation::pasted_at`]), and
    /// puts [`tags::PROMPT`] on it when `tag`; without `tag` only a Prompt is stamped.
    fn tag_prompt(&mut self, id: &str, tag: bool) {
        let Some(i) = self.index(id) else {
            return;
        };
        let mut d = self.list[i].clone();
        let tagged = d.labels.iter().any(|l| l == tags::PROMPT);
        if !tag && !tagged {
            return;
        }
        d.pasted_at = Some(self.clock.now_ms());
        if !tagged {
            d.labels.push(tags::PROMPT.into());
            tags::prune(&self.tags, &mut d);
        }
        if let Err(error) = self.write(&d) {
            log::error!("dictation {id}: {error:#}");
            return;
        }
        self.list[i] = d;
        self.dirty = true;
    }

    /// Removes the Done prompts older than `prompt_days`, then the audio of the Done
    /// dictations older than `audio_days`: the file first, then the record says so.
    fn retention(&mut self) {
        let now = self.clock.now_ms();
        self.retention_at = now.saturating_add(RETENTION_EVERY_MS);
        let removing: Vec<String> =
            retention::removing(&self.list, self.settings.prompt_days(), now)
                .into_iter()
                .map(String::from)
                .collect();
        for id in removing {
            if let Err(error) = self.remove(&id) {
                log::warn!("cannot remove the prompt {id}: {error}");
            }
        }
        let expiring: Vec<String> =
            retention::expiring(&self.list, self.settings.audio_days(), now)
                .into_iter()
                .map(String::from)
                .collect();
        for id in expiring {
            self.stop_playback_of(&id);
            let removed = self.store.audio_path(&id).map(fs::remove_file);
            match removed {
                Ok(Ok(())) => {}
                Ok(Err(error)) if error.kind() == ErrorKind::NotFound => {}
                Ok(Err(error)) => {
                    log::warn!("cannot remove the audio of {id}: {error}");
                    continue;
                }
                Err(error) => {
                    log::error!("{error:#}");
                    continue;
                }
            }
            let _ = self.step(&id, |d| {
                d.audio = Audio::Expired;
                Ok(())
            });
        }
    }

    fn apply(&mut self, settings: DictationSettings) {
        let model_changed = settings.model().id != self.settings.model().id;
        let days_changed = settings.audio_days() != self.settings.audio_days()
            || settings.prompt_days() != self.settings.prompt_days();
        let builtin_changed = settings.builtin_replacements != self.settings.builtin_replacements;
        let reminder_changed = settings.pause_reminder_ms() != self.settings.pause_reminder_ms();
        self.settings = settings;
        if builtin_changed {
            self.rematch();
        }
        let chosen = self.settings.languages();
        let hints = self.settings.language_hint;
        self.language_hint
            .take_if(|lang| !hints || chosen.contains(lang));
        if !self.drafts_wanted()
            && let Some(recording) = &mut self.recording
        {
            recording.drafts = Drafts::off();
            recording.preview.clear();
            if let Some(current) = self.current.as_ref().filter(|c| c.id == recording.id) {
                current.abort_draft();
            }
        }
        if model_changed {
            self.downloads.cancel();
            self.downloads.clear_failure();
        }
        if days_changed {
            self.retention();
        }
        let every = self.settings.pause_reminder_ms();
        if reminder_changed
            && let Some(paused) = self.recording.as_mut().and_then(|r| r.paused.as_mut())
        {
            paused.remind_at = next_reminder(paused.since_ms, every, self.clock.now_ms());
        }
        self.hold_ducking();
        self.refresh_model();
    }

    fn start_download(&mut self) {
        let model = self.settings.model();
        let missing = model_files::missing(model, &models::installed(&self.models));
        if !missing.is_empty() {
            self.downloads.start(
                model.id,
                missing,
                self.models.clone(),
                self.fetch.clone(),
                reporter(self.tx.clone()),
            );
        }
        self.refresh_model();
    }

    fn downloaded(&mut self, result: Result<(), DownloadError>) {
        if self.downloads.finished(result).is_some() {
            self.start_download();
        } else {
            self.refresh_model();
        }
    }

    /// Takes the text service's status for the snapshot and tells the rewriter whether the
    /// chosen model's file is complete.
    fn look_at_text(&mut self) {
        let status = self.text.status();
        self.rewriter.model_present(status.ready());
        if status != self.text_models {
            self.text_models = status;
            self.dirty = true;
        }
    }

    /// Decision record: `docs/adr/0076-dictation-delivery.md`.
    fn shutdown(&mut self) {
        if let Some(current) = &self.current {
            current.abort();
        }
        self.downloads.cancel();
        self.text_subscription = None;
        self.end_recording();
        self.probe_cancel();
        self.stop_playback();
        if self.put_back_at.is_some() {
            self.put_back();
        } else {
            self.not_pasted();
        }
        self.worker = None;
        if let Some(rewriting) = self.rewriting.take() {
            rewriting.end();
        }
        let mut last = self.snapshot(false);
        last.recording = None;
        self.shared.publish_last(last);
    }
}

/// [`ACTIVITY`]: recording, or paused with `Some(heard)`: a steady warning, pulsing while speech is
/// heard (the user should resume or stop).
fn recording_activity(paused: Option<bool>) -> Activity {
    Activity {
        id: ACTIVITY,
        glyph: Glyph::Dictation,
        text: paused.map(|_| Label::key(PAUSED)),
        priority: Priority::High,
        left: None,
        attention: paused.map(|heard| Attention {
            tone: Tone::Warning,
            pulse: if heard {
                Pulse::Continuous
            } else {
                Pulse::Steady
            },
        }),
    }
}

/// [`NOTICE`] for the failure `key` with what the user can do about `fault`, as an error; its
/// reason goes to the log.
fn failure_notice(key: &'static str, fault: &Fault) -> Notice {
    log::warn!("{key}: {fault}");
    error_notice(key, fault)
}

/// [`failure_notice`] of a `fault` that is in the log already.
fn error_notice(key: &'static str, fault: &Fault) -> Notice {
    Notice::new(NOTICE, Glyph::Dictation, Label::key(key))
        .detail(Label::key(fault.cause.text()))
        .tone(Tone::Error)
}

fn answer<T: Send + 'static>(reply: Reply<T>, result: Result<T, Error>) -> Box<dyn FnOnce()> {
    Box::new(move || drop(reply.send(result)))
}

/// The voice command `text` ends with ([`voice::command`], with the user's phrases `own` and
/// commands `commands`) while they are `on`.
fn command<'a>(
    text: &'a str,
    on: bool,
    own: &[UserPhrase],
    commands: &'a [OwnCommand],
) -> Option<voice::Said<'a>> {
    on.then(|| voice::command(text, own, commands)).flatten()
}

/// What a draft that ends with `said` does at once: after a pause of `silence` samples of at least
/// [`COMMAND_SILENCE`].
fn said_now(said: Option<voice::Said<'_>>, silence: u32) -> Option<Does<'_>> {
    said.filter(|_| silence >= COMMAND_SILENCE)
        .map(|said| said.does)
}

/// Where the language choice of `d`'s next job starts, from the chunks it already has; it
/// listens for a hint only from the start of the audio.
fn carry_of(d: &Dictation) -> Carry {
    Carry {
        last_confident: d
            .chunks
            .iter()
            .rev()
            .find(|c| c.p.is_some_and(|p| p >= MIN_CONFIDENCE))
            .map(|c| LangCode(c.lang.clone())),
        first_done: d.chunks.iter().any(|c| c.p.is_some()),
        held: Vec::new(),
        listen: d.consumed == 0,
        hint: None,
    }
}
