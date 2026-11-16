//! The system monitor's app side: its `[monitor]` settings.

use gpui::{App, Global};
use toolcrab_monitor::ui::MonitorModel;
use toolcrab_monitor::{ID, MonitorSettings};

use crate::settings;

/// The monitor state as a GPUI entity, for the section and the quick strip.
pub struct MonitorUi(pub gpui::Entity<MonitorModel>);

impl Global for MonitorUi {}

/// The `[monitor]` section, or its defaults (with a message) when it is broken.
pub fn monitor_settings(cx: &App) -> MonitorSettings {
    settings::get(cx)
        .section::<MonitorSettings>(ID)
        .unwrap_or_else(|error| {
            let message = format!("{error:#}")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            eprintln!("toolcrab: {message}; using monitor defaults");
            MonitorSettings::default()
        })
}

/// Gives the feature the saved settings (at start and after every change).
pub fn apply(cx: &mut App) {
    let settings = monitor_settings(cx);
    if let Some(ui) = cx.try_global::<MonitorUi>() {
        ui.0.read(cx).handle().apply(&settings);
    }
}

/// Saves `[monitor] models` and applies it.
pub fn set_models(on: bool, cx: &mut App) {
    settings::update(cx, |settings| settings.set_key(ID, "models", on));
    apply(cx);
}
