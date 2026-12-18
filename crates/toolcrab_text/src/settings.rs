//! The `[text]` section of the config: which text model the service runs, how long it stays in
//! memory and the language a selection is translated into. Pure.

use serde::Deserialize;
use serde_json::json;
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_llm::ModelKind;
use toolcrab_text_service::catalog::{DEFAULT_TEXT_MODEL, Keep, TEXT_MODELS};
use toolcrab_text_service::prompt::{ENGLISH_NAMES, offered};

use crate::ID;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct TextSettings {
    /// The text model's id (`ModelKind::id`).
    pub model: String,
    /// How long the model stays in memory after an answer (`Keep::as_config`).
    pub keep: String,
    /// The language a selection is translated into: `auto` or the language code last picked.
    pub translate_to: String,
}

/// The `translate_to` word for no remembered language.
const AUTO: &str = "auto";

/// The key of the language a selection is translated into.
pub const TRANSLATE_TO: &str = "translate_to";

impl Default for TextSettings {
    fn default() -> Self {
        Self {
            model: DEFAULT_TEXT_MODEL.id().into(),
            keep: Keep::default().as_config().into(),
            translate_to: AUTO.into(),
        }
    }
}

impl TextSettings {
    /// The text model; the default for an unknown id.
    pub fn model(&self) -> ModelKind {
        ModelKind::from_id(&self.model).unwrap_or(DEFAULT_TEXT_MODEL)
    }

    /// How long the text model stays in memory; the default for an unknown word.
    pub fn keep(&self) -> Keep {
        Keep::from_config(&self.keep).unwrap_or_default()
    }

    /// The remembered language a selection is translated into when it is an offered one; `None`
    /// for `auto` and any other word.
    pub fn translate_to(&self) -> Option<&'static str> {
        offered(&self.translate_to)
    }
}

/// The `[text]` settings for the settings registry.
pub fn specs() -> Vec<SettingSpec> {
    let defaults = TextSettings::default();
    let spec = |key, label, kind, default, description| {
        SettingSpec::new(ID, key, label, kind, default, description).page("Text model")
    };
    let codes = ENGLISH_NAMES.iter().map(|(code, ..)| *code);
    vec![
        spec(
            "model",
            "Text model",
            Kind::Enum(TEXT_MODELS.iter().map(|model| model.kind.id()).collect()),
            json!(defaults.model),
            "The model on this computer that the text actions run on; it is downloaded once. \
             gemma-4-e2b is the lightest, gemma-4-e4b suits 8 GB of memory and more, gemma-4-12b \
             writes better and needs 16 GB.",
        ),
        spec(
            "keep",
            "Keep the text model in memory",
            Kind::Enum(Keep::ALL.map(Keep::as_config).to_vec()),
            json!(defaults.keep),
            "How long the text model stays in memory after it answers: at_once (unloaded after \
             each answer), five_minutes (after five minutes without one) or while_running (while \
             the app runs). An idle model is unloaded sooner when another model needs the memory. \
             Loading it again takes a second or two.",
        ),
        SettingSpec::new(
            ID,
            TRANSLATE_TO,
            "Translate a selection into",
            Kind::Enum([AUTO].into_iter().chain(codes).collect()),
            json!(defaults.translate_to),
            "The language the Translate button by a selected text writes: auto (the first of your \
             system's languages that is not the text's own) or the language code you last picked \
             in its menu.",
        )
        .elsewhere("the Translate menu of the window by a selected text"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_are_the_default_model_and_keep() {
        let settings = TextSettings::default();
        assert_eq!(settings.model(), DEFAULT_TEXT_MODEL);
        assert_eq!(settings.keep(), Keep::default());
        assert_eq!(settings.translate_to(), None);
    }

    #[test]
    fn translate_to_is_an_offered_code_else_none() {
        let with = |word: &str| TextSettings {
            translate_to: word.into(),
            ..TextSettings::default()
        };
        assert_eq!(with("de").translate_to(), Some("de"));
        assert_eq!(with("auto").translate_to(), None);
        assert_eq!(with("cy").translate_to(), None);
        assert_eq!(with("").translate_to(), None);
    }

    #[test]
    fn an_unknown_model_or_keep_word_reads_as_the_default() {
        let settings = TextSettings {
            model: "gpt-9".into(),
            keep: "forever".into(),
            translate_to: "auto".into(),
        };
        assert_eq!(settings.model(), DEFAULT_TEXT_MODEL);
        assert_eq!(settings.keep(), Keep::default());
    }

    #[test]
    fn the_specs_accept_exactly_the_catalog_ids_and_the_keep_words() {
        let specs = specs();
        let ok = |key: &str, value: serde_json::Value| {
            let spec = specs.iter().find(|spec| spec.key == key).unwrap();
            toolcrab_core::setting::validate(spec, &value).is_ok()
        };
        for kind in ModelKind::ALL {
            assert!(ok("model", json!(kind.id())));
        }
        assert!(!ok("model", json!("gemma-4-E4B")), "ids match exactly");
        assert!(!ok("model", json!("small-q5_1")), "no speech model");
        for keep in ["at_once", "five_minutes", "while_running"] {
            assert!(ok("keep", json!(keep)));
        }
        assert!(!ok("keep", json!("forever")));
        assert!(ok("translate_to", json!("auto")));
        assert!(ok("translate_to", json!("he")));
        assert!(!ok("translate_to", json!("cy")));
        assert!(!ok("translate_to", json!("")));
        let translate_to = specs.iter().find(|spec| spec.key == "translate_to");
        assert!(
            matches!(
                translate_to.unwrap().place,
                toolcrab_core::setting::Place::Elsewhere(_)
            ),
            "not on a Settings page"
        );
    }

    #[test]
    fn every_language_of_the_translate_menu_is_offered_stored_and_read_back() {
        let specs = specs();
        let spec = specs.iter().find(|spec| spec.key == TRANSLATE_TO).unwrap();
        for (code, _) in toolcrab_ui::i18n::SPEECH_LANGUAGE_NAMES {
            assert_eq!(offered(code), Some(code), "{code}: a pick runs");
            assert!(
                toolcrab_core::setting::validate(spec, &json!(code)).is_ok(),
                "{code}: stored"
            );
            let mut config = toolcrab_core::Settings::default();
            config.set_key(ID, TRANSLATE_TO, code);
            let read = config.section::<TextSettings>(ID).unwrap();
            assert_eq!(read.translate_to(), Some(code), "{code}: read back");
        }
    }

    #[test]
    fn the_section_reads_from_the_config() {
        let mut config = toolcrab_core::Settings::default();
        config.set_key(ID, "model", ModelKind::Gemma4E2b.id());
        let read = config.section::<TextSettings>(ID).unwrap();
        assert_eq!(read.model(), ModelKind::Gemma4E2b);
        assert_eq!(
            read.keep(),
            Keep::default(),
            "an absent key keeps its default"
        );
    }
}
