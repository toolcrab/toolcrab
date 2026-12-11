//! Dictation: speech recorded from the microphone, turned into text on this machine and copied
//! or pasted into the app in front. Every dictation keeps its text; its audio is kept for
//! `audio_days`. Stored under `<app data>/dictation/`, the speech models under
//! `<app data>/models/` and the text models in its `text/`, which is kept out of backups. `service` holds the logic and must not
//! import gpui; `ui` holds what the app shows: the section (popover, island, main window), the
//! quick-strip button, the recording panel, the hotkey, the tray mark and the settings page.

mod calls;
pub mod commands;
pub mod service;
pub mod ui;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use toolcrab_core::duck::Ducking;
use toolcrab_core::notice::Notifier;
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_core::{Command, CommandSpec, Feature};
use toolcrab_engine_kit::Budget;
use toolcrab_platform::{BackupExclusionError, Capability, Permission};
use toolcrab_speech::LangCode;
use toolcrab_speech::arbiter::Arbiter;
use toolcrab_speech::download::UreqHttp;
use toolcrab_speech::languages::{self, LANGUAGES};
use toolcrab_speech::models::{self, Facts, MODELS, Model, SMALL_Q5, Suggestion, TURBO_Q5};
use toolcrab_speech::recorder::BANDS;
use toolcrab_ui::panel::PanelPlace;

use calls::{Answer, Calls};
use commands::*;
use service::retention::AudioDays;
use service::review::{AfterStop, ReviewHotkey};
use service::text_model::{DEFAULT_TEXT_MODEL, TEXT_MODELS};
use service::{
    CpalMicrophone, CpalSpeaker, Deps, DictationHandle, Holder, HttpFetch, Keep, KeepAwake,
    ModelKind, SystemClock, SystemOutlet, WhisperEngines,
};

pub const ID: &str = "dictation";

/// The languages offered before the user picks any.
pub const DEFAULT_LANGUAGES: [&str; 1] = ["en"];
/// The `fallback_language` word for "let the model choose".
pub const AUTO: &str = "auto";

/// The `[dictation]` section of the config. The fields hold what the file says; the methods
/// give the values that apply.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct DictationSettings {
    /// Language codes of `toolcrab_speech::languages::LANGUAGES`.
    pub languages: Vec<String>,
    /// `AUTO` or one language code. A code that is not among the applied `languages` counts as
    /// `AUTO`.
    pub fallback_language: String,
    /// An id of `toolcrab_speech::models::MODELS`.
    pub model: String,
    /// An `AudioDays` word. A value that is not a string reads as an unknown word.
    #[serde(deserialize_with = "word_or_unknown")]
    pub audio_days: String,
    /// An `AudioDays` word: how long a dictation with the built-in prompt tag is kept. A value
    /// that is not a string reads as an unknown word.
    #[serde(deserialize_with = "word_or_unknown")]
    pub prompt_days: String,
    /// An `AfterStop` word: deliver a stopped dictation or keep it in review.
    pub after_stop: String,
    /// A `ReviewHotkey` word: what the hotkey does while a review's text is ready.
    pub review_hotkey: String,
    /// Put the text of a finished dictation on the clipboard (not in review).
    pub copy: bool,
    /// Also paste it (see `service::deliver`).
    pub auto_paste: bool,
    /// Starts and stops a dictation from any app; empty for none.
    pub hotkey: String,
    /// A `PanelPlace` word: where the recording panel opens.
    pub panel_place: String,
    /// The panel shows a draft of the words while they are spoken; off: no draft decodes.
    pub live_draft: bool,
    /// Suggest adding a language heard in a dictation outside `languages`
    /// (`service::Snapshot::language_hint`); off: never detected for it, never suggested.
    pub language_hint: bool,
    /// A final chunk that is a phrase of `service::voice` alone is done instead of written;
    /// off: it is ordinary text, in drafts too.
    pub voice_commands: bool,
    /// The built-in replacements apply (`service::builtin`) beside the user's own.
    pub builtin_replacements: bool,
    /// A `toolcrab_llm::ModelKind` id: the text model of the text actions.
    pub text_model: String,
    /// A `service::Keep` word: how long the text model stays in memory.
    pub text_model_keep: String,
    /// Text action ids (`service::actions`) run in this order on each dictation once it is
    /// transcribed, before it is delivered; unknown ids are skipped. Empty: none.
    pub auto_actions: Vec<String>,
    /// `AUTO` or one language code: the language the Translate action writes
    /// (`translate_target`).
    pub translate_to: String,
    /// With `after_stop = paste_and_send` and automatic actions, the result is shown for
    /// `service::review::SEND_PREVIEW_MS` before it is sent; off: sent at once. A value that is
    /// not a bool reads as on.
    #[serde(deserialize_with = "bool_or_on")]
    pub send_preview: bool,
    /// Seconds the panel says a recording stopped with Escape is kept (`saved_note_ms`); 0:
    /// no note.
    pub saved_note_seconds: i64,
    /// Minutes between the notices that a paused recording is still paused
    /// (`pause_reminder_ms`); 0: none.
    pub pause_reminder_minutes: i64,
    /// A system sound when speech is heard while the recording is paused.
    pub pause_sound: bool,
    /// Other apps play quieter while a dictation records (`duck_level`).
    pub duck_others: bool,
    /// Percent of each other app's own volume it plays at while ducked; 0: silent.
    pub duck_percent: i64,
}

/// A string as it is, any other value as an empty word, which no `AudioDays` is.
fn word_or_unknown<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(
        match <Value as serde::Deserialize>::deserialize(deserializer)? {
            Value::String(word) => word,
            _ => String::new(),
        },
    )
}

/// An unknown `audio_days` and an unknown `prompt_days` are each logged once per run.
static UNKNOWN_AUDIO_DAYS_LOGGED: AtomicBool = AtomicBool::new(false);
static UNKNOWN_PROMPT_DAYS_LOGGED: AtomicBool = AtomicBool::new(false);

/// The period of `word`; `Forever` for an unknown one, so a typo deletes nothing.
fn days_or_forever(word: &str, key: &str, logged: &AtomicBool) -> AudioDays {
    AudioDays::from_config(word).unwrap_or_else(|| {
        if !logged.swap(true, Ordering::Relaxed) {
            log::warn!("unknown `{key}` in the [dictation] section; nothing is deleted for it");
        }
        AudioDays::Forever
    })
}

/// A bool as it is, any other value as `true`: the safe side of a switch that guards sending.
fn bool_or_on<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Flag {
        Bool(bool),
        Other(serde::de::IgnoredAny),
    }
    Ok(
        match <Flag as serde::Deserialize>::deserialize(deserializer)? {
            Flag::Bool(on) => on,
            Flag::Other(_) => true,
        },
    )
}

impl Default for DictationSettings {
    fn default() -> Self {
        Self {
            languages: DEFAULT_LANGUAGES.map(String::from).to_vec(),
            fallback_language: AUTO.into(),
            model: TURBO_Q5.into(),
            audio_days: AudioDays::default().as_config().into(),
            prompt_days: AudioDays::default().as_config().into(),
            after_stop: AfterStop::default().as_config().into(),
            review_hotkey: ReviewHotkey::default().as_config().into(),
            copy: true,
            auto_paste: true,
            hotkey: String::new(),
            panel_place: PanelPlace::default().as_config().into(),
            live_draft: true,
            language_hint: true,
            voice_commands: true,
            builtin_replacements: true,
            text_model: DEFAULT_TEXT_MODEL.id().into(),
            text_model_keep: Keep::default().as_config().into(),
            auto_actions: Vec::new(),
            translate_to: AUTO.into(),
            send_preview: false,
            saved_note_seconds: DEFAULT_SAVED_NOTE_SECONDS,
            pause_reminder_minutes: DEFAULT_PAUSE_REMINDER_MINUTES,
            pause_sound: false,
            duck_others: true,
            duck_percent: DEFAULT_DUCK_PERCENT,
        }
    }
}

impl DictationSettings {
    /// The offered languages of `languages`, each once, in the file's order; the default
    /// languages when none is left.
    pub fn languages(&self) -> Vec<LangCode> {
        let mut kept: Vec<LangCode> = Vec::new();
        for code in &self.languages {
            let code = LangCode(code.clone());
            if languages::tier(&code).is_some() && !kept.contains(&code) {
                kept.push(code);
            }
        }
        if kept.is_empty() {
            DEFAULT_LANGUAGES
                .iter()
                .map(|code| LangCode((*code).into()))
                .collect()
        } else {
            kept
        }
    }

    /// The fallback language; `None` for `AUTO` and for a code outside `languages()`.
    pub fn fallback(&self) -> Option<LangCode> {
        let code = LangCode(self.fallback_language.clone());
        self.languages().contains(&code).then_some(code)
    }

    /// The language the Translate action writes for a text in `source`: `translate_to` when it
    /// is an offered language; otherwise the first of `languages()` other than `source`, else
    /// English unless that is `source`; `None` when there is none.
    pub fn translate_target(&self, source: Option<&str>) -> Option<String> {
        if languages::tier(&LangCode(self.translate_to.clone())).is_some() {
            return Some(self.translate_to.clone());
        }
        let own = self
            .languages()
            .into_iter()
            .find(|code| Some(code.0.as_str()) != source);
        own.map(|code| code.0)
            .or_else(|| (source != Some("en")).then(|| "en".into()))
    }

    /// The catalog model of `model`; the default model for an unknown id.
    pub fn model(&self) -> &'static Model {
        let by_id = |id: &str| MODELS.iter().find(|model| model.id == id);
        by_id(&self.model)
            .or_else(|| by_id(TURBO_Q5))
            .expect("the catalog has the default model")
    }

    /// How long audio is kept; `Forever` for an unknown word.
    pub fn audio_days(&self) -> AudioDays {
        days_or_forever(&self.audio_days, "audio_days", &UNKNOWN_AUDIO_DAYS_LOGGED)
    }

    /// How long a prompt (a dictation with `service::tags::PROMPT`) is kept; `Forever` for an
    /// unknown word.
    pub fn prompt_days(&self) -> AudioDays {
        days_or_forever(
            &self.prompt_days,
            "prompt_days",
            &UNKNOWN_PROMPT_DAYS_LOGGED,
        )
    }

    /// After a config file that failed to load (`loaded` false), `audio_days` and `prompt_days`
    /// are each "forever" unless `raw` holds one the user set since: a default they never
    /// chose deletes nothing.
    pub fn keep_unless_chosen(mut self, loaded: bool, raw: &toolcrab_core::Settings) -> Self {
        if loaded {
            return self;
        }
        let section = raw.other.get(ID);
        let chosen = |key: &str| section.is_some_and(|section| section.get(key).is_some());
        for (key, word) in [
            ("audio_days", &mut self.audio_days),
            ("prompt_days", &mut self.prompt_days),
        ] {
            if !chosen(key) {
                *word = AudioDays::Forever.as_config().into();
            }
        }
        self
    }

    /// Writes into `raw` the value `keep_unless_chosen(false, raw)` applies to each of its keys
    /// that `raw` lacks, so a file saved from `raw` keeps applying it once it loads.
    pub fn fill_unchosen(raw: &mut toolcrab_core::Settings) {
        for key in ["audio_days", "prompt_days"] {
            raw.set_key_if_missing(ID, key, AudioDays::Forever.as_config());
        }
    }

    /// What a stopped dictation does; the default for an unknown word.
    pub fn after_stop(&self) -> AfterStop {
        AfterStop::from_config(&self.after_stop).unwrap_or_default()
    }

    /// What the hotkey does in review; the default for an unknown word.
    pub fn review_hotkey(&self) -> ReviewHotkey {
        ReviewHotkey::from_config(&self.review_hotkey).unwrap_or_default()
    }

    /// The text model; the default for an unknown id.
    pub fn text_model(&self) -> ModelKind {
        ModelKind::from_id(&self.text_model).unwrap_or(DEFAULT_TEXT_MODEL)
    }

    /// How long the text model stays in memory; the default for an unknown word.
    pub fn text_model_keep(&self) -> Keep {
        Keep::from_config(&self.text_model_keep).unwrap_or_default()
    }

    /// Where the recording panel opens; the default for an unknown word.
    pub fn panel_place(&self) -> PanelPlace {
        PanelPlace::from_config(&self.panel_place).unwrap_or_default()
    }

    /// How long the note after a quiet stop shows, in ms; 0: none. The default for a value
    /// outside `0..=MAX_SAVED_NOTE_SECONDS`.
    pub fn saved_note_ms(&self) -> u64 {
        let seconds = u64::try_from(self.saved_note_seconds)
            .ok()
            .filter(|s| *s <= MAX_SAVED_NOTE_SECONDS as u64)
            .unwrap_or(DEFAULT_SAVED_NOTE_SECONDS as u64);
        seconds * 1000
    }

    /// How often a paused recording says it is still paused, in ms; 0: never. The default for
    /// a value outside `0..=MAX_PAUSE_REMINDER_MINUTES`.
    pub fn pause_reminder_ms(&self) -> u64 {
        let minutes = u64::try_from(self.pause_reminder_minutes)
            .ok()
            .filter(|m| *m <= MAX_PAUSE_REMINDER_MINUTES as u64)
            .unwrap_or(DEFAULT_PAUSE_REMINDER_MINUTES as u64);
        minutes * 60 * 1000
    }

    /// The level other apps play at while a dictation records, as a fraction of their own
    /// volume (`toolcrab_core::duck::Ducking::hold`); `None`: they are not lowered. The default
    /// for a `duck_percent` outside `0..=100`.
    pub fn duck_level(&self) -> Option<f32> {
        let percent = Some(self.duck_percent)
            .filter(|p| (0..=MAX_DUCK_PERCENT).contains(p))
            .unwrap_or(DEFAULT_DUCK_PERCENT);
        self.duck_others.then(|| percent as f32 / 100.0)
    }
}

/// `saved_note_seconds`: its default, its largest value and the choices the Settings page offers
/// (0 is off).
pub const DEFAULT_SAVED_NOTE_SECONDS: i64 = 4;
pub const MAX_SAVED_NOTE_SECONDS: i64 = 15;
pub const SAVED_NOTE_CHOICES: [i64; 5] = [0, 2, 4, 6, 10];

/// `pause_reminder_minutes`: its default, its largest value and the choices the Settings page
/// offers (0 is off).
pub const DEFAULT_PAUSE_REMINDER_MINUTES: i64 = 5;
pub const MAX_PAUSE_REMINDER_MINUTES: i64 = 15;
pub const PAUSE_REMINDER_CHOICES: [i64; 5] = [0, 2, 5, 10, 15];

