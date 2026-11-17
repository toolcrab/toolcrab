//! The Homebrew feature's app side: its `[homebrew]` settings.

use gpui::{App, Global};
use toolcrab_homebrew::service::interval_from_hours;
use toolcrab_homebrew::ui::HomebrewModel;
use toolcrab_homebrew::{HomebrewSettings, ID};

use crate::settings;

/// The Homebrew state as a GPUI entity, for the section, the sidebar badge and the attention
/// indicator.
pub struct HomebrewUi(pub gpui::Entity<HomebrewModel>);

impl Global for HomebrewUi {}

/// The `[homebrew]` section, or its defaults (with a message) when it is broken.
pub fn homebrew_settings(cx: &App) -> HomebrewSettings {
    settings::get(cx)
        .section::<HomebrewSettings>(ID)
        .unwrap_or_else(|error| {
            let message = format!("{error:#}")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            eprintln!("toolcrab: {message}; using homebrew defaults");
            HomebrewSettings::default()
        })
}

/// Gives the worker the saved interval (at start and after every change).
pub fn apply(cx: &mut App) {
    let interval = interval_from_hours(homebrew_settings(cx).check_every_hours);
    if let Some(ui) = cx.try_global::<HomebrewUi>() {
        ui.0.read(cx).handle().shared().set_interval(interval);
    }
}

/// Saves `[homebrew] check_every_hours` and applies it.
pub fn set_check_hours(hours: u32, cx: &mut App) {
    settings::update(cx, |settings| {
        settings.set_key(ID, "check_every_hours", i64::from(hours))
    });
    apply(cx);
}

/// Saves `[homebrew] attention`; the indicator reads it at its next draw.
pub fn set_attention(on: bool, cx: &mut App) {
    settings::update(cx, |settings| settings.set_key(ID, "attention", on));
    cx.refresh_windows();
}

/// The top-level packages with an update (dependencies left out), while the feature runs;
/// `None` when it is off.
pub fn upgradable(cx: &App) -> Option<usize> {
    if !cx.global::<crate::Features>().0.is_running(ID) {
        return None;
    }
    let ui = cx.try_global::<HomebrewUi>()?;
    Some(
        ui.0.read(cx)
            .handle()
            .shared()
            .state()
            .upgradable_top_level(),
    )
}
