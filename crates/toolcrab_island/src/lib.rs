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
    /// Close the open island when the pointer stays away from it for `close_delay_ms`.
    pub close_on_leave: bool,
    /// Milliseconds; kept between 200 and 5000 (see `close_delay`).
    pub close_delay_ms: i64,
    /// The section ids the island shows, in tab order; `None` (key absent) = `DEFAULT_SECTIONS`.
    pub sections: Option<Vec<String>>,
}

impl Default for IslandSettings {
    fn default() -> Self {
        Self {
            open_on_hover: true,
            hotkey: String::new(),
            close_on_leave: true,
            close_delay_ms: 1000,
            sections: None,
        }
    }
}

impl IslandSettings {
    /// The close delay, clamped to the allowed range.
    pub fn close_delay(&self) -> std::time::Duration {
        service::tuning::clamp_close_delay(self.close_delay_ms)
    }
}

/// What the island shows when `[island] sections` is absent.
pub const DEFAULT_SECTIONS: &[&str] = &["audio"];

/// The sections the island shows, in order: the configured ids (or `DEFAULT_SECTIONS` when the
/// key is absent) that are `available` (their feature runs), each once. Unknown ids are skipped
/// here and stay in the config. The list is the one place that decides what the island shows.
pub fn shown_sections<'a>(configured: Option<&[String]>, available: &[&'a str]) -> Vec<&'a str> {
    let default: Vec<String> = DEFAULT_SECTIONS.iter().map(|id| id.to_string()).collect();
    let wanted = configured.unwrap_or(&default);
    let mut shown: Vec<&'a str> = Vec::new();
    for id in wanted {
        if let Some(available) = available
            .iter()
            .find(|available| **available == id.as_str())
            && !shown.contains(available)
        {
            shown.push(available);
        }
    }
    shown
}

/// The configured list after turning section `id` on (appended at the end) or off (removed).
/// Starts from `DEFAULT_SECTIONS` when the key is absent; other ids, also unknown ones, stay.
pub fn toggle_section(configured: Option<&[String]>, id: &str, on: bool) -> Vec<String> {
    let mut list: Vec<String> = match configured {
        Some(list) => list.to_vec(),
        None => DEFAULT_SECTIONS.iter().map(|id| id.to_string()).collect(),
    };
    list.retain(|existing| existing != id);
    if on {
        list.push(id.to_string());
    }
    list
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

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|id| id.to_string()).collect()
    }

    const RUNNING: &[&str] = &["clipboard", "audio"];

    #[test]
    fn shown_sections_follow_the_configured_order() {
        assert_eq!(
            shown_sections(Some(&ids(&["audio", "clipboard"])), RUNNING),
            ["audio", "clipboard"]
        );
        assert_eq!(
            shown_sections(Some(&ids(&["clipboard", "audio"])), RUNNING),
            ["clipboard", "audio"]
        );
    }

    #[test]
    fn unknown_ids_and_stopped_features_are_skipped() {
        assert_eq!(
            shown_sections(Some(&ids(&["timer", "audio"])), RUNNING),
            ["audio"]
        );
        assert_eq!(
            shown_sections(Some(&ids(&["clipboard", "audio"])), &["clipboard"]),
            ["clipboard"]
        );
        assert!(shown_sections(Some(&ids(&["audio"])), &[]).is_empty());
    }

    #[test]
    fn duplicates_show_once_at_their_first_place() {
        assert_eq!(
            shown_sections(Some(&ids(&["audio", "clipboard", "audio"])), RUNNING),
            ["audio", "clipboard"]
        );
    }

    #[test]
    fn an_absent_key_means_the_default_and_an_empty_list_means_nothing() {
        assert_eq!(shown_sections(None, RUNNING), ["audio"]);
        assert!(shown_sections(Some(&[]), RUNNING).is_empty());
        assert!(
            shown_sections(None, &["clipboard"]).is_empty(),
            "default feature stopped"
        );
    }

    #[test]
    fn toggling_appends_or_removes_and_keeps_other_ids() {
        assert_eq!(
            toggle_section(None, "clipboard", true),
            ids(&["audio", "clipboard"])
        );
        assert_eq!(toggle_section(None, "audio", false), Vec::<String>::new());
        let configured = ids(&["timer", "audio"]);
        assert_eq!(
            toggle_section(Some(&configured), "clipboard", true),
            ids(&["timer", "audio", "clipboard"])
        );
        assert_eq!(
            toggle_section(Some(&configured), "audio", false),
            ids(&["timer"])
        );
        assert_eq!(
            toggle_section(Some(&configured), "audio", true),
            ids(&["timer", "audio"]),
            "on twice: once"
        );
        let doubled = ids(&["audio", "audio"]);
        assert_eq!(
            toggle_section(Some(&doubled), "audio", false),
            Vec::<String>::new()
        );
    }

    #[test]
    fn sections_round_trip_through_the_config() {
        let mut settings = toolcrab_core::Settings::default();
        let read = |settings: &toolcrab_core::Settings| {
            settings.section::<IslandSettings>(ID).unwrap().sections
        };
        assert_eq!(read(&settings), None);
        settings.set_key(ID, "sections", ids(&["clipboard", "x"]));
        assert_eq!(read(&settings), Some(ids(&["clipboard", "x"])));
        settings.set_key(ID, "sections", Vec::<String>::new());
        assert_eq!(
            read(&settings),
            Some(Vec::new()),
            "empty is kept apart from absent"
        );
    }

    #[test]
    fn close_on_leave_defaults_on_with_one_second_and_clamps() {
        let mut settings = toolcrab_core::Settings::default();
        let read = |settings: &toolcrab_core::Settings| settings.section::<IslandSettings>(ID);
        let section = read(&settings).unwrap();
        assert!(section.close_on_leave);
        assert_eq!(section.close_delay(), std::time::Duration::from_secs(1));
        settings.set_key(ID, "close_delay_ms", 50);
        assert_eq!(read(&settings).unwrap().close_delay().as_millis(), 200);
        settings.set_key(ID, "close_delay_ms", 9000);
        assert_eq!(read(&settings).unwrap().close_delay().as_millis(), 5000);
        settings.set_key(ID, "close_on_leave", false);
        assert!(!read(&settings).unwrap().close_on_leave);
        settings.set_key(ID, "close_delay_ms", "fast");
        assert!(
            read(&settings).is_err(),
            "a wrong type: the app uses the defaults"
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
