//! Read aloud: text read in a voice of the voice model on this machine. Its voice model (the set
//! of files this machine's quality tier gets, its download and deletion, the holder that keeps it
//! in memory within the app's memory budget), its `[read_aloud]` settings, `read_aloud.status`,
//! and the reading of the clipboard, the selection, a text handed over in the app (a selection
//! action) or a sample in a chosen voice, with cues for every end and a system notification with
//! the reason when a reading is refused or fails.
//! Offered only where `toolcrab_tts::tier` gives a tier. `service` holds the logic and must not
//! import gpui; `ui` holds the quick-strip buttons, the notifications and the Settings page.
//!
//! The reading commands are the user's only (agents are never offered them) and no answer or
//! notification carries the text read or its length; an agent is not told whether one runs.

pub mod service;
pub mod ui;

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use toolcrab_core::duck::{DEFAULT_DUCK_PERCENT, Ducking, MAX_DUCK_PERCENT, duck_level};
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_core::{Command, CommandSpec, Effect, Feature, LogArgs};
use toolcrab_engine_kit::{Budget, Clock, Keep};
use toolcrab_fetch::UreqHttp;
use toolcrab_fetch::set::{HttpFetch, ModelState};
use toolcrab_platform::{
    Capability, Pasteboard, PasteboardContent, PasteboardRead, Selected, SelectionEnd,
    SelectionHold, TextBlock,
};
use toolcrab_speech::arbiter::Arbiter;
use toolcrab_speech::cue::{Cue, play_cue};
use toolcrab_speech::playback::Output;
use toolcrab_speech::playback_cpal::CpalOutput;
use toolcrab_tts::models::ModelSet;
use toolcrab_tts::voices::{self, Voice as TtsVoice};
use toolcrab_tts::{Language, ProcessEngine, Tier};
use toolcrab_ui::key;

use service::{
    Chosen, Control, ControlError, Deps, Found, MAX_READ_CHARS, Model, Moved, Outcome, PAUSE_LIMIT,
    Publish, ReadError, ReadPlace, Reading, Reason, Sounds, Source, Sources, State, Status,
};

pub const ID: &str = "read_aloud";
pub const STATUS: &str = "read_aloud.status";
pub const MODEL_DOWNLOAD: &str = "read_aloud.model_download";
pub const MODEL_CANCEL: &str = "read_aloud.model_cancel";
pub const MODEL_DELETE: &str = "read_aloud.model_delete";
pub const READ_CLIPBOARD: &str = "read_aloud.read_clipboard";
pub const READ_SELECTION: &str = "read_aloud.read_selection";
/// Where a reading is: what the CLI asks after a read command until it hears speech or an end.
pub const READ_RESULT: &str = "read_aloud.read_result";
pub const STOP: &str = "read_aloud.stop";
pub const PAUSE: &str = "read_aloud.pause";
pub const RESUME: &str = "read_aloud.resume";
pub const PREVIOUS: &str = "read_aloud.previous";
pub const REPEAT: &str = "read_aloud.repeat";
pub const SEEK: &str = "read_aloud.seek";
pub const PLAY_SAMPLE: &str = "read_aloud.play_sample";
/// How long a clipboard read may wait for the app that holds it (X11).
const CLIPBOARD_WAIT: Duration = Duration::from_secs(2);
/// The folder of the voice model's files in the app's `models` folder.
const VOICE_DIR: &str = "voice";
/// The `default_language` word for the app's language when the voices speak it, else English.
pub const AUTO: &str = "auto";
/// The reading speed's range, in percent of the voice's own pace (the player's 0.5x to 2x).
const MIN_SPEED_PERCENT: i64 = 50;
const MAX_SPEED_PERCENT: i64 = 200;

/// The languages read, by the code `default_language` stores: those with voices
/// (`toolcrab_tts::voices`).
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

/// The `[read_aloud]` section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReadAloudSettings {
    /// A `Keep` word: how long the voice model stays in memory.
    pub keep: String,
    /// The reading speed in percent, `MIN_SPEED_PERCENT..=MAX_SPEED_PERCENT`.
    pub speed_percent: i64,
    /// `AUTO` or a code of `LANGUAGES`: the language of text whose language is unclear.
    pub default_language: String,
    /// Other apps play quieter while a reading sounds (`duck_level`).
    pub duck_others: bool,
    /// Percent of each other app's own volume it plays at while ducked; 0: silent.
    pub duck_percent: i64,
    /// `AUTO` or the id of a voice of the language (`toolcrab_tts::voices`): the voice English
    /// is read in; the other `voice_<code>` alike. Any other word reads as `AUTO`.
    pub voice_en: String,
    pub voice_de: String,
    pub voice_es: String,
    pub voice_fr: String,
    pub voice_it: String,
    pub voice_pt: String,
    pub voice_ru: String,
    pub voice_uk: String,
}

impl Default for ReadAloudSettings {
    fn default() -> Self {
        Self {
            keep: Keep::default().as_config().into(),
            speed_percent: 100,
            default_language: AUTO.into(),
            duck_others: true,
            duck_percent: DEFAULT_DUCK_PERCENT,
            voice_en: AUTO.into(),
            voice_de: AUTO.into(),
            voice_es: AUTO.into(),
            voice_fr: AUTO.into(),
            voice_it: AUTO.into(),
            voice_pt: AUTO.into(),
            voice_ru: AUTO.into(),
            voice_uk: AUTO.into(),
        }
    }
}