/// `duck_percent`: its default, its largest value and the choices the Settings page offers
/// (0 is silent).
pub const DEFAULT_DUCK_PERCENT: i64 = 20;
pub const MAX_DUCK_PERCENT: i64 = 100;
pub const DUCK_PERCENT_CHOICES: [i64; 3] = [0, 20, 50];

/// The `[dictation]` settings for the settings registry.
pub fn settings() -> Vec<SettingSpec> {
    let defaults = DictationSettings::default();
    let spec = |key, label, kind, default, description| {
        SettingSpec::new(ID, key, label, kind, default, description).page("Dictation")
    };
    let codes: Vec<&'static str> = LANGUAGES.iter().map(|language| language.code).collect();
    vec![
        spec(
            "languages",
            "Languages",
            Kind::List {
                members: Some(codes.clone()),
            },
            json!(defaults.languages),
            "The languages you dictate in. With one, it is never detected; with none, en.",
        ),
        spec(
            "fallback_language",
            "When the language is unclear",
            Kind::Enum([AUTO].into_iter().chain(codes.clone()).collect()),
            json!(defaults.fallback_language),
            "The language of speech whose language cannot be told: auto (the speech model picks) \
             or one of the chosen languages; any other code counts as auto.",
        ),
        spec(
            "model",
            "Speech model",
            Kind::Enum(MODELS.iter().map(|model| model.id).collect()),
            json!(defaults.model),
            "The Whisper model that turns speech into text; it is downloaded once.",
        ),
        spec(
            "audio_days",
            "Keep recordings",
            Kind::Enum(AudioDays::ALL.map(AudioDays::as_config).to_vec()),
            json!(defaults.audio_days),
            "Days the audio of a transcribed dictation is kept (1, 7, 30 or forever); the text is \
             always kept.",
        ),
        spec(
            "prompt_days",
            "Keep prompts",
            Kind::Enum(AudioDays::ALL.map(AudioDays::as_config).to_vec()),
            json!(defaults.prompt_days),
            "Days a transcribed dictation tagged Prompt (pasted into another app) is kept, with \
             its text and audio (1, 7, 30 or forever).",
        ),
        spec(
            "after_stop",
            "After stopping",
            Kind::Enum(AfterStop::ALL.map(AfterStop::as_config).to_vec()),
            json!(defaults.after_stop),
            "paste: the text is copied and pasted at once, as the two settings below say. \
             paste_and_send: the same, and Enter is pressed after a paste that happened. review: \
             the panel keeps the text to read and edit, then pastes it into the app the \
             dictation started in, or copies it.",
        ),
        spec(
            "review_hotkey",
            "Hotkey while the text is shown",
            Kind::Enum(ReviewHotkey::ALL.map(ReviewHotkey::as_config).to_vec()),
            json!(defaults.review_hotkey),
            "With after_stop = review, a press of the hotkey once the text is ready: paste (as \
             the Paste button, the text as corrected), paste_and_send (as Paste and send; paste \
             where sending is not offered) or new_dictation (starts the next one). Where the \
             panel cannot paste, the press copies.",
        ),
        spec(
            "copy",
            "Copy the text",
            Kind::Bool,
            json!(defaults.copy),
            "A finished dictation goes to the clipboard. Once it is pasted, the clipboard gets \
             back what it held before, or is emptied when it held nothing or a secret; when what \
             it held could not be read, the pasted text stays instead of emptying it. A text \
             only copied stays there.",
        ),
        spec(
            "auto_paste",
            "Paste automatically",
            Kind::Bool,
            json!(defaults.auto_paste),
            "Also paste the copied text when the app that was in front at the start still is \
             (needs Accessibility). A second after the paste, the clipboard gets back what it \
             held before the dictation, as `copy` says.",
        ),
        spec(
            "panel_place",
            "Panel place",
            Kind::Enum(PanelPlace::ALL.map(PanelPlace::as_config).to_vec()),
            json!(defaults.panel_place),
            "Where the recording panel opens: at the bottom centre of the screen, or by the text \
             caret of the app the dictation started in (bottom centre where it is unknown).",
        ),
        spec(
            "live_draft",
            "Show text while speaking",
            Kind::Bool,
            json!(defaults.live_draft),
            "The recording panel shows a draft of the words as they are spoken, replaced by the \
             final text after each pause. Turned off by itself for the session on hardware too \
             slow to keep up.",
        ),
        spec(
            "language_hint",
            "Suggest other languages",
            Kind::Bool,
            json!(defaults.language_hint),
            "After a dictation clearly in a language that is not among the chosen ones, suggest \
             adding it. Off: the language is never looked for.",
        ),
        spec(
            "voice_commands",
            "Voice commands",
            Kind::Bool,
            json!(defaults.voice_commands),
            "A command phrase at the end of what was said, followed by a pause, is done instead \
             of written: the built-in ones such as \"new line\" or \"stop recording\" (English, \
             Ukrainian, Russian), the user's own phrases (dictation.voice_phrases) and own \
             commands (dictation.voice_commands). Off: they are written as words.",
        ),
        toolcrab_ui::hotkeys::when_applied(spec(
            "hotkey",
            "Global hotkey",
            Kind::Text {
                check: Some(|text| toolcrab_platform::Hotkey::parse(text).map(|_| ())),
            },
            json!(defaults.hotkey),
            toolcrab_ui::hotkey_setting_description!(
                "Starts and stops a dictation from any app, such as \"ctrl+opt+cmd+d\"; empty for none."
            ),
        )),
        spec(
            "builtin_replacements",
            "Write product names correctly",
            Kind::Bool,
            json!(defaults.builtin_replacements),
            "Common product and tool names the speech model writes wrongly become their right \
             spelling, beside your own replacements, which win. Each can be switched off with \
             dictation.replacement_builtin.",
        ),
        spec(
            "text_model",
            "Text model",
            Kind::Enum(TEXT_MODELS.iter().map(|model| model.kind.id()).collect()),
            json!(defaults.text_model),
            "The model on this computer that rewrites dictated text; it is downloaded once. \
             gemma-4-e2b is the lightest, gemma-4-e4b suits 8 GB of memory and more, gemma-4-12b \
             writes better and needs 16 GB.",
        ),
        spec(
            "text_model_keep",
            "Keep the text model in memory",
            Kind::Enum(Keep::ALL.map(Keep::as_config).to_vec()),
            json!(defaults.text_model_keep),
            "How long the text model stays in memory after it answers: at_once (unloaded after \
             each answer), five_minutes (after five minutes without one) or while_running (while \
             the app runs). An idle model is unloaded sooner when another model needs the memory. \
             Loading it again takes a second or two.",
        ),
        spec(
            "auto_actions",
            "Text actions after stopping",
            Kind::List { members: None },
            json!(defaults.auto_actions),
            "Text action ids (see dictation.actions) run in this order on each dictation once it \
             is transcribed, before it is pasted or shown; unknown ids are skipped. Runs only \
             while the text model is there. A failure or a cancel shows the text in the panel \
             instead of pasting it.",
        ),
        spec(
            "translate_to",
            "Translate into",
            Kind::Enum([AUTO].into_iter().chain(codes).collect()),
            json!(defaults.translate_to),
            "The language the Translate action writes: auto (the first of the chosen languages \
             that is not the text's own, else English) or one language code.",
        ),
        spec(
            "send_preview",
            "Show the text before sending",
            Kind::Bool,
            json!(defaults.send_preview),
            "When text actions after stopping ran and the stop pastes and sends (after_stop = \
             paste_and_send, or a stop with the ending paste_and_send), the panel shows the \
             result for two seconds before it is pasted and sent; it can be held or sent at once. \
             Off: sent at once.",
        ),
        spec(
            "saved_note_seconds",
            "Show that Escape kept the recording",
            Kind::Integer {
                min: 0,
                max: MAX_SAVED_NOTE_SECONDS,
            },
            json!(defaults.saved_note_seconds),
            "Seconds the panel shows, after Escape stopped a recording, that it is kept in the \
             Dictation list (or that nothing was heard); 0: the panel closes at once.",
        ),
        spec(
            "pause_reminder_minutes",
            "Remind that the recording is paused",
            Kind::Integer {
                min: 0,
                max: MAX_PAUSE_REMINDER_MINUTES,
            },
            json!(defaults.pause_reminder_minutes),
            "Minutes after which, and again every as many minutes, a notice says a paused \
             recording is still paused (the microphone stays on while paused); 0: no reminder. \
             The recording never stops by itself.",
        ),
        spec(
            "pause_sound",
            "Sound when speaking while paused",
            Kind::Bool,
            json!(defaults.pause_sound),
            "A short system sound when speech is heard while the recording is paused, at most \
             once in 30 seconds.",
        ),
        spec(
            "duck_others",
            "Lower other apps while dictating",
            Kind::Bool,
            json!(defaults.duck_others),
            "Other apps play quieter while a dictation records, at duck_percent of their own \
             volume, and come back when it stops; a pause keeps them lower. Needs Per-app audio. \
             Music production apps are not changed; call apps only with audio.allow_call_apps.",
        ),
        spec(
            "duck_percent",
            "Level of other apps",
            Kind::Integer {
                min: 0,
                max: MAX_DUCK_PERCENT,
            },
            json!(defaults.duck_percent),
            "Percent of its own volume each other app plays at while a dictation records, with \
             duck_others on; 0: silent.",
        ),
    ]
}

/// Called after each change of the service, on the service's thread; keep it short.
pub type OnChange = Arc<dyn Fn() + Send + Sync>;

/// The running service with its call thread.
struct Running {
    handle: DictationHandle,
    calls: Calls,
}

/// What the feature and its UI share: the settings, the running service, the UI's hook.
#[derive(Default)]
pub struct Shared {
    settings: Mutex<DictationSettings>,
    running: Mutex<Option<Running>>,
    on_change: Mutex<Option<OnChange>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Shared {
    /// Takes `[dictation]`; a running service gets it on the call thread.
    pub fn set_settings(&self, settings: DictationSettings) {
        *lock(&self.settings) = settings.clone();
        if let Some(running) = lock(&self.running).as_ref() {
            let handle = running.handle.clone();
            running.calls.run(move || {
                if let Err(error) = handle.apply_settings(settings) {
                    log::error!("the dictation settings: {error}");
                }
            });
        }
    }

    /// Calls `on_change` after each change of the service, also its start and its stop.
    pub fn set_on_change(&self, on_change: OnChange) {
        *lock(&self.on_change) = Some(on_change);
    }

    /// Whether a dictation records now; never waits for the service.
    pub fn recording(&self) -> bool {
        lock(&self.running)
            .as_ref()
            .is_some_and(|running| running.handle.elapsed().is_some())
    }

    /// The chosen model's state; `None` while the service does not run. Never waits for it.
    pub fn model(&self) -> Option<service::ModelState> {
        lock(&self.running).as_ref().map(|running| {
            running
                .handle
                .read_snapshot(|snapshot| snapshot.model.clone())
        })
    }

    /// Whether a dictation records or one of this session awaits its text; `Idle` while the
    /// service does not run. Never waits for it.
    pub fn phase(&self) -> ui::panel::Phase {
        lock(&self.running)
            .as_ref()
            .map_or(ui::panel::Phase::Idle, |running| {
                running.handle.read_snapshot(ui::panel::phase)
            })
    }

    /// The microphone's level per frequency band, lowest first, in dB relative to a full-scale
    /// sine (`f32::NEG_INFINITY` is silence); `None` while nothing records or the service does
    /// not run.
    pub fn bands(&self) -> Option<[f32; BANDS]> {
        let running = lock(&self.running);
        let handle = &running.as_ref()?.handle;
        handle.elapsed().map(|_| handle.bands())
    }

    /// `read` of the service's latest snapshot; `None` while it does not run. Never waits for
    /// it; `read` must stay short.
    pub fn read_snapshot<R>(&self, read: impl FnOnce(&service::Snapshot) -> R) -> Option<R> {
        lock(&self.running)
            .as_ref()
            .map(|running| running.handle.read_snapshot(read))
    }

    /// How long the recording runs; `None` while nothing records or the service does not run.
    pub fn elapsed(&self) -> Option<Duration> {
        lock(&self.running).as_ref()?.handle.elapsed()
    }

    /// How long the recording has been paused; `None` while it writes, nothing records or the
    /// service does not run.
    pub fn paused_for(&self) -> Option<Duration> {
        lock(&self.running).as_ref()?.handle.paused_for()
    }

    /// Where the playback is (`service::Snapshot::playing` says what plays); `None` while
    /// nothing plays or the service does not run. Never waits for it.
    pub fn play_position(&self) -> Option<Duration> {
        lock(&self.running).as_ref()?.handle.play_position()
    }

    fn changed(&self) {
        let on_change = lock(&self.on_change).clone();
        if let Some(on_change) = on_change {
            on_change();
        }
    }
}

/// The keep-awake of a recording: its own inhibition, apart from the user's keep-awake switch;
/// nothing where this session cannot keep the machine awake.
#[derive(Default)]
struct SystemAwake(Mutex<Option<Box<dyn toolcrab_platform::AwakeGuard>>>);

impl KeepAwake for SystemAwake {
    fn hold(&self, on: bool) {
        let mut guard = lock(&self.0);
        if let Some(mut held) = guard.take() {
            held.end();
        }
        if on && toolcrab_platform::capabilities().offers(Some(Capability::KeepAwake)) {
            match toolcrab_platform::keep_awake() {
                Ok(held) => *guard = Some(held),
                Err(error) => log::warn!("a dictation cannot keep awake: {error:#}"),
            }
        }
    }
}

/// Makes `dir` and keeps it out of backups; a failure is logged and changes nothing else.
fn keep_out_of_backups(dir: &Path) {
    let result = toolcrab_platform::owner_only::create_dirs(dir)
        .map_err(|error| BackupExclusionError::Failed(format!("{}: {error}", dir.display())))
        .and_then(|()| toolcrab_platform::exclude_from_backup(dir));
    if let Err(BackupExclusionError::Failed(why)) = result {
        log::warn!("the speech models are not excluded from backups: {why}");
    }
}

/// `models::Facts` of this computer with `memory` bytes.
pub(crate) fn this_machine(memory: u64) -> Facts {
    Facts {
        memory,
        cores: std::thread::available_parallelism().map_or(1, |n| n.get()),
        apple_silicon: cfg!(all(target_os = "macos", target_arch = "aarch64")),
    }
}

/// The speech model for a machine with `facts`: the one `models::suggest` offers, the lightest
/// where dictation is not recommended.
fn model_for(facts: &Facts) -> &'static str {
    match models::suggest(facts) {
        Suggestion::Use(id) | Suggestion::Light(id) => id,
        Suggestion::NotRecommended => SMALL_Q5,
    }
}

