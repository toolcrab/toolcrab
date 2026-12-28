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
const DEFAULT_LANGUAGES: [&str; 1] = ["en"];
/// The [`DictationSettings::fallback_language`] word for "let the model choose".
pub const AUTO: &str = "auto";

/// The `[dictation]` section of the config. The fields hold what the file says; the methods
/// give the values that apply.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct DictationSettings {
    /// Language codes of [`toolcrab_speech::languages::LANGUAGES`].
    pub languages: Vec<String>,
    /// [`AUTO`] or one language code. A code that is not among the applied `languages` counts as
    /// [`AUTO`].
    pub fallback_language: String,
    /// An id of [`toolcrab_speech::models::MODELS`].
    pub model: String,
    /// An [`AudioDays`] word. A value that is not a string reads as an unknown word.
    #[serde(deserialize_with = "word_or_unknown")]
    pub audio_days: String,
    /// An [`AudioDays`] word: how long a dictation with the built-in prompt tag is kept. A value
    /// that is not a string reads as an unknown word.
    #[serde(deserialize_with = "word_or_unknown")]
    pub prompt_days: String,
    /// An [`AfterStop`] word: deliver a stopped dictation or keep it in review.
    pub after_stop: String,
    /// A [`ReviewHotkey`] word: what the hotkey does while a review's text is ready.
    pub review_hotkey: String,
    /// Put the text of a finished dictation on the clipboard (not in review).
    pub copy: bool,
    /// Also paste it (see [`crate::deliver`]).
    pub auto_paste: bool,
    /// Starts and stops a dictation from any app; empty for none.
    pub hotkey: String,
    /// A [`PanelPlace`] word: where the recording panel opens.
    pub panel_place: String,
    /// The panel shows a draft of the words while they are spoken; off: no draft decodes.
    pub live_draft: bool,
    /// Suggest adding a language heard in a dictation outside `languages`
    /// ([`crate::Snapshot::language_hint`]); off: never detected for it, never suggested.
    pub language_hint: bool,
    /// A final chunk that is a phrase of [`crate::voice`] alone is done instead of written; off: it
    /// is ordinary text, in drafts too.
    pub voice_commands: bool,
    /// The built-in replacements apply ([`crate::builtin`]) beside the user's own.
    pub builtin_replacements: bool,
    /// Text action ids ([`crate::actions`]) run in this order on each dictation once it is
    /// transcribed, before it is delivered; unknown ids are skipped. Empty: none.
    pub auto_actions: Vec<String>,
    /// [`AUTO`] or one language code: the language the Translate action writes
    /// ([`DictationSettings::translate_target`]).
    pub translate_to: String,
    /// With `after_stop = paste_and_send` and automatic actions, the result is shown for
    /// [`crate::review::SEND_PREVIEW_MS`] before it is sent; off: sent at once. A value that is not
    /// a bool reads as on.
    #[serde(deserialize_with = "bool_or_on")]
    pub send_preview: bool,
    /// Seconds the panel says a recording stopped with Escape is kept
    /// ([`DictationSettings::saved_note_ms`]); 0: no note.
    pub saved_note_seconds: i64,
    /// Minutes between the notices that a paused recording is still paused
    /// ([`DictationSettings::pause_reminder_ms`]); 0: none.
    pub pause_reminder_minutes: i64,
    /// A system sound when speech is heard while the recording is paused.
    pub pause_sound: bool,
    /// Other apps play quieter while a dictation records ([`DictationSettings::duck_level`]).
    pub duck_others: bool,
    /// Percent of each other app's own volume it plays at while ducked; 0: silent.
    pub duck_percent: i64,
}

/// A string as it is, any other value as an empty word, which no [`AudioDays`] is.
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

/// The period of `word`; [`AudioDays::Forever`] for an unknown one, so a typo deletes nothing.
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

    /// The fallback language; `None` for [`AUTO`] and for a code outside [`Self::languages()`].
    pub fn fallback(&self) -> Option<LangCode> {
        let code = LangCode(self.fallback_language.clone());
        self.languages().contains(&code).then_some(code)
    }

    /// The language the Translate action writes for a text in `source`: `translate_to` when it is
    /// an offered language; otherwise the first of [`Self::languages()`] other than `source`, else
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

    /// How long audio is kept; [`AudioDays::Forever`] for an unknown word.
    pub fn audio_days(&self) -> AudioDays {
        days_or_forever(&self.audio_days, "audio_days", &UNKNOWN_AUDIO_DAYS_LOGGED)
    }

    /// How long a prompt (a dictation with [`crate::tags::PROMPT`]) is kept; [`AudioDays::Forever`]
    /// for an unknown word.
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

    /// Writes into `raw` the value [`keep_unless_chosen(false, raw)`](Self::keep_unless_chosen)
    /// applies to each of its keys that `raw` lacks, so a file saved from `raw` keeps applying it
    /// once it loads.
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

    /// How long the note after a quiet stop shows, in ms; 0: none. The default for a value outside
    /// 0 to [`MAX_SAVED_NOTE_SECONDS`].
    pub fn saved_note_ms(&self) -> u64 {
        let seconds = u64::try_from(self.saved_note_seconds)
            .ok()
            .filter(|s| *s <= MAX_SAVED_NOTE_SECONDS as u64)
            .unwrap_or(DEFAULT_SAVED_NOTE_SECONDS as u64);
        seconds * 1000
    }

    /// How often a paused recording says it is still paused, in ms; 0: never. The default for a
    /// value outside 0 to [`MAX_PAUSE_REMINDER_MINUTES`].
    pub fn pause_reminder_ms(&self) -> u64 {
        let minutes = u64::try_from(self.pause_reminder_minutes)
            .ok()
            .filter(|m| *m <= MAX_PAUSE_REMINDER_MINUTES as u64)
            .unwrap_or(DEFAULT_PAUSE_REMINDER_MINUTES as u64);
        minutes * 60 * 1000
    }

    /// The level other apps play at while a dictation records
    /// ([`toolcrab_core::duck::duck_level`]); `None`: they are not lowered.
    pub fn duck_level(&self) -> Option<f32> {
        toolcrab_core::duck::duck_level(self.duck_others, self.duck_percent)
    }
}