impl ReadAloudSettings {
    /// How long the voice model stays in memory; the default for an unknown word.
    pub fn keep(&self) -> Keep {
        Keep::from_config(&self.keep).unwrap_or_default()
    }

    /// The speed as the player takes it, 1.0 at the voice's own pace; 1.0 for a value out of
    /// range.
    pub fn speed(&self) -> f32 {
        match self.speed_percent {
            percent @ MIN_SPEED_PERCENT..=MAX_SPEED_PERCENT => percent as f32 / 100.0,
            _ => 1.0,
        }
    }

    /// The code of the language of unclear text when the app shows `ui_locale` (`en`, `pt-BR`):
    /// the chosen one, or for `AUTO` or an unknown code the app's language when it is read,
    /// else English.
    pub fn language(&self, ui_locale: &str) -> &'static str {
        let app = ui_locale.split('-').next().unwrap_or_default();
        self.chosen_language()
            .or_else(|| read_code(app))
            .unwrap_or("en")
    }

    /// The code of `default_language` when it names a language read; `None` for `AUTO` and
    /// an unknown code.
    pub fn chosen_language(&self) -> Option<&'static str> {
        read_code(&self.default_language)
    }

    /// The level other apps play at while a reading sounds (`toolcrab_core::duck::duck_level`);
    /// `None`: they are not lowered.
    pub fn duck_level(&self) -> Option<f32> {
        duck_level(self.duck_others, self.duck_percent)
    }

    /// The stored `voice_<code>` word of `code`; `AUTO` for a code not in `LANGUAGES`.
    pub fn voice_word(&self, code: &str) -> &str {
        match code {
            "en" => &self.voice_en,
            "de" => &self.voice_de,
            "es" => &self.voice_es,
            "fr" => &self.voice_fr,
            "it" => &self.voice_it,
            "pt" => &self.voice_pt,
            "ru" => &self.voice_ru,
            "uk" => &self.voice_uk,
            _ => AUTO,
        }
    }

    /// The voice chosen for the language of `code`; `None` for `AUTO` and a word that is no
    /// voice of that language.
    pub fn chosen_voice(&self, code: &str) -> Option<&'static TtsVoice> {
        voice_of(code, self.voice_word(code))
    }

    /// The voices chosen for a reading.
    fn chosen_voices(&self) -> Chosen {
        LANGUAGES.map(|(code, _)| self.chosen_voice(code))
    }
}

/// The voice with id `word` when it is one of the language of `code`.
pub fn voice_of(code: &str, word: &str) -> Option<&'static TtsVoice> {
    voices::voice(word).filter(|voice| code_of(voice.language) == Some(code))
}

/// Each language's `voice_<code>` setting: its key, its registry name and its description;
/// its label is the language's own name (`speech_language_name`).
macro_rules! voice_setting {
    ($code:literal, $english:literal) => {
        VoiceSetting {
            key: concat!("voice_", $code),
            name: concat!("read_aloud.voice_", $code),
            description: concat!(
                "The voice ",
                $english,
                " is read in: auto (the recommended one) or the id of one of its voices, such as ",
                $code,
                "-m1."
            ),
        }
    };
}

pub(crate) struct VoiceSetting {
    pub(crate) key: &'static str,
    pub(crate) name: &'static str,
    description: &'static str,
}

/// In the order of `LANGUAGES`.
const VOICE_SETTINGS: [VoiceSetting; LANGUAGES.len()] = [
    voice_setting!("en", "English"),
    voice_setting!("de", "German"),
    voice_setting!("es", "Spanish"),
    voice_setting!("fr", "French"),
    voice_setting!("it", "Italian"),
    voice_setting!("pt", "Portuguese"),
    voice_setting!("ru", "Russian"),
    voice_setting!("uk", "Ukrainian"),
];

/// The `voice_<code>` setting of `code`, a code of `LANGUAGES`.
pub(crate) fn voice_setting(code: &str) -> &'static VoiceSetting {
    LANGUAGES
        .iter()
        .zip(&VOICE_SETTINGS)
        .find(|((known, _), _)| *known == code)
        .map(|(_, setting)| setting)
        .expect("a code of LANGUAGES")
}

/// The sentence `read_aloud.play_sample` reads in each language, in the order of `LANGUAGES`.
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

/// The sample sentence of `code`, a code of `LANGUAGES`.
fn sample(code: &str) -> &'static str {
    LANGUAGES
        .iter()
        .zip(SAMPLES)
        .find(|((known, _), _)| *known == code)
        .map(|(_, text)| text)
        .expect("a code of LANGUAGES")
}

/// The language of a code of `LANGUAGES`; English for any other.
fn language_of(code: &str) -> Language {
    LANGUAGES
        .iter()
        .find(|(known, _)| *known == code)
        .map_or(Language::En, |(_, language)| *language)
}

/// The inverse of `language_of`: the code of `language` in `LANGUAGES`; `None` for a language
/// without a voice.
pub(crate) fn code_of(language: Language) -> Option<&'static str> {
    LANGUAGES
        .iter()
        .find(|(_, known)| *known == language)
        .map(|(code, _)| *code)
}

/// `code` as a code of `LANGUAGES`, when it is one.
fn read_code(code: &str) -> Option<&'static str> {
    LANGUAGES
        .iter()
        .find(|(known, _)| *known == code)
        .map(|(code, _)| *code)
}

