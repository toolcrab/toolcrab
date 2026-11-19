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

/// The `[color]` section, or its defaults when it is broken.
pub fn color_settings(cx: &App) -> ColorSettings {
    settings::section(cx, ID)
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

/// `[color] formats` with `format` listed (`on`) or not.
pub fn formats_after(format: Format, on: bool, cx: &App) -> Vec<String> {
    let settings = color_settings(cx);
    // Start from what is shown, so unchecking a default format keeps the other defaults.
    let shown: Vec<String> = settings
        .formats()
        .iter()
        .map(|format| format.name().to_string())
        .collect();
    let configured = settings.formats.as_ref().map(|_| shown.as_slice());
    toggled(configured, &default_names(), format.name(), on)
}

/// Closes the popover and the island, so the loupe does not sample them.
pub fn close_panels(cx: &mut App) {
    if popover::is_open(cx) {
        popover::close(cx);
    }
    crate::island::collapse(cx);
}
