//! The island: a black shape on the notch (or a capsule in the menu bar on screens without
//! one) that opens like the iPhone's Dynamic Island and shows the sections of the running
//! features. `service` is the pure part (state machine, spring, geometry); `ui` is the window.
//! It knows nothing about other features: the app hands it their sections.

pub mod service;
pub mod ui;

use anyhow::Result;
use serde_json::Value;
use toolcrab_core::{Command, CommandSpec, Feature};

pub const ID: &str = "island";

/// The `[island]` section of the config.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct IslandSettings {
    /// Hovering the island opens it (it always opens on a click).
    pub open_on_hover: bool,
    /// System-wide hotkey that opens the island, e.g. `"ctrl+opt+cmd+i"`; empty for none.
    pub hotkey: String,
}

impl Default for IslandSettings {
    fn default() -> Self {
        Self {
            open_on_hover: true,
            hotkey: String::new(),
        }
    }
}

/// Whether the island runs when the config does not say: only on a screen with a notch.
pub fn default_enabled(has_notch: bool) -> bool {
    has_notch
}

/// The island feature. It has no background work: running means the app shows the window.
#[derive(Default)]
pub struct IslandFeature;

impl Feature for IslandFeature {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Island"
    }

    fn description(&self) -> &'static str {
        "Opens the clipboard and the mixer from the notch (or a capsule in the menu bar)."
    }

    fn start(&mut self) -> Result<()> {
        Ok(())
    }

    fn stop(&mut self) {}

    fn commands(&self) -> Vec<CommandSpec> {
        Vec::new()
    }

    fn handle(&mut self, command: Command) -> Result<Value> {
        anyhow::bail!("unknown command `{}`", command.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_on_only_with_a_notch() {
        assert!(default_enabled(true));
        assert!(!default_enabled(false));
    }

    #[test]
    fn island_settings_defaults_and_explicit_values() {
        let mut settings = toolcrab_core::Settings::default();
        let read = |settings: &toolcrab_core::Settings| settings.section::<IslandSettings>(ID);
        assert_eq!(read(&settings).unwrap(), IslandSettings::default());
        assert!(IslandSettings::default().open_on_hover);
        assert_eq!(IslandSettings::default().hotkey, "");
        settings.set_key(ID, "open_on_hover", false);
        settings.set_key(ID, "hotkey", "ctrl+opt+cmd+i");
        settings.set_key(ID, "future", 1);
        let section = read(&settings).unwrap();
        assert!(!section.open_on_hover);
        assert_eq!(section.hotkey, "ctrl+opt+cmd+i");
        settings.set_key(ID, "open_on_hover", "yes");
        assert!(
            read(&settings).is_err(),
            "a wrong type is an error; the app uses the defaults"
        );
    }

    #[test]
    fn the_feature_has_no_commands() {
        let mut feature = IslandFeature;
        assert!(feature.commands().is_empty());
        assert!(feature.start().is_ok());
        assert!(
            feature
                .handle(Command::new("island.x", serde_json::json!({})))
                .is_err()
        );
    }
}
