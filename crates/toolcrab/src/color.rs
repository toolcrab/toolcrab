//! The colour picker's app side: its `[color]` settings and the panels it closes before the
//! loupe shows.

use gpui::{App, Global};
use toolcrab_color::service::format::Format;
use toolcrab_color::service::settings::DEFAULT_FORMATS;
use toolcrab_color::ui::ColorModel;
use toolcrab_color::{ColorSettings, ID};
use toolcrab_core::choice::toggled;

use crate::{popover, settings};

/// The colour state as a GPUI entity, for the section and the quick strip.
pub struct ColorUi(pub gpui::Entity<ColorModel>);

impl Global for ColorUi {}

/// The `[color]` section, or its defaults (with a message) when it is broken.
pub fn color_settings(cx: &App) -> ColorSettings {
    settings::get(cx)
        .section::<ColorSettings>(ID)
        .unwrap_or_else(|error| {
            let message = format!("{error:#}")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            eprintln!("toolcrab: {message}; using colour defaults");
            ColorSettings::default()
        })
}

/// Gives the feature the saved settings (at start and after every change).
pub fn apply(cx: &mut App) {
    let settings = color_settings(cx);
    if let Some(ui) = cx.try_global::<ColorUi>() {
        ui.0.read(cx).handle().set_settings(settings);
    }
}

fn default_names() -> Vec<&'static str> {
    DEFAULT_FORMATS.iter().map(|format| format.name()).collect()
}

/// Whether the section lists `format` now.
pub fn shows_format(format: Format, cx: &App) -> bool {
    color_settings(cx).formats().contains(&format)
}

/// Lists or unlists `format`: writes `[color] formats` and applies it.
pub fn set_format(format: Format, on: bool, cx: &mut App) {
    let settings = color_settings(cx);
    // Start from what is shown, so unchecking a default format keeps the other defaults.
    let shown: Vec<String> = settings
        .formats()
        .iter()
        .map(|format| format.name().to_string())
        .collect();
    let configured = settings.formats.as_ref().map(|_| shown.as_slice());
    let list = toggled(configured, &default_names(), format.name(), on);
    settings::update(cx, |settings| settings.set_key(ID, "formats", list));
    apply(cx);
}

/// Writes one `[color]` switch and applies it.
pub fn set_bool(key: &str, value: bool, cx: &mut App) {
    settings::update(cx, |settings| settings.set_key(ID, key, value));
    apply(cx);
}

/// Writes `[color] history_limit` and applies it.
pub fn set_history_limit(limit: i64, cx: &mut App) {
    settings::update(cx, |settings| settings.set_key(ID, "history_limit", limit));
    apply(cx);
}

/// Writes `[color] copy_format` and applies it.
pub fn set_copy_format(format: Format, cx: &mut App) {
    settings::update(cx, |settings| {
        settings.set_key(ID, "copy_format", format.name())
    });
    apply(cx);
}

/// Closes the popover and the island, so the loupe does not sample them.
pub fn close_panels(cx: &mut App) {
    if popover::is_open(cx) {
        popover::close(cx);
    }
    crate::island::collapse(cx);
}
