//! Maps the `ThemeMode` setting onto gpui-component's light / dark theme.

use gpui::{App, Subscription, Window, WindowAppearance};
use gpui_component::Theme;
use toolcrab_core::ThemeMode;

use crate::settings;

/// Switches every open window to `mode`. For `System`, uses the current macOS appearance.
pub fn apply(mode: ThemeMode, cx: &mut App) {
    // The app-wide appearance also colours the native title bar, so it matches the theme.
    let forced = match mode {
        ThemeMode::System => None,
        ThemeMode::Light => Some(WindowAppearance::Light),
        ThemeMode::Dark => Some(WindowAppearance::Dark),
    };
    cx.set_window_appearance(forced);
    Theme::change(forced.unwrap_or_else(|| cx.window_appearance()), None, cx);
}

/// Keeps the theme in step with macOS light / dark changes while the setting is `System`.
/// Every window calls this once and keeps the subscription.
pub fn follow_system(window: &mut Window) -> Subscription {
    window.observe_window_appearance(|window, cx| {
        if settings::get(cx).theme == ThemeMode::System {
            Theme::change(window.appearance(), None, cx);
        }
    })
}
