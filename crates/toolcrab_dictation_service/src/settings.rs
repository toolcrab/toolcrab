//! The `[dictation]` settings: what the config file says and the values that apply.

use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;
use toolcrab_core::PanelPlace;
use toolcrab_core::duck::DEFAULT_DUCK_PERCENT;
use toolcrab_speech::LangCode;
use toolcrab_speech::languages;
use toolcrab_speech::models::{MODELS, Model, TURBO_Q5};

use super::retention::AudioDays;
use super::review::{AfterStop, ReviewHotkey};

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
    /// Also paste it (see `deliver`).
    pub auto_paste: bool,
    /// Starts and stops a dictation from any app; empty for none.
    pub hotkey: String,
    /// A `PanelPlace` word: where the recording panel opens.
    pub panel_place: String,
    /// The panel shows a draft of the words while they are spoken; off: no draft decodes.
    pub live_draft: bool,
    /// Suggest adding a language heard in a dictation outside `languages`
    /// (`Snapshot::language_hint`); off: never detected for it, never suggested.
    pub language_hint: bool,
    /// A final chunk that is a phrase of `voice` alone is done instead of written;
    /// off: it is ordinary text, in drafts too.
    pub voice_commands: bool,
    /// The built-in replacements apply (`builtin`) beside the user's own.
    pub builtin_replacements: bool,
    /// Text action ids (`actions`) run in this order on each dictation once it is
    /// transcribed, before it is delivered; unknown ids are skipped. Empty: none.
    pub auto_actions: Vec<String>,
    /// `AUTO` or one language code: the language the Translate action writes
    /// (`translate_target`).
    pub translate_to: String,
    /// With `after_stop = paste_and_send` and automatic actions, the result is shown for
    /// `review::SEND_PREVIEW_MS` before it is sent; off: sent at once. A value that is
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

    /// How long a prompt (a dictation with `tags::PROMPT`) is kept; `Forever` for an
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

    /// The level other apps play at while a dictation records (`toolcrab_core::duck::duck_level`);
    /// `None`: they are not lowered.
    pub fn duck_level(&self) -> Option<f32> {
        toolcrab_core::duck::duck_level(self.duck_others, self.duck_percent)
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
