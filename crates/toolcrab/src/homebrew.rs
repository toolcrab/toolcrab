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

/// The `[homebrew]` section, or its defaults when it is broken.
pub fn homebrew_settings(cx: &App) -> HomebrewSettings {
    settings::section(cx, ID)
}

/// Gives the worker the saved interval (at start and after every change).
pub fn apply(cx: &mut App) {
    let interval = interval_from_hours(homebrew_settings(cx).check_every_hours);
    if let Some(ui) = cx.try_global::<HomebrewUi>() {
        ui.0.read(cx).handle().shared().set_interval(interval);
    }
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