/// The speech model a fresh install starts with on this computer with `memory` bytes; `None`
/// while the memory is unknown (the default `model` stays).
pub fn fresh_model(memory: Option<u64>) -> Option<&'static str> {
    memory.map(|memory| model_for(&this_machine(memory)))
}

/// The real parts, the folders under the app's data folder; the text model counted in `budget`
/// when there is one.
fn system_deps(
    notifier: Notifier,
    ducking: Ducking,
    arbiter: Arbiter,
    budget: Option<Arc<Budget>>,
) -> Result<Deps> {
    let data = toolcrab_platform::app_dirs()?.data;
    let models = data.join("models");
    keep_out_of_backups(&models);
    let clock: Arc<dyn service::Clock> = Arc::new(SystemClock);
    let text: Arc<dyn service::TextHolder> = match &budget {
        Some(budget) => Holder::start_sharing(toolcrab_llm::llama::Llama, clock.clone(), budget)?,
        None => Holder::start(toolcrab_llm::llama::Llama, clock.clone())?,
    };
    Ok(Deps {
        rewriter: Arc::new(service::ModelRewriter::new(text.clone())),
        text,
        memory: toolcrab_platform::machine_facts().memory,
        root: data.join(ID),
        models,
        microphone: Box::new(CpalMicrophone),
        speaker: Box::new(CpalSpeaker),
        engines: Box::new(WhisperEngines),
        fetch: Arc::new(HttpFetch(UreqHttp::new())),
        outlet: Box::new(SystemOutlet::new()?),
        clock,
        random: Box::new(service::random_part),
        glances: Box::new(notifier),
        keep_awake: Box::new(SystemAwake::default()),
        ducking,
        call_mode: service::system_call_mode(),
        sounder: Box::new(toolcrab_platform::SystemSounder(service::HEARD_SOUND)),
        arbiter,
    })
}

/// Builds the service's parts from what the app shares (`DictationFeature::deps`).
type MakeDeps = dyn Fn(Notifier, Ducking, Arbiter, Option<Arc<Budget>>) -> Result<Deps>;

pub struct DictationFeature {
    shared: Arc<Shared>,
    notifier: Notifier,
    /// Where a recording lowers other apps.
    ducking: Ducking,
    /// Where a recording stops other voices and the replay takes its turn.
    arbiter: Arbiter,
    /// The memory limit the text model shares with the other models; none: no limit.
    budget: Option<Arc<Budget>>,
    /// The microphone permission a start needs, and the request of the system's prompt (never
    /// a pane).
    permission: fn() -> Permission,
    request: fn() -> bool,
    /// The microphone permission that explains a recording that did not open.
    explain: fn() -> Permission,
    /// Builds the service's parts at each start.
    deps: Box<MakeDeps>,
}

impl Default for DictationFeature {
    fn default() -> Self {
        Self {
            shared: Arc::default(),
            notifier: Notifier::default(),
            ducking: Ducking::default(),
            arbiter: Arbiter::default(),
            budget: None,
            permission: toolcrab_platform::microphone_gate,
            request: toolcrab_platform::prompt_microphone,
            explain: toolcrab_platform::microphone,
            deps: Box::new(system_deps),
        }
    }
}

impl DictationFeature {
    pub fn with_notifier(mut self, notifier: Notifier) -> Self {
        self.notifier = notifier;
        self
    }

    /// Shares `ducking` with the audio feature, which lowers other apps while it is held.
    pub fn with_ducking(mut self, ducking: Ducking) -> Self {
        self.ducking = ducking;
        self
    }

    /// Shares `arbiter` with the other features that sound, so only one voice sounds at a time
    /// and none while a dictation records.
    pub fn with_arbiter(mut self, arbiter: Arbiter) -> Self {
        self.arbiter = arbiter;
        self
    }

    /// Counts the text model in `budget`, the memory limit the app's models share.
    pub fn with_budget(mut self, budget: Arc<Budget>) -> Self {
        self.budget = Some(budget);
        self
    }

    pub fn shared(&self) -> Arc<Shared> {
        self.shared.clone()
    }

    /// Refuses a start the microphone permission does not allow; shows the system's prompt
    /// when it can.
    fn check_microphone(&self) -> Result<()> {
        let access = match mic_access((self.permission)()) {
            MicAccess::Ask if (self.request)() => MicAccess::Go,
            access => access,
        };
        match mic_refusal(access) {
            Some(refusal) => Err(anyhow!(refusal)),
            None => Ok(()),
        }
    }
}

fn id_arg(command: &Command) -> String {
    command.args["id"].as_str().unwrap_or_default().to_string()
}

impl Feature for DictationFeature {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Dictation"
    }

    fn description(&self) -> &'static str {
        "Speech to text on this machine, copied or pasted into the app in front."
    }

    fn start(&mut self) -> Result<()> {
        let deps = (self.deps)(
            self.notifier.clone(),
            self.ducking.clone(),
            self.arbiter.clone(),
            self.budget.clone(),
        )?;
        let settings = lock(&self.shared.settings).clone();
        let handle = DictationHandle::start(deps, settings)?;
        let calls = match Calls::start() {
            Ok(calls) => calls,
            Err(error) => {
                handle.shutdown();
                return Err(error);
            }
        };
        let shared = Arc::downgrade(&self.shared);
        handle.on_change(move || {
            if let Some(shared) = shared.upgrade() {
                shared.changed();
            }
        });
        *lock(&self.shared.running) = Some(Running { handle, calls });
        self.shared.changed();
        Ok(())
    }

    fn stop(&mut self) {
        let running = lock(&self.shared.running).take();
        if let Some(Running { handle, calls }) = running {
            handle.shutdown();
            drop(calls);
            self.shared.changed();
        }
    }

    fn commands(&self) -> Vec<CommandSpec> {
        specs()
    }

    fn handle(&mut self, command: Command) -> Result<Value> {
        let running = lock(&self.shared.running);
        let Some(Running { handle, calls }) = running.as_ref() else {
            bail!("{}", commands::reason(&service::Error::Stopped));
        };
        let handle = handle.clone();
        let answer = |result: Result<Value, service::Error>| {
            result.map_err(|error| commands::reason(&error))
        };
        let explain = self.explain;
        let started = move |result: Result<Value, service::Error>| {
            result.map_err(|error| commands::start_reason(&error, explain()))
        };
        let id = id_arg(&command);
        let agent = toolcrab_core::acting_agent().is_some();
        let number = match command.name.as_str() {
            STATUS => {
                let Some(number) = command.args["call"].as_u64() else {
                    return Ok(commands::status(
                        &handle.snapshot(),
                        handle.elapsed(),
                        handle.paused_for(),
                    ));
                };
                return match calls.answer(number) {
                    Answer::Ready(answer) => answer.map_err(|reason| anyhow!(reason)),
                    Answer::Running => Ok(poll(number)),
                    Answer::Unknown => {
                        bail!("Call {number} has no answer: it was answered already or is too old.")
                    }
                };
            }
            LIST => {
                return handle
                    .read_snapshot(|snapshot| commands::list(snapshot, &command.args))
                    .map_err(|reason| anyhow!(reason));
            }
            TAGS => return Ok(handle.read_snapshot(commands::tags)),
            REPLACEMENTS => return Ok(handle.read_snapshot(commands::replacements)),
            VOICE_PHRASES => return Ok(handle.read_snapshot(commands::voice_phrases)),
            VOICE_COMMANDS => return Ok(handle.read_snapshot(commands::voice_commands)),
            GET => {
                return commands::text(&handle.snapshot(), &id).map_err(|reason| anyhow!(reason));
            }
            TOGGLE | START => {
                self.check_microphone()?;
                let toggle = command.name == TOGGLE;
                calls.submit(move || {
                    started(if toggle {
                        handle.toggle().map(|toggled| match toggled {
                            service::Toggled::Started(id) => json!({ "started": id }),
                            service::Toggled::Stopped(id) => json!({ "stopped": id }),
                        })
                    } else {
                        handle.start_recording().map(|id| json!({ "started": id }))
                    })
                })
            }
            PROBE_START => {
                self.check_microphone()?;
                calls.submit(move || {
                    started(handle.probe_start().map(|seq| json!({ "probe": seq })))
                })
            }
            PROBE_STOP => calls
                .submit(move || answer(handle.probe_stop().map(|()| json!({ "stopped": true })))),
            PROBE_CANCEL => calls.submit(move || {
                answer(handle.probe_cancel().map(|()| json!({ "cancelled": true })))
            }),
            STOP => {
                let quiet = command.args["quiet"].as_bool().unwrap_or(false);
                let ending = match command.args["ending"].as_str() {
                    None => service::Ending::AsSet,
                    Some(_) if quiet => {
                        return Err(anyhow!(
                            "`ending` does not go with `quiet`: a quiet stop hands nothing on."
                        ));
                    }
                    Some(key) => service::Ending::from_key(key).ok_or_else(|| {
                        anyhow!("No ending `{key}`: review, paste or paste_and_send.")
                    })?,
                };
                calls.submit(move || {
                    let stopped = if quiet {
                        handle.stop_quietly()
                    } else {
                        handle.stop_to(ending, agent)
                    };
                    answer(stopped.map(|id| json!({ "stopped": id })))
                })
            }
            DISCARD => calls
                .submit(move || answer(handle.discard().map(|()| json!({ "discarded": true })))),
            PAUSE => {
                calls.submit(move || answer(handle.pause().map(|()| json!({ "paused": true }))))
            }
            RESUME => {
                calls.submit(move || answer(handle.resume().map(|()| json!({ "resumed": true }))))
            }
            NOTE_CLOSE => calls
                .submit(move || answer(handle.note_close().map(|()| json!({ "closed": true })))),
            COPY => calls.submit(move || {
                answer(
                    handle
                        .copy(&id)
                        .map(|()| json!({ "id": id, "copied": true })),
                )
            }),
            PASTE => calls.submit(move || {
                answer(
                    handle
                        .paste(&id)
                        .map(|()| json!({ "id": id, "pasted": true })),
                )
            }),
            RETRY if id.is_empty() => calls
                .submit(move || answer(handle.retry_failed(agent).map(|n| json!({ "queued": n })))),
            RETRY => calls.submit(move || {
                answer(
                    handle
                        .retry(&id, agent)
                        .map(|()| json!({ "id": id, "queued": true })),
                )
            }),
            EDIT => {
                let text = command.args["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                calls.submit(move || {
                    answer(
                        handle
                            .edit(&id, &text)
                            .map(|changed| json!({ "id": id, "edited": changed })),
                    )
                })
            }
            REVIEW_PASTE | REVIEW_COPY | REVIEW_CLOSE => {
                let text = command.args["text"].as_str().map(str::to_string);
                let send = command.args["send"].as_bool().unwrap_or(false);
                let which = command.name.clone();
                calls.submit(move || {
                    let text = text.as_deref();
                    answer(match which.as_str() {
                        REVIEW_PASTE => handle
                            .review_paste(&id, text, send)
                            .map(|()| json!({ "id": id, "pasting": true, "send": send })),
                        REVIEW_COPY => handle
                            .review_copy(&id, text)
                            .map(|()| json!({ "id": id, "copied": true })),
                        _ => handle
                            .review_close(&id, text)
                            .map(|()| json!({ "id": id, "closed": true })),
                    })
                })
            }
            REVIEW_CONTINUE => {
                self.check_microphone()?;
                let text = command.args["text"].as_str().map(str::to_string);
                let at = command.args["at"]
                    .as_u64()
                    .map(|at| usize::try_from(at).unwrap_or(usize::MAX));
                calls.submit(move || {
                    answer(
                        handle
                            .review_continue(&id, text.as_deref(), at)
                            .map(|()| json!({ "id": id, "continued": true })),
                    )
                })
            }
            REVIEW_HOLD => calls.submit(move || {
                answer(
                    handle
                        .review_hold(&id)
                        .map(|held| json!({ "id": id, "held": held })),
                )
            }),
            PLAY => {
                let from_ms = command.args["from_ms"].as_u64();
                calls.submit(move || {
                    answer(handle.play(&id, from_ms).map(|playing| {
                        json!({
                            "id": playing.id,
                            "from_ms": from_ms.unwrap_or(0),
                            "duration_ms": playing.duration_ms,
                        })
                    }))
                })
            }
            PLAY_STOP => {
                calls.submit(move || answer(handle.play_stop().map(|id| json!({ "stopped": id }))))
            }
            DELETE => calls.submit(move || {
                answer(
                    handle
                        .delete(&id)
                        .map(|()| json!({ "id": id, "deleted": true })),
                )
            }),
            TAG_ADD | TAG_REMOVE | TAG_RENAME | TAG_DELETE => {
                let word = |key: &str| command.args[key].as_str().unwrap_or_default().to_string();
                let (tag, name) = (word("tag"), word("name"));
                let which = command.name.clone();
                calls.submit(move || {
                    answer(match which.as_str() {
                        TAG_ADD => handle
                            .tag_add(&id, &tag)
                            .map(|tag| json!({ "id": id, "tag": tag_answer(&tag) })),
                        TAG_REMOVE => handle
                            .tag_remove(&id, &tag)
                            .map(|()| json!({ "id": id, "removed": tag })),
                        TAG_RENAME => handle
                            .tag_rename(&tag, &name)
                            .map(|tag| json!({ "renamed": tag_answer(&tag) })),
                        _ => handle
                            .tag_delete(&tag)
                            .map(|tag| json!({ "deleted": tag_answer(&tag) })),
                    })
                })
            }
            REPLACEMENT_BUILTIN => {
                let word = |key: &str| command.args[key].as_str().map(str::to_string);
                let (heard, written) = (word("heard"), word("written"));
                let on = command.args["on"].as_bool().unwrap_or(true);
                calls.submit(move || {
                    answer(match (heard, written) {
                        (Some(_), Some(_)) => Err(service::Error::HeardAndWritten),
                        (None, Some(written)) => {
                            handle.replacement_builtin_name(&written, on).map(|list| {
                                let heard: Vec<&str> =
                                    list.iter().map(|e| e.heard.as_str()).collect();
                                let name = &list[0].written;
                                json!({ "builtin": { "written": name, "heard": heard, "on": on } })
                            })
                        }
                        (heard, None) => handle
                            .replacement_builtin(&heard.unwrap_or_default(), on)
                            .map(|e| {
                                let mut entry = replacement_answer(&e);
                                entry["on"] = json!(on);
                                json!({ "builtin": entry })
                            }),
                    })
                })
            }
            REPLACEMENT_ADD | REPLACEMENT_REMOVE => {
                let word = |key: &str| command.args[key].as_str().unwrap_or_default().to_string();
                let (heard, written) = (word("heard"), word("written"));
                let add = command.name == REPLACEMENT_ADD;
                calls.submit(move || {
                    answer(if add {
                        handle
                            .replacement_add(&heard, &written)
                            .map(|e| json!({ "added": replacement_answer(&e) }))
                    } else {
                        handle
                            .replacement_remove(&heard)
                            .map(|e| json!({ "removed": e.as_ref().map(replacement_answer) }))
                    })
                })
            }
            VOICE_PHRASE_ADD | VOICE_PHRASE_REMOVE => {
                let key = command.args["command"].as_str().unwrap_or_default();
                let Some(said) = service::voice::Command::from_key(key) else {
                    bail!("No voice command `{key}`; see dictation.voice_phrase_add for them.");
                };
                let phrase = command.args["phrase"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let add = command.name == VOICE_PHRASE_ADD;
                calls.submit(move || {
                    answer(if add {
                        handle
                            .voice_phrase_add(said, &phrase)
                            .map(|p| json!({ "added": voice_phrase_answer(&p) }))
                    } else {
                        handle
                            .voice_phrase_remove(said, &phrase)
                            .map(|p| json!({ "removed": p.as_ref().map(voice_phrase_answer) }))
                    })
                })
            }
            VOICE_COMMAND_ADD | VOICE_COMMAND_UPDATE => {
                let effect =
                    voice_command_effect(&command.args).map_err(|reason| anyhow!(reason))?;
                let phrases: Option<Vec<String>> = match &command.args["phrases"] {
                    Value::Array(list) => list
                        .iter()
                        .map(|p| p.as_str().map(str::to_string))
                        .collect(),
                    Value::String(one) => Some(vec![one.clone()]),
                    _ => None,
                };
                let name = command.args["name"].as_str().map(str::to_string);
                let add = command.name == VOICE_COMMAND_ADD;
                if add && effect.is_none() {
                    bail!("Give `effect`: insert or stop.");
                }
                calls.submit(move || {
                    answer(match (add, effect) {
                        (true, Some(effect)) => handle
                            .voice_command_add(
                                name.as_deref().unwrap_or_default(),
                                &phrases.unwrap_or_default(),
                                effect,
                            )
                            .map(|c| json!({ "added": voice_command_answer(&c) })),
                        (_, effect) => {
                            let change = service::CommandChange {
                                id,
                                name,
                                phrases,
                                effect,
                            };
                            handle
                                .voice_command_update(change)
                                .map(|c| json!({ "updated": voice_command_answer(&c) }))
                        }
                    })
                })
            }
            VOICE_COMMAND_REMOVE => calls.submit(move || {
                answer(
                    handle
                        .voice_command_remove(&id)
                        .map(|c| json!({ "removed": c.as_ref().map(voice_command_answer) })),
                )
            }),
            DELETE_PROMPTS => calls.submit(move || {
                answer(
                    handle
                        .delete_prompts()
                        .map(|deleted| json!({ "deleted": deleted })),
                )
            }),
            DISMISS_LANGUAGE_HINT => calls.submit(move || {
                answer(
                    handle
                        .dismiss_language_hint()
                        .map(|()| json!({ "dismissed": true })),
                )
            }),
            MODEL_DOWNLOAD => calls.submit(move || {
                answer(
                    handle
                        .model_download()
                        .map(|()| json!({ "downloading": true })),
                )
            }),
            MODEL_CANCEL => calls.submit(move || {
                answer(handle.model_cancel().map(|()| json!({ "cancelled": true })))
            }),
            MODEL_DELETE => calls.submit(move || {
                answer(
                    handle
                        .model_delete(&id)
                        .map(|deleted| json!({ "id": id, "deleted": deleted })),
                )
            }),
            ACTIONS => return Ok(handle.read_snapshot(commands::actions)),
            ACTION_RUN => {
                let chain: Vec<String> = match &command.args["actions"] {
                    Value::Array(ids) => ids
                        .iter()
                        .map(|id| id.as_str().map(str::to_string))
                        .collect::<Option<_>>()
                        .unwrap_or_default(),
                    Value::String(one) => vec![one.clone()],
                    _ => Vec::new(),
                };
                let text = command.args["text"].as_str().map(str::to_string);
                let to = command.args["to"].as_str().map(str::to_string);
                calls.submit(move || {
                    answer(
                        handle
                            .action_run(&id, &chain, text.as_deref(), to.as_deref())
                            .map(|()| json!({ "id": id, "running": chain })),
                    )
                })
            }
            ACTION_CANCEL => calls.submit(move || {
                answer(
                    handle
                        .action_cancel()
                        .map(|cancelled| json!({ "cancelled": cancelled })),
                )
            }),
            UNDO => calls.submit(move || {
                answer(
                    handle
                        .undo(&id)
                        .map(|()| json!({ "id": id, "undone": true })),
                )
            }),
            ACTION_ADD | ACTION_UPDATE | ACTION_RESET | ACTION_REMOVE => {
                let word = |key: &str| command.args[key].as_str().map(str::to_string);
                let (action, name, instruction) =
                    (word("action"), word("name"), word("instruction"));
                let action = action.unwrap_or_default();
                let which = command.name.clone();
                calls.submit(move || {
                    let result = match which.as_str() {
                        ACTION_ADD => handle
                            .action_add(
                                name.as_deref().unwrap_or_default(),
                                instruction.as_deref().unwrap_or_default(),
                            )
                            .map(|a| ("added", a)),
                        ACTION_UPDATE => handle
                            .action_update(&action, name.as_deref(), instruction.as_deref())
                            .map(|a| ("updated", a)),
                        ACTION_RESET => handle.action_reset(&action).map(|a| ("reset", a)),
                        _ => handle.action_remove(&action).map(|a| ("removed", a)),
                    };
                    answer(result.map(|(done, a)| json!({ done: action_answer(&a) })))
                })
            }
            TEXT_MODEL_DOWNLOAD | TEXT_MODEL_DELETE => {
                let kind = commands::text_kind(&id)
                    .map_err(|reason| anyhow!(reason))?
                    .unwrap_or_else(|| handle.snapshot().text_model.chosen);
                if command.name == TEXT_MODEL_DOWNLOAD {
                    calls.submit(move || {
                        answer(
                            handle
                                .text_model_download(kind)
                                .map(|()| json!({ "id": kind.id(), "downloading": true })),
                        )
                    })
                } else {
                    calls.submit(move || {
                        answer(
                            handle
                                .text_model_delete(kind)
                                .map(|deleted| json!({ "id": kind.id(), "deleted": deleted })),
                        )
                    })
                }
            }
            TEXT_MODEL_CANCEL => calls.submit(move || {
                answer(
                    handle
                        .text_model_cancel()
                        .map(|()| json!({ "cancelled": true })),
                )
            }),
            other => bail!("unknown command `{other}`"),
        };
        Ok(poll(number))
    }
}