/// The registry entries of `[read_aloud]`.
pub fn settings() -> Vec<SettingSpec> {
    let defaults = ReadAloudSettings::default();
    let spec = |key, label, kind, default, description| {
        SettingSpec::new(ID, key, label, kind, default, description).page("Read aloud")
    };
    let mut specs = vec![
        spec(
            "keep",
            "Keep the voice model in memory",
            Kind::Enum(Keep::ALL.map(Keep::as_config).to_vec()),
            json!(defaults.keep),
            "How long the voice model stays in memory after it reads: at_once (unloaded after \
             each reading), five_minutes (after five minutes without one) or while_running \
             (while the app runs, unless another model needs the memory). Loading it again takes \
             about a second.",
        ),
        spec(
            "speed_percent",
            "Reading speed",
            Kind::Integer {
                min: MIN_SPEED_PERCENT,
                max: MAX_SPEED_PERCENT,
            },
            json!(defaults.speed_percent),
            "How fast the voice reads, in percent of its own pace: 50 (half as fast) to 200 \
             (twice as fast); the pitch stays.",
        ),
        spec(
            "default_language",
            "Default language",
            Kind::Enum(
                [AUTO]
                    .into_iter()
                    .chain(LANGUAGES.map(|(code, _)| code))
                    .collect(),
            ),
            json!(defaults.default_language),
            "The language text is read in when its own cannot be told: auto (the app's language \
             when the voices speak it, else en) or one of en, de, es, fr, it, pt, ru, uk.",
        ),
        spec(
            "duck_others",
            "Lower other apps while reading aloud",
            Kind::Bool,
            json!(defaults.duck_others),
            "Other apps play quieter while a reading sounds, at duck_percent of their own \
             volume, and come back when it ends or pauses. Needs Per-app audio. Music \
             production apps are not changed; call apps only with audio.allow_call_apps.",
        ),
        spec(
            "duck_percent",
            "Level of other apps",
            Kind::Integer {
                min: 0,
                max: MAX_DUCK_PERCENT,
            },
            json!(defaults.duck_percent),
            "Percent of its own volume each other app plays at while a reading sounds, with \
             duck_others on; 0: silent.",
        ),
    ];
    specs.extend(
        LANGUAGES
            .iter()
            .zip(&VOICE_SETTINGS)
            .map(|((code, language), setting)| {
                let words = [AUTO]
                    .into_iter()
                    .chain(voices::voices(*language).iter().map(|voice| voice.id))
                    .collect();
                spec(
                    setting.key,
                    toolcrab_ui::i18n::speech_language_name(code),
                    Kind::Enum(words),
                    json!(AUTO),
                    setting.description,
                )
            }),
    );
    specs
}

/// The quality tier of this computer: its GPU for the models and its memory; `None`: not
/// offered here.
fn this_tier() -> Option<Tier> {
    let gpu = toolcrab_platform::capabilities().offers(Some(Capability::ModelGpu));
    toolcrab_tts::tier(gpu, toolcrab_platform::machine_facts().memory)
}

/// Wall time for the holder's idle unload.
struct WallClock;

impl Clock for WallClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis() as u64)
    }
}

/// Makes `dir` and keeps it out of backups; a failure is logged and changes nothing else.
fn keep_out_of_backups(dir: &std::path::Path) {
    let result = toolcrab_platform::owner_only::create_dirs(dir)
        .map_err(|error| toolcrab_platform::BackupExclusionError::Failed(error.to_string()))
        .and_then(|()| toolcrab_platform::exclude_from_backup(dir));
    if let Err(toolcrab_platform::BackupExclusionError::Failed(why)) = result {
        log::warn!(
            "read aloud: {} is not excluded from backups: {why}",
            dir.display()
        );
    }
}

/// The default output device. A cue opens it on a thread of its own, as the open may take a
/// moment and a cue may be asked for on the main thread. A notice goes to `Tell`.
struct SystemSounds(Arbiter, Tell);

impl Sounds for SystemSounds {
    fn notice(&self, error: &ReadError) {
        (self.1)(error.clone());
    }

    fn output(&self) -> std::result::Result<Box<dyn Output>, String> {
        CpalOutput::open()
            .map(|output| Box::new(output) as Box<dyn Output>)
            .map_err(|error| error.to_string())
    }

    fn cue(&self, cue: Cue) {
        let arbiter = self.0.clone();
        let spawned = std::thread::Builder::new()
            .name("toolcrab-read-aloud-cue".into())
            .spawn(move || {
                let played = CpalOutput::open()
                    .map_err(|error| error.to_string())
                    .and_then(|output| {
                        play_cue(&arbiter, Box::new(output), cue)
                            .map(drop)
                            .map_err(|refused| format!("{refused:?}"))
                    });
                if let Err(why) = played {
                    log::info!("read aloud: the {cue:?} cue did not play: {why}");
                }
            });
        if let Err(error) = spawned {
            log::warn!("read aloud: no thread for the {cue:?} cue: {error}");
        }
    }
}

/// The system's clipboard, opened at the first read, and its selections.
#[derive(Default)]
struct SystemSources {
    pasteboard: Mutex<Option<Box<dyn Pasteboard>>>,
}

