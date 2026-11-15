//! Runs the island window while the island feature runs, and gives it the sections of the
//! other running features (the island crate knows none of them).

use std::rc::Rc;

use gpui::{App, Global};
use toolcrab_core::Settings;
use toolcrab_island::ui::{BuildSections, Island};
use toolcrab_island::{ID, IslandSettings, default_enabled};

use crate::{Features, popover, settings};

/// The open island window, if the feature runs.
struct IslandUi(Option<Island>);

impl Global for IslandUi {}

/// Whether feature `id` should run: as the config says; the island, when the config does not
/// say, only on a screen with a notch.
pub fn feature_enabled(settings: &Settings, id: &str, has_notch: bool) -> bool {
    if id == ID {
        return settings
            .features
            .get(id)
            .copied()
            .unwrap_or_else(|| default_enabled(has_notch));
    }
    settings.feature_enabled(id)
}

/// True when the primary screen has a notch now. Main thread only.
pub fn has_notch() -> bool {
    toolcrab_platform::top_of_screen().is_some_and(|top| top.notch.is_some())
}

/// The `[island]` section, or its defaults (with a message) when it is broken.
pub fn island_settings(cx: &App) -> IslandSettings {
    settings::get(cx)
        .section::<IslandSettings>(ID)
        .unwrap_or_else(|error| {
            let message = format!("{error:#}")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            eprintln!("toolcrab: {message}; using island defaults");
            IslandSettings::default()
        })
}

/// Opens or closes the island window to match whether the feature runs.
pub fn sync(cx: &mut App) {
    let running = cx.global::<Features>().0.is_running(ID);
    let open = cx.try_global::<IslandUi>().is_some_and(|ui| ui.0.is_some());
    match (running, open) {
        (true, false) => {
            let build: BuildSections = Rc::new(|close, window, cx| {
                let ids = popover::running_section_ids(cx);
                popover::build_sections(&ids, close, window, cx)
            });
            let open_on_hover = island_settings(cx).open_on_hover;
            match Island::open(build, open_on_hover, cx) {
                Ok(island) => cx.set_global(IslandUi(Some(island))),
                Err(error) => eprintln!("toolcrab: cannot open the island: {error:#}"),
            }
        }
        (false, true) => {
            if let Some(island) = cx.global_mut::<IslandUi>().0.take() {
                island.close(cx);
            }
        }
        _ => {}
    }
}

/// The island hotkey was pressed.
pub fn hotkey(cx: &mut App) {
    if let Some(island) = cx.try_global::<IslandUi>().and_then(|ui| ui.0.as_ref()) {
        let island = island.clone();
        island.hotkey(cx);
    }
}

/// Saves `[island] open_on_hover` (keeping the section's other keys) and applies it.
pub fn set_open_on_hover(on: bool, cx: &mut App) {
    settings::update(cx, |settings| settings.set_key(ID, "open_on_hover", on));
    if let Some(island) = cx.try_global::<IslandUi>().and_then(|ui| ui.0.as_ref()) {
        let island = island.clone();
        island.set_open_on_hover(on, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_island_defaults_to_the_notch_and_the_config_wins() {
        let mut settings = Settings::default();
        assert!(feature_enabled(&settings, ID, true));
        assert!(!feature_enabled(&settings, ID, false));
        settings.features.insert(ID.into(), true);
        assert!(
            feature_enabled(&settings, ID, false),
            "turned on without a notch"
        );
        settings.features.insert(ID.into(), false);
        assert!(
            !feature_enabled(&settings, ID, true),
            "turned off with a notch"
        );
    }

    #[test]
    fn other_features_keep_their_default_on() {
        let mut settings = Settings::default();
        assert!(feature_enabled(&settings, "clipboard", false));
        settings.features.insert("audio".into(), false);
        assert!(!feature_enabled(&settings, "audio", true));
    }
}