#[cfg(test)]
mod feature_tests {
    use super::*;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use toolcrab_core::{CommandError, ErrorCode, Registry};

    use service::tests::{Rig, one, rig, saved, settings, wait_for};

    fn feature(rig: &Rc<Rig>, permission: fn() -> Permission, request: fn() -> bool) -> Registry {
        let rig = rig.clone();
        let feature = DictationFeature {
            shared: Arc::default(),
            notifier: Notifier::default(),
            ducking: Ducking::default(),
            arbiter: Arbiter::default(),
            budget: None,
            permission,
            request,
            explain: permission,
            deps: Box::new(move |_, _, _, _| Ok(rig.deps())),
        };
        feature.shared.set_settings(settings());
        let mut registry = Registry::default();
        registry.register(Box::new(feature));
        assert!(registry.sync(&|_| true).is_empty());
        registry
    }

    fn granted() -> Permission {
        Permission::Granted
    }

    fn run(registry: &mut Registry, name: &str, args: Value) -> Result<Value, CommandError> {
        registry.dispatch(Command::new(name, args))
    }

    /// Runs `name` and follows its poll like the CLI.
    fn call(registry: &mut Registry, name: &str, args: Value) -> Result<Value, CommandError> {
        let mut answer = run(registry, name, args)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while let Some(poll) = answer.get("poll").cloned() {
            assert!(std::time::Instant::now() < deadline, "polling too long");
            std::thread::sleep(std::time::Duration::from_millis(1));
            answer = run(
                registry,
                poll["command"].as_str().unwrap(),
                poll["args"].clone(),
            )?;
        }
        Ok(answer)
    }

