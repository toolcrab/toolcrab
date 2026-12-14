//! The `[text]` section of the config: which text model the service runs and how long it stays
//! in memory. Pure.

use serde::Deserialize;
use serde_json::json;
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_llm::ModelKind;
use toolcrab_text_service::catalog::{DEFAULT_TEXT_MODEL, Keep, TEXT_MODELS};

use crate::ID;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct TextSettings {
    /// The text model's id (`ModelKind::id`).
    pub model: String,
    /// How long the model stays in memory after an answer (`Keep::as_config`).
    pub keep: String,
}

impl Default for TextSettings {
    fn default() -> Self {
        Self {
            model: DEFAULT_TEXT_MODEL.id().into(),
            keep: Keep::default().as_config().into(),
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
}

/// The `[text]` settings for the settings registry.
pub fn specs() -> Vec<SettingSpec> {
    let defaults = TextSettings::default();
    let spec = |key, label, kind, default, description| {
        SettingSpec::new(ID, key, label, kind, default, description).page("Text model")
    };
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
    }

    #[test]
    fn an_unknown_model_or_keep_word_reads_as_the_default() {
        let settings = TextSettings {
            model: "gpt-9".into(),
            keep: "forever".into(),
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
