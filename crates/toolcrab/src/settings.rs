//! The app's settings at runtime: loaded once at start, kept in a GPUI global, saved on change.
//! A config file that fails to load is copied aside before anything is saved over it.

use std::path::{Path, PathBuf};

use gpui::{App, Global};
use toolcrab_core::Settings;

use crate::{language, theme};

/// Current settings plus where they are saved. `None` path: the config location is unknown,
/// or a file that failed to load could not be copied aside; changes apply but are not saved.
struct AppSettings {
    settings: Settings,
    path: Option<PathBuf>,
    /// The copy of a config file that failed to load, until the user has looked at it.
    broken_copy: Option<PathBuf>,
}

/// What starting from the config file at `path` gives.
#[derive(Debug, PartialEq)]
struct Startup {
    settings: Settings,
    /// Whether changes may be saved over `path`.
    save: bool,
    broken_copy: Option<PathBuf>,
}

/// Loads `path`; a file that fails to load gives the defaults and is first copied aside
/// (`toolcrab_core::keep_copy`), since the next save replaces it. Without a copy nothing is
/// saved over it.
fn start(path: &Path) -> Startup {
    let error = match Settings::load(path) {
        Ok(settings) => {
            return Startup {
                settings,
                save: true,
                broken_copy: None,
            };
        }
        Err(error) => error,
    };
    eprintln!("toolcrab: using default settings: {error:#}");
    let broken_copy = match toolcrab_core::keep_copy(path) {
        Ok(copy) => {
            eprintln!("toolcrab: the config file was copied to {}", copy.display());
            Some(copy)
        }
        Err(error) => {
            eprintln!("toolcrab: settings will not be saved: {error:#}");
            None
        }
    };
    Startup {
        settings: Settings::default(),
        save: broken_copy.is_some(),
        broken_copy,
    }
}

impl Global for AppSettings {}

/// Makes the app data folder the owner's only (`toolcrab_core::restrict_to_owner`), loads the
/// config file, stores the settings as a global and applies the theme and the language.
/// Must run before the first window opens.
pub fn init(cx: &mut App) {
    let path = match toolcrab_platform::app_data_dir() {
        Ok(dir) => {
            // Before the socket and the features make anything in it.
            if let Err(error) = toolcrab_core::restrict_to_owner(&dir) {
                eprintln!("toolcrab: cannot restrict {}: {error}", dir.display());
            }
            Some(dir.join("config.toml"))
        }
        Err(error) => {
            eprintln!("toolcrab: settings will not be saved: {error:#}");
            None
        }
    };
    let Startup {
        settings,
        save,
        broken_copy,
    } = match &path {
        Some(path) => start(path),
        None => Startup {
            settings: Settings::default(),
            save: false,
            broken_copy: None,
        },
    };
    theme::apply(settings.theme, cx);
    language::init(&settings);
    cx.set_global(AppSettings {
        settings,
        path: path.filter(|_| save),
        broken_copy,
    });
}

/// The copy kept of a config file that failed to load at start, until `forget_broken_copy`.
pub fn broken_copy(cx: &App) -> Option<PathBuf> {
    cx.global::<AppSettings>().broken_copy.clone()
}

/// The user has seen the copy: its attention item goes away (the copy stays on disk).
pub fn forget_broken_copy(cx: &mut App) {
    cx.global_mut::<AppSettings>().broken_copy = None;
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

#[cfg(test)]
mod tests {
    use std::fs;

    use toolcrab_core::ThemeMode;
    use toolcrab_core::testing::TempDir;

    use super::*;

    #[test]
    fn a_good_or_missing_file_loads_and_makes_no_copy() {
        let dir = TempDir::new("app-settings-good");
        let path = dir.join("config.toml");
        assert_eq!(
            start(&path),
            Startup {
                settings: Settings::default(),
                save: true,
                broken_copy: None
            }
        );
        fs::write(&path, "theme = \"dark\"\n").unwrap();
        let startup = start(&path);
        assert_eq!(startup.settings.theme, ThemeMode::Dark);
        assert!(startup.save && startup.broken_copy.is_none());
        let empty = TempDir::new("app-settings-empty");
        fs::write(empty.join("config.toml"), "").unwrap();
        assert_eq!(start(&empty.join("config.toml")).broken_copy, None);
        assert_eq!(fs::read_dir(&*dir).unwrap().count(), 1, "only config.toml");
    }

    #[test]
    fn a_broken_file_is_copied_before_the_defaults_are_saved_over_it() {
        let dir = TempDir::new("app-settings-broken");
        let path = dir.join("config.toml");
        let text = "theme = \"auto\"\n[clipboard.apps]\n\"com.1password.1password\" = \"never\"\n";
        fs::write(&path, text).unwrap();
        let startup = start(&path);
        assert_eq!(startup.settings, Settings::default());
        assert!(startup.save);
        let copy = startup.broken_copy.expect("a copy");
        assert_eq!(copy, dir.join("config.toml.broken"));
        // What the first automatic save (a popover tab switch) does next.
        startup.settings.save(&path).unwrap();
        assert_eq!(fs::read_to_string(&copy).unwrap(), text);
    }

    #[test]
    fn a_file_broken_again_keeps_both_copies_and_the_same_one_is_kept_once() {
        let dir = TempDir::new("app-settings-twice");
        let path = dir.join("config.toml");
        fs::write(&path, "theme = 1").unwrap();
        assert_eq!(
            start(&path).broken_copy,
            Some(dir.join("config.toml.broken"))
        );
        assert_eq!(
            start(&path).broken_copy,
            Some(dir.join("config.toml.broken")),
            "a relaunch without a save keeps one copy"
        );
        fs::write(&path, "theme = 2").unwrap();
        assert_eq!(
            start(&path).broken_copy,
            Some(dir.join("config.toml.broken.1"))
        );
        assert_eq!(
            fs::read_to_string(dir.join("config.toml.broken")).unwrap(),
            "theme = 1"
        );
    }

    #[test]
    fn a_file_that_cannot_be_copied_is_never_saved_over() {
        let dir = TempDir::new("app-settings-unreadable");
        let path = dir.join("config.toml");
        fs::create_dir(&path).unwrap();
        let startup = start(&path);
        assert_eq!(startup.settings, Settings::default());
        assert!(!startup.save);
        assert_eq!(startup.broken_copy, None);
    }
}