/// [`DictationSettings::saved_note_seconds`]: its default, its largest value and the choices the
/// Settings page offers (0 is off).
const DEFAULT_SAVED_NOTE_SECONDS: i64 = 4;
pub const MAX_SAVED_NOTE_SECONDS: i64 = 15;
pub const SAVED_NOTE_CHOICES: [i64; 5] = [0, 2, 4, 6, 10];

/// [`DictationSettings::pause_reminder_minutes`]: its default, its largest value and the choices
/// the Settings page offers (0 is off).
const DEFAULT_PAUSE_REMINDER_MINUTES: i64 = 5;
pub const MAX_PAUSE_REMINDER_MINUTES: i64 = 15;
pub const PAUSE_REMINDER_CHOICES: [i64; 5] = [0, 2, 5, 10, 15];

#[cfg(test)]
mod tests {
    use super::*;

    fn codes(settings: &DictationSettings) -> Vec<String> {
        settings
            .languages()
            .into_iter()
            .map(|code| code.0)
            .collect()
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
    fn other_apps_are_lowered_to_the_set_percent() {
        assert_eq!(DictationSettings::default().duck_level(), Some(0.2));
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
    fn a_file_saved_after_a_failed_load_keeps_what_applied_until_then() {
        let cases = [
            (None, None, "forever", "forever"),
            (Some("1"), None, "1", "forever"),
            (None, Some("30"), "forever", "30"),
            (Some("7"), Some("forever"), "7", "forever"),
        ];
        for (audio, prompt, want_audio, want_prompt) in cases {
            let mut raw = toolcrab_core::Settings::default();
            raw.set_key(ID, "copy", false);
            for (key, chosen) in [("audio_days", audio), ("prompt_days", prompt)] {
                if let Some(chosen) = chosen {
                    raw.set_key(ID, key, chosen);
                }
            }
            let read =
                |raw: &toolcrab_core::Settings| raw.section::<DictationSettings>(ID).unwrap();
            let applied = read(&raw).keep_unless_chosen(false, &raw);
            DictationSettings::fill_unchosen(&mut raw);
            let section = &raw.other[ID];
            assert_eq!(section["audio_days"].as_str(), Some(want_audio));
            assert_eq!(section["prompt_days"].as_str(), Some(want_prompt));
            let loaded = read(&raw).keep_unless_chosen(true, &raw);
            assert_eq!(loaded, applied, "{audio:?} {prompt:?}");
            assert!(!loaded.copy, "the other keys stay");
        }
    }

    #[test]
    fn each_word_for_the_stop_and_the_review_hotkey_is_read_as_it_is_written() {
        let read = |word: &str| {
            let settings = read_file(&format!(
                "[dictation]\nafter_stop = \"{word}\"\nreview_hotkey = \"{word}\"\n"
            ));
            (settings.after_stop(), settings.review_hotkey())
        };
        let cases = [
            ("paste", AfterStop::Paste, ReviewHotkey::Paste),
            (
                "paste_and_send",
                AfterStop::PasteAndSend,
                ReviewHotkey::PasteAndSend,
            ),
            ("review", AfterStop::Review, ReviewHotkey::Paste),
            (
                "new_dictation",
                AfterStop::Paste,
                ReviewHotkey::NewDictation,
            ),
            ("Review", AfterStop::Paste, ReviewHotkey::Paste),
            ("", AfterStop::Paste, ReviewHotkey::Paste),
        ];
        for (word, after_stop, review_hotkey) in cases {
            assert_eq!(read(word), (after_stop, review_hotkey), "{word:?}");
        }
    }

    #[test]
    fn an_unknown_period_is_logged_once_and_a_known_one_never() {
        toolcrab_core::testing::capture_logs();
        let lines = || toolcrab_core::testing::logged_here().len();
        let logged = AtomicBool::new(false);
        let days = |word: &str| days_or_forever(word, "audio_days", &logged);
        assert_eq!(days("30"), AudioDays::Thirty);
        assert_eq!(lines(), 0, "a known word");
        for word in ["14", "14", "soon"] {
            assert_eq!(days(word), AudioDays::Forever);
            assert_eq!(lines(), 1, "{word}");
        }
        let other = AtomicBool::new(false);
        days_or_forever("14", "prompt_days", &other);
        assert_eq!(lines(), 2, "each key has its own");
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
            ..DictationSettings::default()
        };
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
}