impl Sources for SystemSources {
    fn clipboard(&self) -> std::result::Result<Found, String> {
        let mut slot = lock(&self.pasteboard);
        let pasteboard = match slot.take() {
            Some(pasteboard) => pasteboard,
            None => toolcrab_platform::system_pasteboard().map_err(|e| format!("{e:#}"))?,
        };
        let read = pasteboard.read_within(CLIPBOARD_WAIT);
        *slot = Some(pasteboard);
        Ok(match read.map_err(|e| format!("{e:#}"))? {
            PasteboardRead::Content {
                content: PasteboardContent::Text(text),
                ..
            } => Found::Text(text, Vec::new()),
            _ => Found::Nothing,
        })
    }

    fn selection(&self) -> std::result::Result<Found, String> {
        let source = toolcrab_platform::system_selection().map_err(|e| format!("{e:#}"))?;
        let read = source
            .read(SelectionEnd::default())
            .map_err(|e| format!("{e:#}"))?;
        Ok(match read {
            Some(Selected::Text(read)) => Found::Text(read.text, read.blocks),
            Some(Selected::CanCopy(_)) => Found::CopyOnly,
            None => Found::Nothing,
        })
    }
}

/// Starts the real service: the set of this computer's tier in the app's `models` folder, the
/// helper beside the app.
fn start_system(
    budget: Option<Arc<Budget>>,
    arbiter: Arbiter,
    ducking: Ducking,
    keep: Keep,
    publish: Publish,
    tell: Tell,
    moved: Moved,
) -> Result<Arc<dyn Model>> {
    let tier = this_tier().ok_or_else(|| anyhow!("Read aloud is not offered on this computer"))?;
    let models = toolcrab_platform::app_dirs()?.data.join("models");
    let deps = Deps {
        dir: models.join(VOICE_DIR),
        set: ModelSet::of(tier.quant),
        fetch: Arc::new(HttpFetch(UreqHttp::new())),
        engine: Box::new(move || {
            keep_out_of_backups(&models);
            toolcrab_tts::helper_path().map(ProcessEngine::new)
        }),
        clock: Arc::new(WallClock),
        budget,
        steps: tier.steps,
        max_chars: MAX_READ_CHARS,
        sounds: Arc::new(SystemSounds(arbiter.clone(), tell)),
        arbiter,
        sources: Arc::new(SystemSources::default()),
        pause_limit: PAUSE_LIMIT,
        moved,
        ducking,
    };
    Ok(service::start(deps, keep, publish)?)
}

/// Starts the service with what the app shares (`ReadAloudFeature::start_model`).
type StartModel = dyn Fn(
    Option<Arc<Budget>>,
    Arbiter,
    Ducking,
    Keep,
    Publish,
    Tell,
    Moved,
) -> Result<Arc<dyn Model>>;

/// Takes the hold that keeps other apps' selections readable (`ReadAloudFeature::hold_selections`).
type HoldSelections = dyn Fn() -> Option<Box<dyn SelectionHold>>;

type OnChange = Arc<dyn Fn() + Send + Sync>;

/// Gets each refusal or failure of a reading the user is told of in a notice, from any thread.
pub type Tell = Arc<dyn Fn(ReadError) + Send + Sync>;

/// What the feature and its UI share: the settings, the running service and its last status.
#[derive(Default)]
pub struct Shared {
    settings: Mutex<ReadAloudSettings>,
    model: Mutex<Option<Arc<dyn Model>>>,
    status: Mutex<Option<Status>>,
    on_change: Mutex<Option<OnChange>>,
    on_refused: Mutex<Option<Tell>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    /// The service's last status; `None` while it does not run.
    pub fn status(&self) -> Option<Status> {
        lock(&self.status).clone()
    }

    /// Called after each new status and each move of the reading's place, from the thread that
    /// made it.
    pub fn set_on_change(&self, on_change: OnChange) {
        *lock(&self.on_change) = Some(on_change);
    }

    /// Where the reading that runs is, for the user's player only; `None` while none runs.
    pub fn place(&self) -> Option<ReadPlace> {
        let model = lock(&self.model).clone();
        model?.place()
    }

    fn notify(&self) {
        let on_change = lock(&self.on_change).clone();
        if let Some(on_change) = on_change {
            on_change();
        }
    }

    /// The saved settings, given at start and after every change; a new speed and duck level
    /// also reach the reading that runs.
    pub fn set_settings(&self, settings: ReadAloudSettings) {
        let (keep, speed, duck) = (settings.keep(), settings.speed(), settings.duck_level());
        let speed_changed = {
            let mut saved = lock(&self.settings);
            let changed = saved.speed_percent != settings.speed_percent;
            *saved = settings;
            changed
        };
        let model = lock(&self.model).clone();
        if let Some(model) = model {
            model.set_keep(keep);
            model.set_duck(duck);
            if speed_changed {
                // No reading runs: the next one starts at the setting.
                let _ = model.control(Control::Speed(speed));
            }
        }
    }

    /// Called with each refusal or failure the user is told of in a notice.
    pub fn set_on_refused(&self, on_refused: Tell) {
        *lock(&self.on_refused) = Some(on_refused);
    }

    fn refused(&self, error: ReadError) {
        let on_refused = lock(&self.on_refused).clone();
        if let Some(on_refused) = on_refused {
            on_refused(error);
        }
    }

    /// A read refused before it was asked for, for `error`: the reading that runs stops and the
    /// user is told (its cue and notice); nothing while the service does not run.
    pub(crate) fn refuse(&self, error: ReadError) {
        let model = lock(&self.model).clone();
        if let Some(model) = model {
            model.refuse(error);
        }
    }

