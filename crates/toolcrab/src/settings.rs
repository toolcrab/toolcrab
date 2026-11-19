//! The app's settings at runtime: loaded once at start, kept in a GPUI global, saved on change.

use std::path::PathBuf;

use gpui::{App, Global};
use toolcrab_core::Settings;

use crate::{language, theme};

/// Current settings plus where they are saved. `None` path: the config location is unknown,
/// changes apply but are not saved.
struct AppSettings {
    settings: Settings,
    path: Option<PathBuf>,
}

impl Global for AppSettings {}

/// Loads the config file, stores the settings as a global and applies the theme and the
/// language.
/// Must run before the first window opens.
pub fn init(cx: &mut App) {
    let path = match toolcrab_platform::app_data_dir() {
        Ok(dir) => Some(dir.join("config.toml")),
        Err(error) => {
            eprintln!("toolcrab: settings will not be saved: {error:#}");
            None
        }
    };
    let settings = match &path {
        Some(path) => Settings::load(path).unwrap_or_else(|error| {
            // The broken file is left alone; it is replaced only when the user changes a setting.
            eprintln!("toolcrab: using default settings: {error:#}");
            Settings::default()
        }),
        None => Settings::default(),
    };
    theme::apply(settings.theme, cx);
    language::init(&settings);
    cx.set_global(AppSettings { settings, path });
}

/// Where the config file is (it may not exist yet); `None` when the location is unknown.
pub fn config_path(cx: &App) -> Option<PathBuf> {
    cx.global::<AppSettings>().path.clone()
}

/// The current settings.
pub fn get(cx: &App) -> &Settings {
    &cx.global::<AppSettings>().settings
}

/// Changes settings: runs `change`, applies the result and saves it to the config file.
pub fn update(cx: &mut App, change: impl FnOnce(&mut Settings)) {
    let app_settings = cx.global_mut::<AppSettings>();
    let theme_before = app_settings.settings.theme;
    change(&mut app_settings.settings);
    let settings = app_settings.settings.clone();
    let path = app_settings.path.clone();

    // Re-theming redraws every window, so only a theme change does it.
    if settings.theme != theme_before {
        theme::apply(settings.theme, cx);
    }
    if let Some(path) = path
        && let Err(error) = settings.save(&path)
    {
        eprintln!("toolcrab: cannot save settings: {error:#}");
    }
}
