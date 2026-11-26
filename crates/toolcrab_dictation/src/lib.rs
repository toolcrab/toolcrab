//! Dictation: speech recorded from the microphone, turned into text on this machine and copied
//! or pasted into the app in front. Every dictation keeps its text; its audio is kept for
//! `audio_days`. Stored under `<app data>/dictation/`. `service` holds the logic and must not
//! import gpui.

pub mod service;

use serde_json::json;
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_speech::LangCode;
use toolcrab_speech::languages::{self, LANGUAGES};
use toolcrab_speech::models::{MODELS, Model, TURBO_Q5};

use service::retention::AudioDays;

pub const ID: &str = "dictation";

/// The languages offered before the user picks any.
pub const DEFAULT_LANGUAGES: [&str; 3] = ["uk", "ru", "en"];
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
    /// An `AudioDays` word.
    pub audio_days: String,
    /// Put the text of a finished dictation on the clipboard.
    pub copy: bool,
    /// Also paste it (see `service::deliver`).
    pub auto_paste: bool,
    /// Starts and stops a dictation from any app; empty for none.
    pub hotkey: String,
}

impl Default for DictationSettings {
    fn default() -> Self {
        Self {
            languages: DEFAULT_LANGUAGES.map(String::from).to_vec(),
            fallback_language: AUTO.into(),
            model: TURBO_Q5.into(),
            audio_days: AudioDays::default().as_config().into(),
            copy: true,
            auto_paste: true,
            hotkey: String::new(),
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

    /// The catalog model of `model`; the default model for an unknown id.
    pub fn model(&self) -> &'static Model {
        let by_id = |id: &str| MODELS.iter().find(|model| model.id == id);
        by_id(&self.model)
            .or_else(|| by_id(TURBO_Q5))
            .expect("the catalog has the default model")
    }

    /// How long audio is kept; the default for an unknown word.
    pub fn audio_days(&self) -> AudioDays {
        AudioDays::from_config(&self.audio_days).unwrap_or_default()
    }
}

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
            "The languages you dictate in. With one, it is never detected; with none, uk, ru and en.",
        ),
        spec(
            "fallback_language",
            "When the language is unclear",
            Kind::Enum([AUTO].into_iter().chain(codes).collect()),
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
            "copy",
            "Copy the text",
            Kind::Bool,
            json!(defaults.copy),
            "A finished dictation puts its text on the clipboard.",
        ),
        spec(
            "auto_paste",
            "Paste automatically",
            Kind::Bool,
            json!(defaults.auto_paste),
            "Also paste the copied text when the app that was in front at the start still is \
             (needs Accessibility).",
        ),
        spec(
            "hotkey",
            "Global hotkey",
            Kind::Text {
                check: Some(|text| toolcrab_platform::Hotkey::parse(text).map(|_| ())),
            },
            json!(defaults.hotkey),
            "Starts and stops a dictation from any app, such as \"ctrl+opt+cmd+d\"; empty for none.",
        )
        .restart("after Toolcrab restarts"),
    ]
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
    fn defaults_are_the_documented_ones() {
        let defaults = DictationSettings::default();
        assert_eq!(codes(&defaults), ["uk", "ru", "en"]);
        assert_eq!(defaults.fallback(), None);
        assert_eq!(defaults.model().id, TURBO_Q5);
        assert_eq!(defaults.audio_days(), AudioDays::Seven);
        assert!(defaults.copy && defaults.auto_paste);
        assert_eq!(defaults.hotkey, "");
    }

    #[test]
    fn the_section_reads_defaults_explicit_values_and_rejects_wrong_types() {
        let mut settings = toolcrab_core::Settings::default();
        let read = |settings: &toolcrab_core::Settings| settings.section::<DictationSettings>(ID);
        assert_eq!(read(&settings).unwrap(), DictationSettings::default());
        settings.set_key(ID, "languages", vec!["en", "mk"]);
        settings.set_key(ID, "fallback_language", "he");
        settings.set_key(ID, "model", "small-q5_1");
        settings.set_key(ID, "audio_days", "forever");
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
        assert!(!section.copy && section.auto_paste);
        settings.set_key(ID, "audio_days", 7);
        assert!(read(&settings).is_err(), "a number is not an enum word");
    }

    #[test]
    fn languages_keep_offered_codes_once_in_order_else_the_defaults() {
        let with = |list: &[&str]| DictationSettings {
            languages: list.iter().map(|code| code.to_string()).collect(),
            ..DictationSettings::default()
        };
        assert_eq!(codes(&with(&["en", "xx", "EN", "en", "de"])), ["en", "de"]);
        assert_eq!(codes(&with(&["de"])), ["de"]);
        assert_eq!(codes(&with(&[])), ["uk", "ru", "en"]);
        assert_eq!(codes(&with(&["cy", "auto", ""])), ["uk", "ru", "en"]);
    }

    #[test]
    fn unknown_words_fall_back_to_the_defaults() {
        let settings = DictationSettings {
            fallback_language: "cy".into(),
            model: "large-v2".into(),
            audio_days: "14".into(),
            ..DictationSettings::default()
        };
        assert_eq!(settings.fallback(), None, "cy is not offered");
        assert_eq!(settings.model().id, TURBO_Q5);
        assert_eq!(settings.audio_days(), AudioDays::Seven);
        let auto = DictationSettings {
            fallback_language: AUTO.into(),
            ..DictationSettings::default()
        };
        assert_eq!(auto.fallback(), None);
    }

    #[test]
    fn every_spec_accepts_its_default_and_refuses_what_is_not_offered() {
        let specs = settings();
        assert_eq!(specs.len(), 7);
        for spec in &specs {
            assert_eq!(spec.section, ID);
            assert_eq!(validate(spec, &spec.default), Ok(()), "{}", spec.key);
        }
        let spec = |key: &str| find(&specs, &format!("dictation.{key}")).unwrap();
        let ok = |key: &str, value: serde_json::Value| validate(spec(key), &value).is_ok();
        assert!(ok("languages", json!(["he", "es"])));
        assert!(ok("languages", json!([])));
        assert!(!ok("languages", json!(["cy"])));
        assert!(ok("fallback_language", json!("auto")));
        assert!(ok("fallback_language", json!("mk")));
        assert!(!ok("fallback_language", json!("cy")));
        for model in MODELS {
            assert!(ok("model", json!(model.id)));
        }
        assert!(!ok("model", json!("silero-v5.1.2")), "the VAD is no choice");
        for days in ["1", "7", "30", "forever"] {
            assert!(ok("audio_days", json!(days)));
        }
        assert!(!ok("audio_days", json!("0")));
        assert!(ok("hotkey", json!("")));
        assert!(ok("hotkey", json!("ctrl+opt+cmd+d")));
        assert!(!ok("hotkey", json!("ctrl++d")));
        assert!(spec("hotkey").restart.is_some());
    }
}