    /// A reading of `source` as the saved settings say now.
    fn reading(&self, source: Source) -> Reading {
        let settings = lock(&self.settings);
        Reading {
            source,
            speed: settings.speed(),
            language: language_of(settings.language(&toolcrab_ui::i18n::locale())),
            voices: settings.chosen_voices(),
        }
    }

    /// Reads `text` and its `blocks` (as `SelectionRead::blocks`), handed over in the app, as a
    /// read command reads a selection: it replaces the reading that runs, and a refusal is told
    /// as `begin` tells it. The reading's number; `None` when refused or while the service does
    /// not run.
    pub(crate) fn read_text(&self, text: String, blocks: Vec<TextBlock>) -> Option<u64> {
        let model = lock(&self.model).clone()?;
        let reading = self.reading(Source::Given);
        model.read_given(text, blocks, reading).ok()
    }

    fn publish(&self, status: Option<Status>) {
        *lock(&self.status) = status;
        self.notify();
    }
}

pub struct ReadAloudFeature {
    shared: Arc<Shared>,
    /// The memory limit the voice model shares with the other models; none: no limit.
    budget: Option<Arc<Budget>>,
    /// The app's one arbiter: the speech never sounds over a recording or another voice.
    arbiter: Arbiter,
    /// Lowers other apps while a reading sounds.
    ducking: Ducking,
    start_model: Box<StartModel>,
    hold_selections: Box<HoldSelections>,
    /// Keeps other apps' selections readable while the feature runs.
    hold: Option<Box<dyn SelectionHold>>,
}

impl Default for ReadAloudFeature {
    fn default() -> Self {
        Self {
            shared: Arc::default(),
            budget: None,
            arbiter: Arbiter::default(),
            ducking: Ducking::default(),
            start_model: Box::new(start_system),
            hold_selections: Box::new(hold_system_selections),
            hold: None,
        }
    }
}

/// The system's hold on selections (`SelectionSource::hold`).
fn hold_system_selections() -> Option<Box<dyn SelectionHold>> {
    toolcrab_platform::system_selection()
        .ok()
        .map(|source| source.hold())
}

impl ReadAloudFeature {
    /// Counts the voice model in `budget`, the memory limit the app's models share.
    pub fn with_budget(mut self, budget: Arc<Budget>) -> Self {
        self.budget = Some(budget);
        self
    }

    /// Shares `arbiter` with the other features that sound, so only one voice sounds at a time
    /// and none over a recording.
    pub fn with_arbiter(mut self, arbiter: Arbiter) -> Self {
        self.arbiter = arbiter;
        self
    }

    /// Shares `ducking` with the audio feature, which lowers other apps while it is held.
    pub fn with_ducking(mut self, ducking: Ducking) -> Self {
        self.ducking = ducking;
        self
    }

    pub fn shared(&self) -> Arc<Shared> {
        self.shared.clone()
    }
}

/// The text of `error` in `locale`, for the user: a read command's error and `read_aloud.status`'s
/// `detail` (in English), a quick-strip button's tooltip and the system notification of a
/// refused or failed reading (in the app's language).
pub fn read_error_text(locale: &str, error: &ReadError) -> String {
    let text = |key, args: &[(&str, &dyn std::fmt::Display)]| {
        toolcrab_ui::i18n::text_in(locale, key, args)
    };
    match error {
        ReadError::Unready(reason) => match reason {
            Reason::Starting => text(key!("read_aloud.read.starting"), &[]),
            Reason::HelperMissing(_) => text(key!("read_aloud.read.helper_missing"), &[]),
            Reason::EngineFailed(why) => {
                text(key!("read_aloud.read.engine_failed"), &[("reason", why)])
            }
            Reason::NoModel => text(key!("read_aloud.read.no_model"), &[]),
            Reason::Downloading { .. } => text(key!("read_aloud.read.downloading"), &[]),
            Reason::DownloadFailed(_) => text(key!("read_aloud.read.download_failed"), &[]),
        },
        ReadError::NoRoom(refused) => text(
            key!("read_aloud.read.no_room"),
            &[("needs", &refused.needs_mb()), ("busy", &refused.busy_mb())],
        ),
        ReadError::EmptyClipboard => text(key!("read_aloud.read.empty_clipboard"), &[]),
        ReadError::NothingSelected => text(key!("read_aloud.read.nothing_selected"), &[]),
        ReadError::CopyFirst => text(key!("read_aloud.read.copy_first"), &[]),
        ReadError::Recording => text(key!("read_aloud.read.recording"), &[]),
        ReadError::FocusStayed => text(key!("read_aloud.read.focus_stayed"), &[]),
        ReadError::Failed(why) => text(key!("read_aloud.read.failed"), &[("reason", why)]),
    }
}

/// The answer of a read command or of `READ_RESULT` for reading `id` at `outcome`: a `poll` of
/// `READ_RESULT` until the speech is heard or the reading ended.
fn outcome_json(id: u64, outcome: Outcome) -> Result<Value> {
    let ended = |state: &str| json!({ "reading": id, "state": state });
    Ok(match outcome {
        Outcome::Preparing => json!({
            "reading": id,
            "state": "preparing",
            "poll": { "command": READ_RESULT, "args": { "reading": id } },
        }),
        Outcome::Speaking { cut } => json!({ "reading": id, "state": "speaking", "cut": cut }),
        Outcome::Finished { cut } => json!({ "reading": id, "state": "finished", "cut": cut }),
        Outcome::Stopped => ended("stopped"),
        Outcome::Replaced => ended("replaced"),
        Outcome::Failed(error) => bail!(read_error_text("en", &error)),
    })
}