    fn state(registry: &mut Registry, id: &str) -> String {
        let list = run(registry, LIST, json!({})).unwrap();
        list["dictations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["id"] == id)
            .map_or_else(String::new, |d| d["state"].as_str().unwrap().to_string())
    }

    #[test]
    fn a_dictation_through_the_commands_records_transcribes_and_reads_back() {
        let rig = Rc::new(rig("feature-commands"));
        rig.install();
        let mut registry = feature(&rig, granted, || false);
        let first = run(&mut registry, TOGGLE, json!({})).unwrap();
        assert_eq!(
            first["poll"]["command"], STATUS,
            "the call runs off the main thread"
        );
        let mut answer = first;
        while answer.get("poll").is_some() {
            answer = run(&mut registry, STATUS, answer["poll"]["args"].clone()).unwrap();
        }
        let id = answer["started"].as_str().unwrap().to_string();
        let status = run(&mut registry, STATUS, json!({})).unwrap();
        assert_eq!(status["recording"], json!(id));
        rig.mic.push(&one(1));
        let path = rig.store().audio_path(&id).unwrap();
        wait_for("the writer", || {
            toolcrab_speech::wav::sample_count(&path).is_ok_and(|n| n as usize == one(1).len())
        });
        assert_eq!(
            call(&mut registry, TOGGLE, json!({})).unwrap(),
            json!({ "stopped": id })
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while state(&mut registry, &id) != "done" {
            assert!(std::time::Instant::now() < deadline, "not transcribed");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let got = run(&mut registry, GET, json!({ "id": id })).unwrap();
        let text = got["text"].as_str().unwrap().to_string();
        assert!(!text.is_empty());
        for name in [STATUS, LIST] {
            let answer = run(&mut registry, name, json!({})).unwrap().to_string();
            assert!(!answer.contains(&text), "{name} leaks the text: {answer}");
        }
        let copied = call(&mut registry, COPY, json!({ "id": id })).unwrap();
        assert_eq!(copied, json!({ "id": id, "copied": true }));
        let error = call(&mut registry, COPY, json!({ "id": "nope" })).unwrap_err();
        assert_eq!(error.code, ErrorCode::Failed);
        assert!(error.message.contains("nope"), "{}", error.message);
        assert_eq!(
            call(&mut registry, DELETE, json!({ "id": id })).unwrap(),
            json!({ "id": id, "deleted": true })
        );
        assert_eq!(state(&mut registry, &id), "", "gone");
        let error = call(&mut registry, STOP, json!({})).unwrap_err();
        assert!(
            error.message.contains("No dictation is recording"),
            "{}",
            error.message
        );
        for ending in ["review", "paste", "paste_and_send"] {
            let error = call(&mut registry, STOP, json!({ "ending": ending })).unwrap_err();
            assert!(
                error.message.contains("No dictation is recording"),
                "{ending}: taken, then nothing to stop: {}",
                error.message
            );
        }
        for ending in [json!("as_set"), json!("Paste"), json!(""), json!(1)] {
            let error = call(&mut registry, STOP, json!({ "ending": ending })).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidArgs, "{ending}");
        }
        let error = call(
            &mut registry,
            STOP,
            json!({ "quiet": true, "ending": "paste" }),
        );
        let error = error.unwrap_err();
        assert!(error.message.contains("`quiet`"), "{}", error.message);
        let quiet_without = json!({ "quiet": false, "ending": "review" });
        let error = call(&mut registry, STOP, quiet_without).unwrap_err();
        assert!(
            error.message.contains("No dictation is recording"),
            "{}",
            error.message
        );
        registry.sync(&|_| false);
    }

    #[test]
    fn an_agents_stop_through_the_command_is_pinned_without_enter_and_the_users_is_not() {
        for agent in [false, true] {
            let rig = Rc::new(rig(&format!("feature-agent-stop-{agent}")));
            let mut registry = feature(&rig, granted, || false);
            let started = call(&mut registry, TOGGLE, json!({})).unwrap();
            let id = started["started"].as_str().unwrap().to_string();
            let stop = |registry: &mut Registry| call(registry, STOP, json!({}));
            let stopped = if agent {
                toolcrab_core::as_agent("claude", || stop(&mut registry))
            } else {
                stop(&mut registry)
            };
            assert_eq!(stopped.unwrap(), json!({ "stopped": id }));
            let saved = rig.store().load(&id).unwrap().expect("kept");
            let pinned = service::StopWith {
                action: None,
                ending: service::Ending::Paste,
            };
            assert_eq!(saved.stopped_by, agent.then_some(pinned), "agent {agent}");
            registry.sync(&|_| false);
        }
    }

    #[test]
    fn edit_and_play_through_the_commands() {
        let rig = Rc::new(rig("feature-edit-play"));
        let id = "20261120T000000-0001";
        saved(&rig.store(), id, service::State::Done, Some(&one(1)));
        let mut registry = feature(&rig, granted, || false);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while run(&mut registry, STATUS, json!({})).unwrap()["loaded"] != true {
            assert!(std::time::Instant::now() < deadline, "not loaded");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(
            call(&mut registry, EDIT, json!({ "id": id, "text": " Mine. " })).unwrap(),
            json!({ "id": id, "edited": true })
        );
        assert_eq!(
            call(&mut registry, EDIT, json!({ "id": id, "text": "Mine." })).unwrap(),
            json!({ "id": id, "edited": false })
        );
        let got = run(&mut registry, GET, json!({ "id": id })).unwrap();
        assert_eq!(got["text"], "Mine.");
        let empty = call(&mut registry, EDIT, json!({ "id": id, "text": "  " })).unwrap_err();
        assert!(empty.message.contains("empty"), "{}", empty.message);
        assert_eq!(
            call(&mut registry, PLAY, json!({ "id": id, "from_ms": 1_500 })).unwrap(),
            json!({ "id": id, "from_ms": 1_500, "duration_ms": 6_000 })
        );
        assert_eq!(
            call(&mut registry, PLAY_STOP, json!({})).unwrap(),
            json!({ "stopped": id })
        );
        assert_eq!(
            call(&mut registry, PLAY_STOP, json!({})).unwrap(),
            json!({ "stopped": null })
        );
        let late = call(&mut registry, PLAY, json!({ "id": id, "from_ms": 6_000 })).unwrap_err();
        assert!(late.message.contains("6000 ms"), "{}", late.message);
    }

    #[test]
    fn tags_through_the_commands_find_and_change_dictations() {
        let rig = Rc::new(rig("feature-tags"));
        let (a, b) = ("20261120T000000-0001", "20261121T000000-0002");
        for id in [a, b] {
            saved(&rig.store(), id, service::State::Done, Some(&one(1)));
        }
        let mut registry = feature(&rig, granted, || false);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while run(&mut registry, STATUS, json!({})).unwrap()["loaded"] != true {
            assert!(std::time::Instant::now() < deadline, "not loaded");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let added = call(&mut registry, TAG_ADD, json!({ "id": a, "tag": " Work " })).unwrap();
        let work = added["tag"]["id"].as_str().unwrap().to_string();
        assert_eq!(
            added,
            json!({ "id": a, "tag": { "id": work, "name": "Work" } })
        );
        call(&mut registry, TAG_ADD, json!({ "id": b, "tag": "work" })).unwrap();
        call(&mut registry, TAG_ADD, json!({ "id": b, "tag": "ideas" })).unwrap();
        let tags = run(&mut registry, TAGS, json!({})).unwrap();
        let names: Vec<(&str, u64, bool)> = tags["tags"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                let system = t["system"].as_bool().unwrap();
                (
                    t["name"].as_str().unwrap(),
                    t["count"].as_u64().unwrap(),
                    system,
                )
            })
            .collect();
        assert_eq!(
            names,
            [("Work", 2, false), ("ideas", 1, false), ("Prompt", 0, true)]
        );
        for (name, args) in [
            (TAG_RENAME, json!({ "tag": "prompt", "name": "Mine" })),
            (TAG_DELETE, json!({ "tag": "Prompt" })),
        ] {
            let refused = call(&mut registry, name, args).unwrap_err();
            assert!(refused.message.contains("built in"), "{}", refused.message);
        }
        let rows = |registry: &mut Registry, args: Value| -> Vec<String> {
            run(registry, LIST, args).unwrap()["dictations"]
                .as_array()
                .unwrap()
                .iter()
                .map(|d| d["id"].as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(
            rows(&mut registry, json!({ "tag": ["work", "IDEAS"] })),
            [b]
        );
        assert_eq!(rows(&mut registry, json!({ "tag": work.clone() })), [b, a]);
        let renamed = call(
            &mut registry,
            TAG_RENAME,
            json!({ "tag": work, "name": "Job" }),
        );
        assert_eq!(
            renamed.unwrap(),
            json!({ "renamed": { "id": work, "name": "Job" } })
        );
        let taken = call(
            &mut registry,
            TAG_RENAME,
            json!({ "tag": "job", "name": "Ideas" }),
        );
        assert!(
            taken.unwrap_err().message.contains("“ideas”"),
            "names the tag there"
        );
        call(&mut registry, TAG_REMOVE, json!({ "id": a, "tag": "job" })).unwrap();
        call(&mut registry, TAG_REMOVE, json!({ "id": a, "tag": "job" })).unwrap();
        assert_eq!(rows(&mut registry, json!({ "untagged": true })), [a]);
        let deleted = call(&mut registry, TAG_DELETE, json!({ "tag": "Job" })).unwrap();
        assert_eq!(deleted["deleted"]["id"], json!(work));
        let unknown = call(&mut registry, TAG_DELETE, json!({ "tag": "Job" })).unwrap_err();
        assert_eq!(unknown.code, ErrorCode::Failed);
        assert!(
            unknown.message.contains("dictation.tags"),
            "{}",
            unknown.message
        );
        let nope = call(&mut registry, TAG_ADD, json!({ "id": "nope", "tag": "x" })).unwrap_err();
        assert!(nope.message.contains("dictation.list"), "{}", nope.message);
        let long = call(
            &mut registry,
            TAG_ADD,
            json!({ "id": a, "tag": "ж".repeat(41) }),
        );
        assert!(long.unwrap_err().message.contains("40"));
        call(&mut registry, TAG_ADD, json!({ "id": a, "tag": "prompt" })).unwrap();
        let none = call(&mut registry, DELETE_PROMPTS, json!({}));
        assert_eq!(none.unwrap(), json!({ "deleted": 1 }));
        assert_eq!(rows(&mut registry, json!({})), [b]);
        let again = call(&mut registry, DELETE_PROMPTS, json!({}));
        assert_eq!(again.unwrap(), json!({ "deleted": 0 }));
        let dismissed = call(&mut registry, DISMISS_LANGUAGE_HINT, json!({}));
        assert_eq!(dismissed.unwrap(), json!({ "dismissed": true }));
        let bad = run(&mut registry, LIST, json!({ "since": "2026-02-30" })).unwrap_err();
        assert!(bad.message.contains("2026-02-30"), "{}", bad.message);
        registry.sync(&|_| false);
    }

    #[test]
    fn text_actions_through_the_commands_run_undo_and_are_edited() {
        let rig = Rc::new(rig("feature-actions"));
        let id = "20261120T000000-0001";
        saved(&rig.store(), id, service::State::Done, None);
        let mut registry = feature(&rig, granted, || false);
        let text = |registry: &mut Registry| {
            run(registry, GET, json!({ "id": id })).map(|got| got["text"].clone())
        };
        let until = |registry: &mut Registry, done: &dyn Fn(&mut Registry) -> bool| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !done(registry) {
                assert!(std::time::Instant::now() < deadline, "timed out");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        };
        until(&mut registry, &|registry| text(registry).is_ok());
        let listed = run(&mut registry, ACTIONS, json!({})).unwrap();
        assert_eq!(listed["rewriter"], "absent");
        assert_eq!(listed["actions"].as_array().unwrap().len(), 4);
        let clean = json!({ "id": id, "actions": ["clean_up"] });
        let refused = call(&mut registry, ACTION_RUN, clean.clone()).unwrap_err();
        assert_eq!(
            refused.message,
            "Text actions need the text model; download it first."
        );
        *rig.rewrite.state.lock().unwrap() = service::RewriterState::Ready;
        let started = call(&mut registry, ACTION_RUN, clean).unwrap();
        assert_eq!(started, json!({ "id": id, "running": ["clean_up"] }));
        until(&mut registry, &|registry| {
            text(registry).unwrap() == "KEPT."
                && run(registry, ACTIONS, json!({})).unwrap()["running"].is_null()
        });
        let undone = call(&mut registry, UNDO, json!({ "id": id })).unwrap();
        assert_eq!(undone, json!({ "id": id, "undone": true }));
        assert_eq!(text(&mut registry).unwrap(), "Kept.");
        let again = call(&mut registry, UNDO, json!({ "id": id })).unwrap_err();
        assert_eq!(again.message, "There is nothing to undo.");
        let none = call(&mut registry, ACTION_CANCEL, json!({})).unwrap();
        assert_eq!(none, json!({ "cancelled": false }));
        let mine = json!({ "name": "Formal", "instruction": "Make it formal." });
        let added = call(&mut registry, ACTION_ADD, mine.clone()).unwrap();
        assert_eq!(added["added"]["name"], "Formal");
        let taken = call(&mut registry, ACTION_ADD, mine).unwrap_err();
        assert_eq!(taken.message, "An action “Formal” exists already.");
        let own = added["added"]["id"].as_str().unwrap().to_string();
        let renamed = json!({ "action": own, "name": "Polite" });
        let updated = call(&mut registry, ACTION_UPDATE, renamed).unwrap();
        assert_eq!(updated["updated"]["name"], "Polite");
        let builtin = json!({ "action": "summarize", "name": "Short" });
        let refused = call(&mut registry, ACTION_UPDATE, builtin).unwrap_err();
        assert_eq!(
            refused.message,
            "A built-in action cannot be renamed or deleted."
        );
        let edited = json!({ "action": "summarize", "instruction": "One line." });
        call(&mut registry, ACTION_UPDATE, edited).unwrap();
        let reset = call(
            &mut registry,
            ACTION_RESET,
            json!({ "action": "summarize" }),
        );
        assert_eq!(reset.unwrap()["reset"]["edited"], false);
        let removed = call(&mut registry, ACTION_REMOVE, json!({ "action": own })).unwrap();
        assert_eq!(removed["removed"]["name"], "Polite");
        let empty = json!({ "id": id, "actions": [] });
        let refused = call(&mut registry, ACTION_RUN, empty).unwrap_err();
        assert!(refused.message.contains(ACTIONS), "{}", refused.message);
        registry.sync(&|_| false);
    }

    #[test]
    fn the_translate_run_takes_its_language_through_the_command_and_refuses_an_unknown_one() {
        let rig = Rc::new(rig("feature-translate"));
        let id = "20261120T000000-0001";
        saved(&rig.store(), id, service::State::Done, None);
        *rig.rewrite.state.lock().unwrap() = service::RewriterState::Ready;
        let mut registry = feature(&rig, granted, || false);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while run(&mut registry, GET, json!({ "id": id })).is_err() {
            assert!(std::time::Instant::now() < deadline, "not loaded");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let unknown = json!({ "id": id, "actions": "translate", "to": "klingon" });
        let refused = call(&mut registry, ACTION_RUN, unknown).unwrap_err();
        assert_eq!(refused.code, toolcrab_core::ErrorCode::InvalidArgs);
        assert!(
            refused.message.contains("`to` must be one of"),
            "{}",
            refused.message
        );
        assert!(rig.rewrite.calls.lock().unwrap().is_empty());
        let german = json!({ "id": id, "actions": "translate", "to": "de" });
        let started = call(&mut registry, ACTION_RUN, german).unwrap();
        assert_eq!(started, json!({ "id": id, "running": ["translate"] }));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while run(&mut registry, ACTIONS, json!({})).unwrap()["running"].is_object() {
            assert!(std::time::Instant::now() < deadline, "timed out");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let calls = rig.rewrite.calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 1);
        assert!(
            calls[0].0.contains("Translate it into German."),
            "{}",
            calls[0].0
        );
        registry.sync(&|_| false);
    }

    #[test]
    fn replacements_through_the_commands_are_listed_replaced_and_removed() {
        let rig = Rc::new(rig("feature-replacements"));
        let mut registry = feature(&rig, granted, || false);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while run(&mut registry, STATUS, json!({})).unwrap()["loaded"] != true {
            assert!(std::time::Instant::now() < deadline, "not loaded");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let list = |registry: &mut Registry| run(registry, REPLACEMENTS, json!({})).unwrap();
        assert_eq!(list(&mut registry)["replacements"], json!([]));
        let pair = json!({ "heard": " клод  код ", "written": "Claude" });
        let added = call(&mut registry, REPLACEMENT_ADD, pair).unwrap();
        assert_eq!(
            added,
            json!({ "added": { "heard": "клод код", "written": "Claude" } })
        );
        let pair = json!({ "heard": "КЛОД код", "written": "Claude Code" });
        call(&mut registry, REPLACEMENT_ADD, pair).unwrap();
        call(
            &mut registry,
            REPLACEMENT_ADD,
            json!({ "heard": "эм", "written": "" }),
        )
        .unwrap();
        assert_eq!(
            list(&mut registry)["replacements"],
            json!([
                { "heard": "КЛОД код", "written": "Claude Code" },
                { "heard": "эм", "written": "" },
            ])
        );
        for (args, says) in [
            (json!({ "heard": " ", "written": "x" }), "heard"),
            (json!({ "heard": "a", "written": "a" }), "same"),
            (json!({ "heard": "ж".repeat(61), "written": "x" }), "60"),
            (json!({ "heard": "x", "written": "ж".repeat(201) }), "200"),
        ] {
            let refused = call(&mut registry, REPLACEMENT_ADD, args).unwrap_err();
            assert!(refused.message.contains(says), "{}", refused.message);
        }
        let removed = call(&mut registry, REPLACEMENT_REMOVE, json!({ "heard": "ЭМ" }));
        assert_eq!(
            removed.unwrap(),
            json!({ "removed": { "heard": "эм", "written": "" } })
        );
        let again = call(&mut registry, REPLACEMENT_REMOVE, json!({ "heard": "эм" }));
        assert_eq!(again.unwrap(), json!({ "removed": null }));
        assert_eq!(
            list(&mut registry)["replacements"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        registry.sync(&|_| false);
    }

    #[test]
    fn voice_phrases_through_the_commands_are_listed_added_refused_and_removed() {
        let rig = Rc::new(rig("feature-voice-phrases"));
        let mut registry = feature(&rig, granted, || false);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while run(&mut registry, STATUS, json!({})).unwrap()["loaded"] != true {
            assert!(std::time::Instant::now() < deadline, "not loaded");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let list = |registry: &mut Registry| run(registry, VOICE_PHRASES, json!({})).unwrap();
        assert_eq!(list(&mut registry), json!({ "phrases": [] }));
        let args = json!({ "command": "stop", "phrase": "  that   will do " });
        assert_eq!(
            call(&mut registry, VOICE_PHRASE_ADD, args).unwrap(),
            json!({ "added": { "command": "stop", "phrase": "that will do" } })
        );
        for (args, says) in [
            (
                json!({ "command": "new_line", "phrase": "That will do!" }),
                "Stop recording",
            ),
            (
                json!({ "command": "stop", "phrase": "neue Zeile" }),
                "New line",
            ),
            (
                json!({ "command": "stop", "phrase": "THAT will do" }),
                "already",
            ),
            (json!({ "command": "stop", "phrase": "pause" }), "word"),
            (
                json!({ "command": "stop", "phrase": "ж ".repeat(31) }),
                "60",
            ),
            (json!({ "command": "stop", "phrase": "?!" }), "phrase"),
        ] {
            let refused = call(&mut registry, VOICE_PHRASE_ADD, args).unwrap_err();
            assert!(
                refused.message.contains(says),
                "{says}: {}",
                refused.message
            );
        }
        let unknown = json!({ "command": "pause", "phrase": "hold on now" });
        let refused = call(&mut registry, VOICE_PHRASE_ADD, unknown).unwrap_err();
        assert!(refused.message.contains("new_line"), "{}", refused.message);
        assert_eq!(
            list(&mut registry),
            json!({ "phrases": [{ "command": "stop", "phrase": "that will do" }] })
        );
        let other = json!({ "command": "new_line", "phrase": "that will do" });
        assert_eq!(
            call(&mut registry, VOICE_PHRASE_REMOVE, other).unwrap(),
            json!({ "removed": null }),
            "not a phrase of that command"
        );
        let mine = json!({ "command": "stop", "phrase": "That, will do." });
        assert_eq!(
            call(&mut registry, VOICE_PHRASE_REMOVE, mine).unwrap(),
            json!({ "removed": { "command": "stop", "phrase": "that will do" } })
        );
        assert_eq!(list(&mut registry), json!({ "phrases": [] }));
        registry.sync(&|_| false);
    }

    #[test]
    fn own_voice_commands_through_the_commands_are_listed_added_changed_refused_and_removed() {
        let rig = Rc::new(rig("feature-voice-commands"));
        let mut registry = feature(&rig, granted, || false);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while run(&mut registry, STATUS, json!({})).unwrap()["loaded"] != true {
            assert!(std::time::Instant::now() < deadline, "not loaded");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let list = |registry: &mut Registry| run(registry, VOICE_COMMANDS, json!({})).unwrap();
        assert_eq!(list(&mut registry), json!({ "commands": [] }));
        let args = json!({
            "name": " Signature ",
            "phrases": "my  signature",
            "effect": "insert",
            "text": "Best,\nAlex ",
        });
        let added = call(&mut registry, VOICE_COMMAND_ADD, args).unwrap();
        let id = added["added"]["id"].as_str().unwrap().to_string();
        assert_eq!(
            added,
            json!({ "added": {
                "id": id,
                "name": "Signature",
                "phrases": ["my signature"],
                "effect": { "kind": "insert", "text": "Best,\nAlex" },
            } })
        );
        let mine = call(
            &mut registry,
            ACTION_ADD,
            json!({ "name": "Mine", "instruction": "Do." }),
        )
        .unwrap()["added"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let args = json!({
            "name": "Ship",
            "phrases": ["ship it now", "send it off"],
            "effect": "stop",
            "action": mine,
            "ending": "paste_and_send",
        });
        let ship = call(&mut registry, VOICE_COMMAND_ADD, args).unwrap()["added"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        for (args, says) in [
            (
                json!({ "name": "X", "phrases": "new line", "effect": "insert", "text": "x" }),
                "New line",
            ),
            (
                json!({ "name": "X", "phrases": "MY signature", "effect": "insert", "text": "x" }),
                "Signature",
            ),
            (
                json!({ "name": "X", "phrases": [], "effect": "insert", "text": "x" }),
                "phrase",
            ),
            (
                json!({ "name": " ", "phrases": "fine words", "effect": "insert", "text": "x" }),
                "name",
            ),
            (
                json!({ "name": "X", "phrases": "fine words", "effect": "insert" }),
                "text",
            ),
            (
                json!({ "name": "X", "phrases": "fine words", "effect": "stop", "action": "nope" }),
                "nope",
            ),
        ] {
            let refused = call(&mut registry, VOICE_COMMAND_ADD, args.clone()).unwrap_err();
            assert!(
                refused.message.contains(says),
                "{args}: {}",
                refused.message
            );
        }
        for (args, says) in [
            (
                json!({ "name": "X", "phrases": "fine words", "effect": "stop", "ending": "later" }),
                "as_set",
            ),
            (
                json!({ "name": "X", "phrases": "fine words", "text": "x" }),
                "effect",
            ),
        ] {
            let refused = run(&mut registry, VOICE_COMMAND_ADD, args.clone()).unwrap_err();
            assert!(refused.to_string().contains(says), "{args}: {refused}");
        }
        call(&mut registry, ACTION_REMOVE, json!({ "action": mine })).unwrap();
        let listed = list(&mut registry);
        assert_eq!(listed["commands"].as_array().unwrap().len(), 2);
        assert_eq!(listed["commands"][0]["action_missing"], false);
        assert_eq!(
            listed["commands"][1]["action_missing"], true,
            "its action is gone"
        );
        assert_eq!(
            listed["commands"][1]["effect"],
            json!({ "kind": "stop", "action": mine, "ending": "paste_and_send" }),
            "the command stays as it was"
        );
        let renamed = json!({ "id": ship, "name": "Send", "effect": "stop" });
        let updated = call(&mut registry, VOICE_COMMAND_UPDATE, renamed).unwrap();
        assert_eq!(updated["updated"]["name"], "Send");
        assert_eq!(
            updated["updated"]["phrases"],
            json!(["ship it now", "send it off"])
        );
        assert_eq!(
            updated["updated"]["effect"],
            json!({ "kind": "stop", "action": null, "ending": "as_set" }),
            "a given effect replaces the whole one"
        );
        let unknown = json!({ "id": "v0000", "name": "X" });
        let refused = call(&mut registry, VOICE_COMMAND_UPDATE, unknown).unwrap_err();
        assert!(refused.message.contains("v0000"), "{}", refused.message);
        assert_eq!(
            call(&mut registry, VOICE_COMMAND_REMOVE, json!({ "id": ship })).unwrap()["removed"]["id"],
            json!(ship)
        );
        assert_eq!(
            call(&mut registry, VOICE_COMMAND_REMOVE, json!({ "id": ship })).unwrap(),
            json!({ "removed": null })
        );
        assert_eq!(list(&mut registry)["commands"][0]["id"], json!(id));
        registry.sync(&|_| false);
    }

    #[test]
    fn a_built_in_replacement_is_switched_through_the_command_and_listed() {
        let rig = Rc::new(rig("feature-builtin"));
        let mut registry = feature(&rig, granted, || false);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while run(&mut registry, STATUS, json!({})).unwrap()["loaded"] != true {
            assert!(std::time::Instant::now() < deadline, "not loaded");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let state = |registry: &mut Registry, heard: &str| {
            let list = run(registry, REPLACEMENTS, json!({})).unwrap();
            assert_eq!(list["builtin"]["on"], true, "the setting's default");
            let entries = list["builtin"]["entries"].as_array().unwrap().clone();
            assert_eq!(entries.len(), service::builtin::all().len());
            entries.into_iter().find(|e| e["heard"] == heard).unwrap()["state"].clone()
        };
        assert_eq!(state(&mut registry, "клод кот"), "on");
        let off = json!({ "heard": "КЛОД  КОТ", "on": false });
        assert_eq!(
            call(&mut registry, REPLACEMENT_BUILTIN, off).unwrap(),
            json!({ "builtin": { "heard": "клод кот", "written": "Claude Code", "on": false } })
        );
        assert_eq!(state(&mut registry, "клод кот"), "off");
        let pair = json!({ "heard": "клод кот", "written": "cat" });
        call(&mut registry, REPLACEMENT_ADD, pair).unwrap();
        assert_eq!(state(&mut registry, "клод кот"), "overridden");
        let on = json!({ "heard": "клод кот", "on": true });
        call(&mut registry, REPLACEMENT_BUILTIN, on).unwrap();
        assert_eq!(
            state(&mut registry, "клод кот"),
            "overridden",
            "mine still wins"
        );
        call(
            &mut registry,
            REPLACEMENT_REMOVE,
            json!({ "heard": "клод кот" }),
        )
        .unwrap();
        assert_eq!(state(&mut registry, "клод кот"), "on");
        let unknown = json!({ "heard": "клод", "on": false });
        let refused = call(&mut registry, REPLACEMENT_BUILTIN, unknown).unwrap_err();
        assert!(
            refused.message.contains("клод") && refused.message.contains(REPLACEMENTS),
            "{}",
            refused.message
        );
        let forms = service::builtin::named("Claude Code");
        let by_name = json!({ "written": "claude CODE", "on": false });
        let answer = call(&mut registry, REPLACEMENT_BUILTIN, by_name).unwrap();
        assert_eq!(answer["builtin"]["written"], "Claude Code");
        assert_eq!(answer["builtin"]["on"], false);
        assert_eq!(
            answer["builtin"]["heard"].as_array().unwrap().len(),
            forms.len()
        );
        for e in &forms {
            assert_eq!(state(&mut registry, &e.heard), "off", "{}", e.heard);
        }
        assert_eq!(state(&mut registry, "гитхап"), "on", "another name stays");
        let by_name = json!({ "written": "Claude Code", "on": true });
        call(&mut registry, REPLACEMENT_BUILTIN, by_name).unwrap();
        for e in &forms {
            assert_eq!(state(&mut registry, &e.heard), "on", "{}", e.heard);
        }
        let both = json!({ "heard": "клод кот", "written": "Claude Code", "on": false });
        let refused = call(&mut registry, REPLACEMENT_BUILTIN, both).unwrap_err();
        assert!(refused.message.contains("not both"), "{}", refused.message);
        assert_eq!(state(&mut registry, "клод кот"), "on", "refused: unchanged");
        let unknown = json!({ "written": "Claude", "on": false });
        let refused = call(&mut registry, REPLACEMENT_BUILTIN, unknown).unwrap_err();
        assert!(refused.message.contains("Claude"), "{}", refused.message);
        registry.sync(&|_| false);
    }

    #[test]
    fn an_answer_is_handed_out_once_and_unknown_calls_say_so() {
        let rig = Rc::new(rig("feature-calls"));
        let mut registry = feature(&rig, granted, || false);
        let first = run(&mut registry, MODEL_CANCEL, json!({})).unwrap();
        let number = first["call"].as_u64().unwrap();
        let args = json!({ "call": number });
        let mut answer = first;
        while answer.get("poll").is_some() {
            answer = run(&mut registry, STATUS, args.clone()).unwrap();
        }
        assert_eq!(answer, json!({ "cancelled": true }));
        let again = run(&mut registry, STATUS, args).unwrap_err();
        assert!(
            again.message.contains("answered already"),
            "{}",
            again.message
        );
        let never = run(&mut registry, STATUS, json!({ "call": 999 })).unwrap_err();
        assert_eq!(never.code, ErrorCode::Failed);
        assert_eq!(
            run(&mut registry, STATUS, json!({ "call": 0 }))
                .unwrap_err()
                .code,
            ErrorCode::InvalidArgs
        );
        registry.sync(&|_| false);
        let stopped = run(&mut registry, STATUS, json!({})).unwrap_err();
        assert_eq!(stopped.code, ErrorCode::FeatureNotRunning);
    }

    #[test]
    fn the_text_model_commands_take_an_id_or_the_chosen_model() {
        let rig = Rc::new(rig("feature-text-model"));
        let mut registry = feature(&rig, granted, || false);
        let unknown = run(&mut registry, TEXT_MODEL_DOWNLOAD, json!({ "id": "gpt" })).unwrap_err();
        assert!(
            unknown.message.contains("No text model `gpt`")
                && unknown.message.contains("gemma-4-e2b"),
            "{}",
            unknown.message
        );
        let deleted = call(
            &mut registry,
            TEXT_MODEL_DELETE,
            json!({ "id": "gemma-4-12b" }),
        );
        assert_eq!(
            deleted.unwrap(),
            json!({ "id": "gemma-4-12b", "deleted": false })
        );
        let chosen = call(&mut registry, TEXT_MODEL_DOWNLOAD, json!({})).unwrap();
        assert_eq!(chosen, json!({ "id": "gemma-4-e4b", "downloading": true }));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while run(&mut registry, STATUS, json!({})).unwrap()["text_model"]["models"][1]["state"]
            != "ready"
        {
            assert!(std::time::Instant::now() < deadline, "the download");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            call(&mut registry, TEXT_MODEL_CANCEL, json!({})).unwrap(),
            json!({ "cancelled": true })
        );
        registry.sync(&|_| false);
    }

    static REQUESTS: AtomicUsize = AtomicUsize::new(0);

    fn count_request() -> bool {
        REQUESTS.fetch_add(1, Ordering::SeqCst);
        false
    }

    #[test]
    fn a_probe_through_the_commands_needs_the_microphone_like_a_start() {
        let blocked_rig = Rc::new(rig("feature-probe-blocked"));
        blocked_rig.install();
        let mut blocked = feature(
            &blocked_rig,
            || Permission::Missing { can_request: false },
            || false,
        );
        let error = run(&mut blocked, PROBE_START, json!({})).unwrap_err();
        assert_eq!(error.message, mic_refusal(MicAccess::Blocked).unwrap());
        blocked.sync(&|_| false);
        let rig = Rc::new(rig("feature-probe"));
        rig.install();
        let mut registry = feature(&rig, granted, || false);
        let started = call(&mut registry, PROBE_START, json!({})).unwrap();
        assert_eq!(started, json!({ "probe": 1 }));
        let stopped = call(&mut registry, PROBE_STOP, json!({})).unwrap();
        assert_eq!(stopped, json!({ "stopped": true }));
        let cancelled = call(&mut registry, PROBE_CANCEL, json!({})).unwrap();
        assert_eq!(cancelled, json!({ "cancelled": true }));
        let status = run(&mut registry, STATUS, json!({})).unwrap();
        assert_eq!(status["recording"], Value::Null, "never a dictation");
        registry.sync(&|_| false);
    }

    #[test]
    fn a_start_without_microphone_access_is_refused_and_asks_only_when_it_can() {
        let rig = Rc::new(rig("feature-mic"));
        let mut asking = feature(
            &rig,
            || Permission::Missing { can_request: true },
            count_request,
        );
        let starts = [
            (TOGGLE, json!({})),
            (START, json!({})),
            (REVIEW_CONTINUE, json!({ "id": "20261125T142233-7f3a" })),
        ];
        for (name, args) in starts {
            let error = run(&mut asking, name, args).unwrap_err();
            assert_eq!(error.code, ErrorCode::Failed);
            assert_eq!(error.message, mic_refusal(MicAccess::Ask).unwrap());
        }
        assert_eq!(
            REQUESTS.load(Ordering::SeqCst),
            3,
            "the prompt at each start"
        );
        let status = run(&mut asking, STATUS, json!({})).unwrap();
        assert_eq!(status["recording"], Value::Null, "nothing started");
        asking.sync(&|_| false);
        let blocked_rig = Rc::new(service::tests::rig("feature-mic-blocked"));
        let mut blocked = feature(
            &blocked_rig,
            || Permission::Missing { can_request: false },
            count_request,
        );
        let error = run(&mut blocked, TOGGLE, json!({})).unwrap_err();
        assert_eq!(error.message, mic_refusal(MicAccess::Blocked).unwrap());
        assert_eq!(REQUESTS.load(Ordering::SeqCst), 3, "no prompt when blocked");
        blocked.sync(&|_| false);
        let granted_rig = Rc::new(service::tests::rig("feature-mic-now"));
        let mut now = feature(
            &granted_rig,
            || Permission::Missing { can_request: true },
            || true,
        );
        let started = call(&mut now, START, json!({})).unwrap();
        assert!(
            started["started"].is_string(),
            "granted at the prompt: {started}"
        );
        now.sync(&|_| false);
    }

    #[test]
    fn the_budget_of_the_builder_reaches_the_parts_and_none_without_it() {
        let budget = Arc::new(Budget::new(1_000));
        for given in [Some(budget.clone()), None] {
            let rig = Rc::new(rig("feature-budget"));
            let seen = Rc::new(std::cell::RefCell::new(Vec::new()));
            let (rig2, seen2) = (rig.clone(), seen.clone());
            let mut feature = DictationFeature {
                permission: granted,
                request: || false,
                explain: granted,
                deps: Box::new(move |_, _, _, budget| {
                    seen2.borrow_mut().push(budget);
                    Ok(rig2.deps())
                }),
                ..DictationFeature::default()
            };
            if let Some(budget) = &given {
                feature = feature.with_budget(budget.clone());
            }
            let mut registry = Registry::default();
            registry.register(Box::new(feature));
            assert!(registry.sync(&|_| true).is_empty());
            registry.sync(&|_| false);
            let seen = seen.borrow();
            assert_eq!(seen.len(), 1, "one start");
            assert_eq!(seen[0].is_some(), given.is_some());
            if let (Some(given), Some(passed)) = (&given, &seen[0]) {
                assert!(Arc::ptr_eq(given, passed), "the same budget, not a copy");
            }
        }
    }

    #[test]
    fn the_shared_state_tells_the_ui_when_recording_starts_and_ends() {
        let rig = Rc::new(rig("feature-mark"));
        let rig2 = rig.clone();
        let feature = DictationFeature {
            shared: Arc::default(),
            notifier: Notifier::default(),
            ducking: Ducking::default(),
            arbiter: Arbiter::default(),
            budget: None,
            permission: granted,
            request: || false,
            explain: granted,
            deps: Box::new(move |_, _, _, _| Ok(rig2.deps())),
        };
        let shared = feature.shared();
        let changes = Arc::new(AtomicUsize::new(0));
        let counted = changes.clone();
        shared.set_on_change(Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        }));
        assert!(!shared.recording(), "not running");
        let mut registry = Registry::default();
        registry.register(Box::new(feature));
        assert!(registry.sync(&|_| true).is_empty());
        assert!(changes.load(Ordering::SeqCst) >= 1, "the start");
        assert_eq!(ui::tray_mark(shared.recording()), None);
        call(&mut registry, START, json!({})).unwrap();
        assert_eq!(
            ui::tray_mark(shared.recording()),
            Some(toolcrab_platform::TrayMark::Recording)
        );
        call(&mut registry, DISCARD, json!({})).unwrap();
        assert_eq!(ui::tray_mark(shared.recording()), None);
        let before = changes.load(Ordering::SeqCst);
        registry.sync(&|_| false);
        assert!(changes.load(Ordering::SeqCst) > before, "the stop");
        assert!(!shared.recording());
    }

    #[test]
    fn pause_and_resume_through_the_commands_show_in_the_status() {
        let rig = Rc::new(rig("feature-pause"));
        let mut registry = feature(&rig, granted, || false);
        for name in [PAUSE, RESUME] {
            let idle = call(&mut registry, name, json!({})).unwrap_err();
            assert!(
                idle.to_string().contains("No dictation is recording"),
                "{name}: {idle}"
            );
        }
        let status = run(&mut registry, STATUS, json!({})).unwrap();
        assert_eq!(
            (&status["paused"], &status["paused_seconds"]),
            (&json!(false), &Value::Null)
        );
        call(&mut registry, START, json!({})).unwrap();
        assert_eq!(
            call(&mut registry, PAUSE, json!({})).unwrap(),
            json!({ "paused": true })
        );
        assert_eq!(
            call(&mut registry, PAUSE, json!({})).unwrap(),
            json!({ "paused": true }),
            "a second pause changes nothing"
        );
        let status = run(&mut registry, STATUS, json!({})).unwrap();
        assert_eq!(status["paused"], true);
        assert!(status["paused_seconds"].is_u64(), "{status}");
        assert!(status["recording"].is_string(), "{status}");
        assert_eq!(
            call(&mut registry, RESUME, json!({})).unwrap(),
            json!({ "resumed": true })
        );
        let status = run(&mut registry, STATUS, json!({})).unwrap();
        assert_eq!(
            (&status["paused"], &status["paused_seconds"]),
            (&json!(false), &Value::Null)
        );
        call(&mut registry, DISCARD, json!({})).unwrap();
    }

    #[test]
    fn a_retry_without_an_id_queues_every_failure_of_this_run() {
        let rig = Rc::new(rig("feature-retry-failed"));
        let mut registry = feature(&rig, granted, || false);
        assert_eq!(
            call(&mut registry, RETRY, json!({})).unwrap(),
            json!({ "queued": 0 }),
            "none failed"
        );
        let unknown = call(&mut registry, RETRY, json!({ "id": "nope" })).unwrap_err();
        assert!(unknown.to_string().contains("nope"), "{unknown}");
    }

    #[test]
    fn the_feature_is_available_everywhere_and_offers_its_commands() {
        let feature = DictationFeature::default();
        assert!(feature.available() && feature.needs().is_none());
        assert_eq!(feature.commands(), specs());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use toolcrab_core::setting::{find, validate};

    fn codes(settings: &DictationSettings) -> Vec<String> {
        settings
            .languages()
            .into_iter()
            .map(|code| code.0)
            .collect()
    }

    #[test]
    fn a_fresh_install_takes_the_suggested_model_and_the_lightest_when_none_fits() {
        use toolcrab_speech::models::{LIGHT_MIN_CORES, LIGHT_MIN_MEMORY, TURBO_MIN_MEMORY};
        let facts = |memory, cores, apple_silicon| Facts {
            memory,
            cores,
            apple_silicon,
        };
        assert_eq!(model_for(&facts(TURBO_MIN_MEMORY, 8, true)), TURBO_Q5);
        assert_eq!(model_for(&facts(64 << 30, 16, true)), TURBO_Q5);
        assert_eq!(
            model_for(&facts(TURBO_MIN_MEMORY - 1, 8, true)),
            SMALL_Q5,
            "Apple silicon just under 8 GiB"
        );
        for memory in [LIGHT_MIN_MEMORY, TURBO_MIN_MEMORY, 64 << 30] {
            assert_eq!(
                model_for(&facts(memory, LIGHT_MIN_CORES, false)),
                SMALL_Q5,
                "{memory}: no Metal, small even with plenty of memory"
            );
        }
        for (memory, cores) in [
            (LIGHT_MIN_MEMORY - 1, 8),
            (16 << 30, LIGHT_MIN_CORES - 1),
            (0, 1),
        ] {
            assert_eq!(
                model_for(&facts(memory, cores, false)),
                SMALL_Q5,
                "{memory} B, {cores} cores: not recommended, the lightest"
            );
        }
        assert_eq!(fresh_model(None), None, "unknown memory: the default stays");
        let here = fresh_model(Some(64 << 30)).unwrap();
        assert!(MODELS.iter().any(|m| m.id == here), "{here}");
        assert_eq!(
            here == TURBO_Q5,
            cfg!(all(target_os = "macos", target_arch = "aarch64")),
            "turbo only on Apple silicon"
        );
    }

    #[test]
    fn defaults_are_the_documented_ones() {
        let defaults = DictationSettings::default();
        assert_eq!(codes(&defaults), ["en"]);
        assert_eq!(defaults.fallback(), None);
        assert_eq!(defaults.model().id, TURBO_Q5);
        assert_eq!(defaults.audio_days(), AudioDays::Seven);
        assert_eq!(defaults.prompt_days(), AudioDays::Seven);
        assert!(defaults.copy && defaults.auto_paste);
        assert_eq!(defaults.hotkey, "");
        assert_eq!(defaults.panel_place(), PanelPlace::BottomCentre);
        assert!(
            defaults.live_draft
                && defaults.language_hint
                && defaults.voice_commands
                && defaults.builtin_replacements
        );
    }

    #[test]
    fn the_saved_note_lasts_the_set_seconds_and_a_value_out_of_range_is_the_default() {
        let ms = |seconds: i64| {
            DictationSettings {
                saved_note_seconds: seconds,
                ..DictationSettings::default()
            }
            .saved_note_ms()
        };
        assert_eq!(DictationSettings::default().saved_note_ms(), 4_000);
        assert_eq!(ms(0), 0, "off");
        assert_eq!(ms(1), 1_000);
        assert_eq!(ms(15), 15_000);
        for broken in [-1, 16, i64::MIN, i64::MAX] {
            assert_eq!(ms(broken), 4_000, "{broken}");
        }
        for choice in SAVED_NOTE_CHOICES {
            assert_eq!(ms(choice), choice as u64 * 1000);
        }
        let mut settings = toolcrab_core::Settings::default();
        settings.set_key(ID, "saved_note_seconds", 99);
        let section = settings.section::<DictationSettings>(ID).unwrap();
        assert_eq!(
            section.saved_note_ms(),
            4_000,
            "a stored value out of range"
        );
        settings.set_key(ID, "saved_note_seconds", "six");
        let (section, errors) = settings.section_by_key::<DictationSettings>(ID);
        assert_eq!(errors.len(), 1, "a broken value is reported");
        assert_eq!(section.saved_note_ms(), 4_000, "and is the default");
    }

    #[test]
    fn the_pause_reminder_comes_every_set_minutes_and_a_value_out_of_range_is_the_default() {
        let ms = |minutes: i64| {
            DictationSettings {
                pause_reminder_minutes: minutes,
                ..DictationSettings::default()
            }
            .pause_reminder_ms()
        };
        assert_eq!(DictationSettings::default().pause_reminder_ms(), 300_000);
        assert_eq!(ms(0), 0, "off");
        assert_eq!(ms(1), 60_000);
        assert_eq!(ms(15), 900_000);
        for broken in [-1, 16, i64::MIN, i64::MAX] {
            assert_eq!(ms(broken), 300_000, "{broken}");
        }
        assert_eq!(ms(3), 180_000, "between the offered choices");
        for choice in PAUSE_REMINDER_CHOICES {
            assert_eq!(ms(choice), choice as u64 * 60_000);
        }
        let mut settings = toolcrab_core::Settings::default();
        settings.set_key(ID, "pause_reminder_minutes", 10);
        settings.set_key(ID, "pause_sound", true);
        let section = settings.section::<DictationSettings>(ID).unwrap();
        assert_eq!(section.pause_reminder_ms(), 600_000, "read from the file");
        assert!(section.pause_sound);
        assert!(!DictationSettings::default().pause_sound, "off by default");
    }

    #[test]
    fn other_apps_are_lowered_to_the_set_percent_and_a_value_out_of_range_is_the_default() {
        let level = |on: bool, percent: i64| {
            DictationSettings {
                duck_others: on,
                duck_percent: percent,
                ..DictationSettings::default()
            }
            .duck_level()
        };
        assert_eq!(DictationSettings::default().duck_level(), Some(0.2));
        assert_eq!(level(true, 0), Some(0.0), "silent");
        assert_eq!(level(true, 1), Some(0.01));
        assert_eq!(level(true, 35), Some(0.35), "between the offered choices");
        assert_eq!(level(true, 100), Some(1.0));
        for broken in [-1, 101, i64::MIN, i64::MAX] {
            assert_eq!(level(true, broken), Some(0.2), "{broken}");
        }
        for percent in [0, 20, 100, -1] {
            assert_eq!(level(false, percent), None, "off: {percent}");
        }
        assert!(DUCK_PERCENT_CHOICES.contains(&DEFAULT_DUCK_PERCENT));
        assert!(DUCK_PERCENT_CHOICES.is_sorted());
        let mut settings = toolcrab_core::Settings::default();
        settings.set_key(ID, "duck_percent", 50);
        let section = settings.section::<DictationSettings>(ID).unwrap();
        assert_eq!(section.duck_level(), Some(0.5), "read from the file");
        settings.set_key(ID, "duck_others", false);
        let section = settings.section::<DictationSettings>(ID).unwrap();
        assert_eq!(section.duck_level(), None);
    }

    #[test]
    fn a_send_preview_that_is_not_a_bool_reads_as_on_and_keeps_the_other_keys() {
        let mut settings = toolcrab_core::Settings::default();
        settings.set_key(ID, "after_stop", "paste_and_send");
        let mut read = |set: &dyn Fn(&mut toolcrab_core::Settings), expected: bool| {
            set(&mut settings);
            let section = settings.section::<DictationSettings>(ID).unwrap();
            assert_eq!(section.send_preview, expected);
            assert_eq!(section.after_stop, "paste_and_send");
        };
        read(&|s| s.set_key(ID, "send_preview", "yes"), true);
        read(&|s| s.set_key(ID, "send_preview", 1), true);
        read(
            &|s| s.set_key(ID, "send_preview", Vec::<String>::new()),
            true,
        );
        read(&|s| s.set_key(ID, "send_preview", true), true);
        read(&|s| s.set_key(ID, "send_preview", false), false);
    }

    #[test]
    fn the_section_reads_defaults_and_explicit_values() {
        let mut settings = toolcrab_core::Settings::default();
        let read = |settings: &toolcrab_core::Settings| settings.section::<DictationSettings>(ID);
        assert_eq!(read(&settings).unwrap(), DictationSettings::default());
        settings.set_key(ID, "languages", vec!["en", "mk"]);
        settings.set_key(ID, "fallback_language", "he");
        settings.set_key(ID, "model", "small-q5_1");
        settings.set_key(ID, "audio_days", "forever");
        settings.set_key(ID, "prompt_days", "1");
        settings.set_key(ID, "copy", false);
        settings.set_key(ID, "future", 1);
        let section = read(&settings).unwrap();
        assert_eq!(
            codes(&section),
            ["en", "mk"],
            "a weaker-tier code is offered"
        );
        assert_eq!(section.fallback(), None, "he is not among the languages");
        settings.set_key(ID, "fallback_language", "mk");
        assert_eq!(
            read(&settings).unwrap().fallback(),
            Some(LangCode("mk".into()))
        );
        assert_eq!(section.model().id, "small-q5_1");
        assert_eq!(section.audio_days(), AudioDays::Forever);
        assert_eq!(
            section.prompt_days(),
            AudioDays::One,
            "apart from audio_days"
        );
        assert!(!section.copy && section.auto_paste);
        assert!(section.auto_actions.is_empty() && !section.send_preview);
        settings.set_key(ID, "auto_actions", vec!["summarize", "clean_up"]);
        settings.set_key(ID, "send_preview", true);
        let chained = read(&settings).unwrap();
        assert_eq!(chained.auto_actions, ["summarize", "clean_up"], "in order");
        assert!(chained.send_preview);
        assert_eq!(section.panel_place(), PanelPlace::BottomCentre, "not set");
        settings.set_key(ID, "panel_place", "caret");
        assert_eq!(read(&settings).unwrap().panel_place(), PanelPlace::Caret);
        settings.set_key(ID, "panel_place", "beside");
        assert_eq!(
            read(&settings).unwrap().panel_place(),
            PanelPlace::BottomCentre,
            "an unknown word"
        );
        settings.set_key(ID, "live_draft", false);
        assert!(!read(&settings).unwrap().live_draft);
        settings.set_key(ID, "language_hint", false);
        assert!(!read(&settings).unwrap().language_hint);
        settings.set_key(ID, "voice_commands", false);
        assert!(!read(&settings).unwrap().voice_commands);
        settings.set_key(ID, "builtin_replacements", false);
        assert!(!read(&settings).unwrap().builtin_replacements);
        settings.set_key(ID, "audio_days", 7);
        assert_eq!(
            read(&settings).unwrap().audio_days(),
            AudioDays::Forever,
            "a number is not a word"
        );
    }

    /// `[dictation]` as the app reads it from a config file holding `toml`.
    fn read_file(toml: &str) -> DictationSettings {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = toolcrab_core::testing::TempDir::new(&format!(
            "dictation-config-{}",
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let path = dir.join("config.toml");
        std::fs::write(&path, toml).unwrap();
        let raw = toolcrab_core::Settings::load(&path).unwrap();
        let (settings, problems) = raw.section_by_key::<DictationSettings>(ID);
        assert!(problems.is_empty(), "{problems:?}");
        settings
    }

    #[test]
    fn periods_from_the_file_a_missing_key_is_seven_days_and_a_wrong_one_keeps_for_ever() {
        let both = |settings: DictationSettings| (settings.audio_days(), settings.prompt_days());
        let seven = (AudioDays::Seven, AudioDays::Seven);
        assert_eq!(both(read_file("")), seven, "no section");
        assert_eq!(both(read_file("[dictation]\ncopy = false\n")), seven);
        assert_eq!(
            both(read_file(
                "[dictation]\naudio_days = \"30\"\nprompt_days = \"1\"\n"
            )),
            (AudioDays::Thirty, AudioDays::One)
        );
        for value in [
            "\"14\"",
            "\"Forever\"",
            "\" 7\"",
            "\"\"",
            "7",
            "1.5",
            "true",
            "[\"7\"]",
            "{ d = 7 }",
        ] {
            let settings = read_file(&format!(
                "[dictation]\ncopy = false\naudio_days = {value}\nprompt_days = {value}\n"
            ));
            assert!(!settings.copy, "{value}: the other keys still read");
            assert_eq!(
                both(settings),
                (AudioDays::Forever, AudioDays::Forever),
                "{value}"
            );
        }
        let one_wrong = read_file("[dictation]\naudio_days = 7\nprompt_days = \"30\"\n");
        assert_eq!(
            both(one_wrong),
            (AudioDays::Forever, AudioDays::Thirty),
            "each key alone"
        );
    }

    #[test]
    fn after_a_config_that_failed_to_load_only_a_chosen_period_deletes() {
        let fallback = toolcrab_core::Settings::default();
        let both = |settings: DictationSettings, loaded, raw: &toolcrab_core::Settings| {
            let settings = settings.keep_unless_chosen(loaded, raw);
            (settings.audio_days(), settings.prompt_days())
        };
        let forever = (AudioDays::Forever, AudioDays::Forever);
        assert_eq!(
            both(DictationSettings::default(), false, &fallback),
            forever,
            "the defaults after a failed load"
        );
        assert_eq!(
            both(DictationSettings::default(), true, &fallback),
            (AudioDays::Seven, AudioDays::Seven),
            "a file without the keys"
        );
        let mut audio = fallback.clone();
        audio.set_key(ID, "audio_days", "1");
        let chosen = read_file("[dictation]\naudio_days = \"1\"\n");
        assert_eq!(
            both(chosen.clone(), false, &audio),
            (AudioDays::One, AudioDays::Forever),
            "only the key set since"
        );
        let mut prompt = fallback.clone();
        prompt.set_key(ID, "prompt_days", "30");
        assert_eq!(
            both(
                read_file("[dictation]\nprompt_days = \"30\"\n"),
                false,
                &prompt
            ),
            (AudioDays::Forever, AudioDays::Thirty)
        );
        let mut other = fallback.clone();
        other.set_key(ID, "copy", false);
        assert_eq!(
            both(DictationSettings::default(), false, &other),
            forever,
            "another [dictation] key set since"
        );
        assert_eq!(
            both(chosen, true, &fallback),
            (AudioDays::One, AudioDays::Seven),
            "a config that loaded is read as it is"
        );
    }

    #[test]
    fn languages_keep_offered_codes_once_in_order_else_the_defaults() {
        let with = |list: &[&str]| DictationSettings {
            languages: list.iter().map(|code| code.to_string()).collect(),
            ..DictationSettings::default()
        };
        assert_eq!(codes(&with(&["en", "xx", "EN", "en", "de"])), ["en", "de"]);
        assert_eq!(codes(&with(&["de"])), ["de"]);
        assert_eq!(codes(&with(&[])), ["en"]);
        assert_eq!(codes(&with(&["cy", "auto", ""])), ["en"]);
        assert_eq!(
            codes(&with(&["uk", "ru", "en"])),
            ["uk", "ru", "en"],
            "a choice is kept"
        );
    }

    #[test]
    fn unknown_words_fall_back_to_the_defaults_and_unknown_periods_keep_for_ever() {
        let settings = DictationSettings {
            fallback_language: "cy".into(),
            model: "large-v2".into(),
            audio_days: "14".into(),
            prompt_days: "".into(),
            panel_place: "top".into(),
            after_stop: "later".into(),
            review_hotkey: "send".into(),
            text_model: "gemma-3".into(),
            text_model_keep: "".into(),
            ..DictationSettings::default()
        };
        assert_eq!(settings.text_model(), ModelKind::Gemma4E4b);
        assert_eq!(settings.text_model_keep(), Keep::FiveMinutes);
        assert_eq!(settings.panel_place(), PanelPlace::BottomCentre);
        assert_eq!(settings.after_stop(), AfterStop::Paste);
        assert_eq!(settings.review_hotkey(), ReviewHotkey::Paste);
        assert_eq!(settings.fallback(), None, "cy is not offered");
        assert_eq!(settings.model().id, TURBO_Q5);
        assert_eq!(settings.audio_days(), AudioDays::Forever, "deletes nothing");
        assert_eq!(
            settings.prompt_days(),
            AudioDays::Forever,
            "deletes nothing"
        );
        let auto = DictationSettings {
            fallback_language: AUTO.into(),
            ..DictationSettings::default()
        };
        assert_eq!(auto.fallback(), None);
    }

    #[test]
    fn the_translation_target_is_the_set_language_else_the_first_chosen_other_than_the_text_else_english()
     {
        let with = |to: &str, chosen: &[&str]| DictationSettings {
            translate_to: to.into(),
            languages: chosen.iter().map(|code| code.to_string()).collect(),
            ..DictationSettings::default()
        };
        let cases = [
            (with("de", &["en", "ru"]), Some("ru"), Some("de")),
            (with("ru", &["en"]), Some("ru"), Some("ru")),
            (with(AUTO, &["en", "ru"]), Some("ru"), Some("en")),
            (with(AUTO, &["en", "ru"]), Some("en"), Some("ru")),
            (with(AUTO, &["en"]), Some("ru"), Some("en")),
            (with(AUTO, &["en"]), Some("en"), None),
            (with(AUTO, &["ru", "uk"]), Some("en"), Some("ru")),
            (with(AUTO, &["uk", "ru"]), None, Some("uk")),
            (with(AUTO, &[]), None, Some("en")),
            (with("klingon", &["en", "ru"]), Some("ru"), Some("en")),
            (with("", &["en"]), Some("en"), None),
        ];
        for (settings, source, want) in cases {
            assert_eq!(
                settings.translate_target(source).as_deref(),
                want,
                "{} {:?} from {source:?}",
                settings.translate_to,
                settings.languages
            );
        }
    }

    #[test]
    fn every_spec_accepts_its_default_and_refuses_what_is_not_offered() {
        let specs = settings();
        assert_eq!(specs.len(), 25);
        for spec in &specs {
            assert_eq!(spec.section, ID);
            assert_eq!(validate(spec, &spec.default), Ok(()), "{}", spec.key);
        }
        let spec = |key: &str| find(&specs, &format!("dictation.{key}")).unwrap();
        let ok = |key: &str, value: serde_json::Value| validate(spec(key), &value).is_ok();
        assert!(ok("languages", json!(["he", "es"])));
        assert!(ok("languages", json!([])));
        assert!(!ok("languages", json!(["cy"])));
        assert!(ok("after_stop", json!("review")));
        assert!(ok("after_stop", json!("paste_and_send")));
        assert!(!ok("after_stop", json!("send")));
        for press in ["paste", "paste_and_send", "new_dictation"] {
            assert!(ok("review_hotkey", json!(press)));
        }
        assert!(!ok("review_hotkey", json!("review")));
        assert!(!ok("review_hotkey", json!("")));
        assert!(ok("fallback_language", json!("auto")));
        assert!(ok("fallback_language", json!("mk")));
        assert!(!ok("fallback_language", json!("cy")));
        assert!(ok("translate_to", json!("auto")));
        assert!(ok("translate_to", json!("de")));
        assert!(!ok("translate_to", json!("cy")));
        assert!(!ok("translate_to", json!("")));
        assert!(!ok("translate_to", json!(true)), "not a switch");
        for model in MODELS {
            assert!(ok("model", json!(model.id)));
        }
        assert!(!ok("model", json!("silero-v5.1.2")), "the VAD is no choice");
        for kind in ModelKind::ALL {
            assert!(ok("text_model", json!(kind.id())));
        }
        assert!(!ok("text_model", json!("gemma-4-E4B")), "ids match exactly");
        assert!(!ok("text_model", json!(MODELS[0].id)), "no speech model");
        for keep in ["at_once", "five_minutes", "while_running"] {
            assert!(ok("text_model_keep", json!(keep)));
        }
        assert!(!ok("text_model_keep", json!("forever")));
        assert!(ok("auto_actions", json!([])));
        assert!(
            ok("auto_actions", json!(["clean_up", "a1f00", "not_yet"])),
            "own ids too"
        );
        assert!(
            !ok("auto_actions", json!(["clean_up", "clean_up"])),
            "each once"
        );
        assert!(!ok("auto_actions", json!("clean_up")), "a list");
        assert!(ok("send_preview", json!(false)));
        assert!(!ok("send_preview", json!("no")));
        for seconds in [0, 1, 4, 15] {
            assert!(ok("saved_note_seconds", json!(seconds)), "{seconds}");
        }
        for broken in [json!(-1), json!(16), json!("4"), json!(4.5), json!(true)] {
            assert!(!ok("saved_note_seconds", broken.clone()), "{broken}");
        }
        for minutes in PAUSE_REMINDER_CHOICES.into_iter().chain([3]) {
            assert!(ok("pause_reminder_minutes", json!(minutes)), "{minutes}");
        }
        for broken in [json!(-1), json!(16), json!("5"), json!(2.5), json!(false)] {
            assert!(!ok("pause_reminder_minutes", broken.clone()), "{broken}");
        }
        assert!(ok("pause_sound", json!(true)));
        assert!(!ok("pause_sound", json!("on")), "a switch");
        assert!(ok("duck_others", json!(false)));
        assert!(!ok("duck_others", json!("off")), "a switch");
        for percent in DUCK_PERCENT_CHOICES.into_iter().chain([1, 35, 100]) {
            assert!(ok("duck_percent", json!(percent)), "{percent}");
        }
        for broken in [json!(-1), json!(101), json!("20"), json!(0.2), json!(true)] {
            assert!(!ok("duck_percent", broken.clone()), "{broken}");
        }
        for days in ["1", "7", "30", "forever"] {
            assert!(ok("audio_days", json!(days)));
        }
        assert!(!ok("audio_days", json!("0")));
        for days in ["1", "7", "30", "forever"] {
            assert!(ok("prompt_days", json!(days)));
        }
        assert!(!ok("prompt_days", json!("14")));
        assert!(!ok("prompt_days", json!(7)), "a number is not an enum word");
        assert!(ok("panel_place", json!("bottom_centre")));
        assert!(ok("panel_place", json!("caret")));
        assert!(!ok("panel_place", json!("cursor")));
        assert!(!ok("panel_place", json!(true)), "not a switch");
        assert!(ok("live_draft", json!(false)));
        assert!(!ok("live_draft", json!("off")), "a switch");
        assert!(ok("language_hint", json!(false)));
        assert!(!ok("language_hint", json!("off")), "a switch");
        assert!(ok("voice_commands", json!(false)));
        assert!(!ok("voice_commands", json!(0)), "a switch");
        assert!(ok("builtin_replacements", json!(false)));
        assert!(!ok("builtin_replacements", json!(0)), "a switch");
        assert!(ok("hotkey", json!("")));
        assert!(ok("hotkey", json!("ctrl+opt+cmd+d")));
        assert!(!ok("hotkey", json!("ctrl++d")));
        assert_eq!(
            spec("hotkey").restart.is_some(),
            toolcrab_ui::i18n::words().desktop_assigns_hotkeys,
            "applied at once where Toolcrab registers the keys"
        );
    }
}
