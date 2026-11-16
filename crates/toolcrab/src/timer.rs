//! The timer's app side: its `[timer]` settings.

use gpui::{App, Global};
use toolcrab_timer::ui::TimerModel;
use toolcrab_timer::{ID, TimerSettings};

use crate::settings;

/// The timers as a GPUI entity, for the section and the quick strip.
pub struct TimerUi(pub gpui::Entity<TimerModel>);

impl Global for TimerUi {}

/// The `[timer]` section, or its defaults (with a message) when it is broken.
pub fn timer_settings(cx: &App) -> TimerSettings {
    settings::get(cx)
        .section::<TimerSettings>(ID)
        .unwrap_or_else(|error| {
            let message = format!("{error:#}")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            eprintln!("toolcrab: {message}; using timer defaults");
            TimerSettings::default()
        })
}

/// Gives the feature and the model the saved settings (at start and after every change).
pub fn apply(cx: &mut App) {
    let settings = timer_settings(cx);
    if let Some(ui) = cx.try_global::<TimerUi>() {
        let model = ui.0.clone();
        model.update(cx, |model, cx| model.set_settings(settings, cx));
    }
}

pub fn set_sound(on: bool, cx: &mut App) {
    settings::update(cx, |settings| settings.set_key(ID, "sound", on));
    apply(cx);
}

pub fn set_default_minutes(minutes: f64, cx: &mut App) {
    let minutes = minutes.round().clamp(1.0, 1440.0) as i64;
    settings::update(cx, |settings| {
        settings.set_key(ID, "default_minutes", minutes)
    });
    apply(cx);
}

/// The presets as the settings field shows them: "5, 10, 15, 25, 45".
pub fn presets_text(cx: &App) -> String {
    timer_settings(cx)
        .presets()
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Reads "5, 10, 25" (commas or spaces); words that are not whole minutes are skipped.
pub fn parse_presets(text: &str) -> Vec<i64> {
    text.split(|c: char| c == ',' || c.is_whitespace())
        .filter_map(|word| word.trim().parse::<i64>().ok())
        .collect()
}

pub fn set_presets(text: &str, cx: &mut App) {
    let presets = parse_presets(text);
    settings::update(cx, |settings| settings.set_key(ID, "presets", presets));
    apply(cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_text_reads_commas_and_spaces_and_skips_words() {
        assert_eq!(parse_presets("5, 10,15  25"), [5, 10, 15, 25]);
        assert_eq!(parse_presets("5m, x, 7"), [7]);
        assert!(parse_presets("").is_empty());
    }
}