/// Starts `reading` on `model` and answers as a read command does.
fn read(model: &dyn Model, reading: Reading) -> Result<Value> {
    let id = model
        .read(reading)
        .map_err(|error| anyhow!(read_error_text("en", &error)))?;
    outcome_json(id, model.outcome(id).unwrap_or(Outcome::Preparing))
}

/// `read_aloud.status`'s answer for `status` with `settings`, in an app shown in `ui_locale`.
/// It names no path: the helper's is on the page and in the log.
fn status_json(status: &Status, settings: &ReadAloudSettings, ui_locale: &str) -> Value {
    let (reason, detail) = match &status.state {
        State::Ready => (None, None),
        State::Unready(reason) => match reason {
            Reason::Starting => (Some("starting"), None),
            Reason::HelperMissing(_) => (
                Some("helper_missing"),
                Some("the speech helper is not beside the app; install the app again".into()),
            ),
            Reason::EngineFailed(why) => (Some("engine_failed"), Some(why.clone())),
            Reason::NoModel => (Some("no_model"), None),
            Reason::Downloading { .. } => (Some("downloading"), None),
            Reason::DownloadFailed(why) => (Some("download_failed"), Some(why.detail.clone())),
        },
    };
    let files = match &status.model {
        ModelState::Missing => "missing",
        ModelState::Downloading { .. } => "downloading",
        ModelState::Ready => "downloaded",
        ModelState::Failed(_) => "failed",
    };
    let mut answer = json!({
        "state": if reason.is_none() { "ready" } else { "unready" },
        "model": status.set.id,
        "bytes": status.set.bytes(),
        "files": files,
        "keep": settings.keep().as_config(),
        "speed_percent": settings.speed_percent,
        "default_language": settings.default_language,
        "default_language_in_use": settings.language(ui_locale),
    });
    if let Some(reason) = reason {
        answer["reason"] = json!(reason);
    }
    if let Some(detail) = detail {
        answer["detail"] = json!(detail);
    }
    match &status.model {
        ModelState::Downloading { done, total } => answer["downloaded"] = json!(done.min(total)),
        ModelState::Failed(why) => answer["download_error"] = json!(why.detail),
        ModelState::Missing | ModelState::Ready => {}
    }
    if let (None, Some(refused)) = (reason, status.no_room) {
        answer["state"] = json!("unready");
        answer["reason"] = json!("no_room");
        answer["detail"] = json!(read_error_text("en", &ReadError::NoRoom(refused)));
    }
    answer["reading"] = json!(status.reading);
    answer["paused"] = json!(status.paused);
    if let Some(why) = &status.delete_failure {
        answer["delete_error"] = json!(format!("a file could not be deleted: {}", why.kind));
    }
    answer
}

/// A read command: the user's only, as it reads what the user has on screen or copied.
fn read_spec(name: &str, what: &str) -> CommandSpec {
    CommandSpec::without_params(
        name,
        &format!(
            "{what} It stops a reading that runs. A cue sounds once there is text, and at an end \
             not otherwise heard: nothing to read, an error, or a text cut after \
             {MAX_READ_CHARS} characters (the text was cut cue). An error also shows a system \
             notification with its reason. It answers `reading` (its number) and `state` as \
             read_aloud.read_result does; never the text."
        ),
        Effect::Changes,
    )
    .logs(LogArgs::All)
    .user_only()
}

/// A command on the reading that runs: the user's only, as its answer tells whether one runs.
fn control_spec(name: &str, what: &str) -> CommandSpec {
    CommandSpec::without_params(
        name,
        &format!(
            "{what} Refused when no reading runs. It answers `paused`: whether the reading is \
             paused now."
        ),
        Effect::Changes,
    )
    .logs(LogArgs::All)
    .user_only()
}

impl Feature for ReadAloudFeature {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Read aloud"
    }

    fn description(&self) -> &'static str {
        "Reads text aloud in a voice on this computer."
    }

    fn needs(&self) -> Option<Capability> {
        Some(Capability::ModelGpu)
    }

    /// Its own tests run it on any machine, with fakes.
    fn available(&self) -> bool {
        cfg!(test) || (self.offers(self.needs()) && this_tier().is_some())
    }

    fn start(&mut self) -> Result<()> {
        let keep = lock(&self.shared.settings).keep();
        let shared = Arc::downgrade(&self.shared);
        let publish: Publish = Arc::new(move |status| {
            if let Some(shared) = shared.upgrade() {
                shared.publish(Some(status));
            }
        });
        let shared = Arc::downgrade(&self.shared);
        let tell: Tell = Arc::new(move |error| {
            if let Some(shared) = shared.upgrade() {
                shared.refused(error);
            }
        });
        let shared = Arc::downgrade(&self.shared);
        let moved: Moved = Arc::new(move || {
            if let Some(shared) = shared.upgrade() {
                shared.notify();
            }
        });
        let started = (self.start_model)(
            self.budget.clone(),
            self.arbiter.clone(),
            self.ducking.clone(),
            keep,
            publish,
            tell,
            moved,
        );
        match started {
            Ok(model) => {
                {
                    // Under `settings`, so a change made meanwhile reaches the model after this.
                    let settings = lock(&self.shared.settings);
                    model.set_duck(settings.duck_level());
                    *lock(&self.shared.model) = Some(model);
                }
                self.hold = (self.hold_selections)();
                Ok(())
            }
            Err(error) => {
                // The service may have published its start before the error.
                self.shared.publish(None);
                Err(error)
            }
        }
    }

    fn stop(&mut self) {
        self.hold = None;
        let model = lock(&self.shared.model).take();
        if let Some(model) = model {
            model.stop();
            self.shared.publish(None);
        }
    }

    fn commands(&self) -> Vec<CommandSpec> {
        vec![
            CommandSpec::without_params(
                STATUS,
                "Show whether Read aloud can read now, and why not. `state` is ready or unready \
                 with a `reason` (starting, helper_missing, engine_failed, no_model, downloading, \
                 download_failed, no_room; `detail` says more). `model` and `bytes` name the voice model \
                 this computer gets and its download size; `files` is missing, downloading, \
                 downloaded or failed, with `downloaded` the bytes so far and `download_error` \
                 why the last download failed. `delete_error` says the last deletion failed; the \
                 files it left are used as they are. Then the settings as stored: \
                 `keep`, `speed_percent`, `default_language` (auto or a code), and \
                 `default_language_in_use`, the code that auto stands for now. For the user \
                 only: `reading` is true while a reading runs, `paused` while it is paused, and \
                 after a reading found no room in memory for the voice model, `reason` is no_room \
                 until the next one. An agent's answer leaves them out, as they follow when the \
                 user reads and how long the text is.",
                Effect::ReadOnly,
            ),
            CommandSpec::without_params(
                MODEL_DOWNLOAD,
                "Download the voice model (about 0.7 to 1 GB, once). It resumes a stopped one; \
                 nothing when it is there, unless a file of it was deleted by hand.",
                Effect::Changes,
            )
            .reaching_out()
            .logs(LogArgs::All),
            CommandSpec::without_params(
                MODEL_CANCEL,
                "Stop the download of the voice model; the next one resumes it.",
                Effect::Changes,
            )
            .logs(LogArgs::All),
            CommandSpec::without_params(
                MODEL_DELETE,
                "Delete the downloaded voice model's files. It is taken out of memory first and \
                 can be downloaded again; refused while it downloads. It answers at once; \
                 read_aloud.status shows when the files are gone, or delete_error.",
                Effect::Destructive,
            )
            .logs(LogArgs::All),
            read_spec(
                READ_CLIPBOARD,
                "Read the clipboard's text aloud. A clipboard without text (empty, an image, \
                 files, a concealed copy) is nothing to read.",
            ),
            read_spec(
                READ_SELECTION,
                "Read aloud the text selected in the app in front. Only text the system gives \
                 directly: an app that gives it only through its own Copy is refused (copy it, \
                 then read the clipboard). The clipboard is not touched.",
            )
            .needs(Some(Capability::SelectionCopy)),
            CommandSpec {
                name: READ_RESULT.into(),
                description: "Show where a reading stands. `reading` is its number from a read \
                              command; `state` is preparing (ask again), speaking, finished, \
                              stopped or replaced (a newer reading was asked for); `cut` says its \
                              text was cut. A reading that failed answers its error. The text is \
                              never shown."
                    .into(),
                params: json!({
                    "type": "object",
                    "properties": {
                        "reading": {
                            "type": "integer",
                            "minimum": 1,
                            "description": "The reading's number.",
                        },
                    },
                    "required": ["reading"],
                    "x-positional": ["reading"],
                }),
                effect: Effect::ReadOnly,
                rules: Default::default(),
            }
            .user_only(),
            CommandSpec {
                name: STOP.into(),
                description: "Stop the reading aloud at once. A voice model still loading for it \
                              never speaks; nothing happens when none runs. With `reading`, only \
                              that reading stops. It answers `stopped`: the number of the reading \
                              stopped, or null when none was. An agent's answer is always null, \
                              so it never tells whether one ran."
                    .into(),
                params: json!({
                    "type": "object",
                    "properties": {
                        "reading": {
                            "type": "integer",
                            "minimum": 1,
                            "description": "Stop only this reading: its number from a read \
                                            command.",
                        },
                    },
                }),
                effect: Effect::Idempotent,
                rules: Default::default(),
            }
            .logs(LogArgs::Nothing),
            control_spec(
                PAUSE,
                "Pause the reading aloud. The voice model stays loaded while parts of the text \
                 are still to be voiced. A reading paused for five minutes in a row stops by itself.",
            ),
            control_spec(RESUME, "Go on with a paused reading from where it stopped."),
            control_spec(
                PREVIOUS,
                "Go back to the start of the part being read. Within its first second, go to \
                 the part before instead. A paused reading stays paused.",
            ),
            control_spec(
                REPEAT,
                "Read the part being read again from its start. A paused reading stays paused.",
            ),
            CommandSpec {
                name: SEEK.into(),
                description: "Go to the start of part `unit` of the reading, from 0. A paused \
                              reading stays paused. Refused when no reading runs or its text \
                              has no such part. It answers `paused`: whether the reading is \
                              paused now."
                    .into(),
                params: json!({
                    "type": "object",
                    "properties": {
                        "unit": {
                            "type": "integer",
                            "minimum": 0,
                            "description": "The part's number, from 0.",
                        },
                    },
                    "required": ["unit"],
                    "x-positional": ["unit"],
                }),
                effect: Effect::Changes,
                rules: Default::default(),
            }
            // The place in the user's text stays out of the log.
            .logs(LogArgs::Nothing)
            .user_only(),
            CommandSpec {
                name: PLAY_SAMPLE.into(),
                description: "Read the app's sample sentence aloud in a language and voice. \
                              It plays at normal speed, whatever the speed set; it stops a \
                              reading that runs and answers as read_aloud.read_clipboard does. \
                              The user's only: an agent never makes the computer speak."
                    .into(),
                params: json!({
                    "type": "object",
                    "properties": {
                        "language": {
                            "type": "string",
                            "enum": LANGUAGES.map(|(code, _)| code),
                            "description": "The language's code.",
                        },
                        "voice": {
                            "type": "string",
                            "description": "auto (the recommended voice) or the id of a voice \
                                            of the language, as its voice_<language> setting \
                                            takes.",
                        },
                    },
                    "required": ["language", "voice"],
                    "x-positional": ["language", "voice"],
                }),
                effect: Effect::Changes,
                rules: Default::default(),
            }
            .logs(LogArgs::All)
            .user_only(),
        ]
    }

    fn handle(&mut self, command: Command) -> Result<Value> {
        let Some(model) = lock(&self.shared.model).clone() else {
            bail!("Read aloud is not running");
        };
        // How long a reading runs follows the length of the user's text; a reading's no_room
        // comes and goes with the user's readings.
        let agent = toolcrab_core::acting_agent().is_some();
        let answer = |model: &dyn Model| {
            let settings = lock(&self.shared.settings).clone();
            let mut status = model.status();
            if agent {
                status.no_room = None;
            }
            let mut answer = status_json(&status, &settings, &toolcrab_ui::i18n::locale());
            if agent && let Some(fields) = answer.as_object_mut() {
                fields.remove("reading");
                fields.remove("paused");
            }
            answer
        };
        match command.name.as_str() {
            STATUS => Ok(answer(&*model)),
            MODEL_DOWNLOAD => {
                model.download().map_err(|why| anyhow!(why))?;
                Ok(answer(&*model))
            }
            MODEL_CANCEL => {
                model.cancel();
                Ok(answer(&*model))
            }
            MODEL_DELETE => {
                model.delete().map_err(|why| anyhow!(why))?;
                Ok(json!({ "id": model.status().set.id, "deleting": true }))
            }
            READ_CLIPBOARD | READ_SELECTION => {
                let source = match command.name.as_str() {
                    READ_CLIPBOARD => Source::Clipboard,
                    _ => Source::Selection,
                };
                read(&*model, self.shared.reading(source))
            }
            PLAY_SAMPLE => {
                let Some(code) = command.args["language"].as_str().and_then(read_code) else {
                    bail!(
                        "`language` must be one of: {}",
                        LANGUAGES.map(|(code, _)| code).join(", ")
                    );
                };
                let word = command.args["voice"].as_str().unwrap_or_default();
                let chosen = voice_of(code, word);
                if word != AUTO && chosen.is_none() {
                    bail!("`voice` must be auto or the id of a voice of {code}, such as {code}-m1");
                }
                let voices: Chosen = LANGUAGES.map(|(known, _)| chosen.filter(|_| known == code));
                let reading = Reading {
                    source: Source::Sample(sample(code)),
                    speed: lock(&self.shared.settings).speed(),
                    language: language_of(code),
                    voices,
                };
                read(&*model, reading)
            }
            READ_RESULT => {
                let Some(id) = command.args["reading"].as_u64().filter(|&id| id > 0) else {
                    bail!("`reading` must be the number a read command answered");
                };
                match model.outcome(id) {
                    Some(outcome) => outcome_json(id, outcome),
                    None => bail!("no reading {id} was asked for"),
                }
            }
            STOP => {
                let only = match &command.args["reading"] {
                    Value::Null => None,
                    id => Some(id.as_u64().filter(|&id| id > 0).ok_or_else(|| {
                        anyhow!("`reading` must be the number a read command answered")
                    })?),
                };
                let stopped = model.stop_reading(only).filter(|_| !agent);
                Ok(json!({ "stopped": stopped }))
            }
            PAUSE | RESUME | PREVIOUS | REPEAT | SEEK => {
                let control = match command.name.as_str() {
                    PAUSE => Control::Pause,
                    RESUME => Control::Resume,
                    PREVIOUS => Control::Previous,
                    REPEAT => Control::Repeat,
                    _ => {
                        let Some(unit) = command.args["unit"].as_u64() else {
                            bail!("`unit` must be a part's number, from 0");
                        };
                        Control::Seek(usize::try_from(unit).unwrap_or(usize::MAX))
                    }
                };
                model.control(control).map_err(|error| match error {
                    ControlError::NothingRead => anyhow!(toolcrab_ui::i18n::text_in(
                        "en",
                        key!("read_aloud.quick.not_reading"),
                        &[]
                    )),
                    ControlError::NoSuchUnit => anyhow!("the text has no such part"),
                })?;
                Ok(json!({ "paused": model.status().paused }))
            }
            other => bail!("unknown command `{other}`"),
        }
    }
}

#[cfg(test)]
mod tests;
