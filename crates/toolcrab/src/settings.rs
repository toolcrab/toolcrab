//! The app's settings at runtime: loaded once at start, kept in a GPUI global, saved on change.
//! A config file that fails to load is copied aside before anything is saved over it. A
//! feature's section that does not fit reads as its defaults and is logged once.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gpui::{App, Global};
use serde::de::DeserializeOwned;
use toolcrab_core::Settings;
use toolcrab_ui::host::read_section;

use crate::{language, theme};

/// Current settings plus where they are saved. `None` path: the config location is unknown,
/// or a file that failed to load could not be copied aside; changes apply but are not saved.
struct AppSettings {
    settings: Settings,
    path: Option<PathBuf>,
    /// The copy of a config file that failed to load, until the user has looked at it.
    broken_copy: Option<PathBuf>,
    /// Whether the settings at start came from the config file (or from none yet).
    loaded: bool,
    /// The problems last logged per broken section (see `unlogged`).
    logged: RefCell<Logged>,
}

/// Section id → the problem lines last logged for it.
type Logged = BTreeMap<String, Vec<String>>;

/// What starting from the config file at `path` gives.
#[derive(Debug, PartialEq)]
struct Startup {
    settings: Settings,
    /// Whether changes may be saved over `path`.
    save: bool,
    broken_copy: Option<PathBuf>,
    /// False when the file failed to load, so the settings are defaults the user never chose.
    loaded: bool,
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
                loaded: true,
            };
        }
        Err(error) => error,
    };
    // Only the outer context: the TOML error quotes the file's lines.
    log::error!("using default settings: {error}");
    let broken_copy = match toolcrab_core::keep_copy(path) {
        Ok(copy) => {
            log::warn!("the config file was copied to {}", copy.display());
            Some(copy)
        }
        Err(error) => {
            log::error!("settings will not be saved: {error:#}");
            None
        }
    };
    Startup {
        settings: Settings::default(),
        save: broken_copy.is_some(),
        broken_copy,
        loaded: false,
    }
}

impl Global for AppSettings {}

/// Makes the app data folder the owner's only (`toolcrab_core::restrict_to_owner`), loads the
/// config file, stores the settings as a global and applies the theme and the language.
/// Must run before the first window opens.
pub fn init(cx: &mut App) {
    let path = match toolcrab_platform::app_dirs() {
        Ok(dirs) => {
            // Before the socket and the features make anything in them.
            for dir in dirs.all() {
                if let Err(error) = toolcrab_platform::owner_only::make_owner_only(dir) {
                    log::warn!("cannot restrict {}: {error}", dir.display());
                }
            }
            Some(dirs.config.join("config.toml"))
        }
        Err(error) => {
            log::error!("settings will not be saved: {error:#}");
            None
        }
    };
    let Startup {
        mut settings,
        save,
        broken_copy,
        loaded,
    } = match &path {
        Some(path) => start(path),
        None => Startup {
            settings: Settings::default(),
            save: false,
            broken_copy: None,
            loaded: false,
        },
    };
    // Saved now only when a list gained an entry; a record change alone goes with the next save.
    if loaded
        && crate::settings_commands::offer_new_defaults(
            &mut settings,
            &toolcrab_platform::capabilities(),
        )
        && let Some(path) = path.as_ref().filter(|_| save)
        && let Err(error) = settings.save(path)
    {
        log::error!("cannot save settings: {error:#}");
    }
    language::init(&settings);
    cx.set_global(AppSettings {
        settings,
        path: path.filter(|_| save),
        broken_copy,
        loaded,
        logged: RefCell::default(),
    });
    theme::init(cx);
}

/// The copy kept of a config file that failed to load at start, until `forget_broken_copy`.
pub fn broken_copy(cx: &App) -> Option<PathBuf> {
    cx.global::<AppSettings>().broken_copy.clone()
}

/// Whether the settings at start were read from the config file, or there was none yet (a
/// fresh install); false when it failed to load or its location is unknown.
pub fn loaded_at_start(cx: &App) -> bool {
    cx.global::<AppSettings>().loaded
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

/// Section `[id]` as `T`; one that does not fit gives `T::default()`, logged once until its
/// problem changes.
pub fn section<T: DeserializeOwned + Default>(cx: &App, id: &str) -> T {
    let (value, problems) = read_section(get(cx), id);
    log_problems(cx, id, problems);
    value
}

/// Logs the problems of a section read with its defaults, once until they change.
pub fn log_problems(cx: &App, id: &str, problems: Vec<String>) {
    let lines = unlogged(
        &mut cx.global::<AppSettings>().logged.borrow_mut(),
        id,
        problems,
    );
    for line in lines {
        log::warn!("{}", without_value(&line));
    }
}

/// A section problem without the TOML error after its first ": ", which quotes the config's
/// text: "invalid `key` in the [id] section of the config; using its default".
fn without_value(line: &str) -> String {
    let Some((head, _)) = line.split_once(": ") else {
        return line.to_string();
    };
    match line.rfind("; ") {
        Some(at) if at > head.len() => format!("{head}{}", &line[at..]),
        _ => head.to_string(),
    }
}

/// The lines of `problems` to log for `[id]`: all of them when they differ from those logged
/// last for it, else none. A section read without problems is forgotten, so breaking it again
/// later is logged again.
fn unlogged(logged: &mut Logged, id: &str, problems: Vec<String>) -> Vec<String> {
    if problems.is_empty() {
        logged.remove(id);
        return problems;
    }
    if logged.get(id) == Some(&problems) {
        return Vec::new();
    }
    logged.insert(id.to_string(), problems.clone());
    problems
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
        theme::apply(cx);
    }
    if let Some(path) = path
        && let Err(error) = settings.save(&path)
    {
        log::error!("cannot save settings: {error:#}");
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use toolcrab_ui::host::read_section_by_key;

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
                broken_copy: None,
                loaded: true,
            },
            "a fresh install"
        );
        fs::write(&path, "theme = \"dark\"\n").unwrap();
        let startup = start(&path);
        assert_eq!(startup.settings.theme, ThemeMode::Dark);
        assert!(startup.save && startup.broken_copy.is_none() && startup.loaded);
        let empty = TempDir::new("app-settings-empty");
        fs::write(empty.join("config.toml"), "").unwrap();
        assert_eq!(start(&empty.join("config.toml")).broken_copy, None);
        assert_eq!(fs::read_dir(&*dir).unwrap().count(), 1, "only config.toml");
    }

    #[test]
    fn the_start_tells_a_loaded_a_fresh_and_a_failed_config_apart() {
        let dir = TempDir::new("app-settings-loaded");
        let path = dir.join("config.toml");
        assert!(start(&path).loaded, "fresh: no file yet");
        fs::write(&path, "[general]\nlaunch_at_login = false\n").unwrap();
        let loaded = start(&path);
        assert!(loaded.loaded);
        assert!(!crate::login_item::wanted(&loaded.settings));
        fs::write(&path, "[general]\nlaunch_at_login = flase\n").unwrap();
        let failed = start(&path);
        assert!(!failed.loaded, "a typo");
        assert!(
            crate::login_item::wanted(&failed.settings),
            "which is why a failed load must not reconcile"
        );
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
        assert!(!startup.loaded, "defaults the user never chose");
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

    #[derive(Debug, Default, PartialEq, serde::Deserialize)]
    #[serde(default)]
    struct Demo {
        on: bool,
        count: i64,
    }

    fn parsed(text: &str) -> Settings {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = TempDir::new(&format!("section-{}", NEXT.fetch_add(1, Ordering::Relaxed)));
        fs::write(dir.join("config.toml"), text).unwrap();
        Settings::load(&dir.join("config.toml")).unwrap()
    }

    /// What one draw reads and logs of `[demo]` in `config`.
    fn draw(config: &str, logged: &mut Logged) -> (Demo, Vec<String>) {
        let (value, problems) = read_section(&parsed(config), "demo");
        (value, unlogged(logged, "demo", problems))
    }

    #[test]
    fn a_broken_section_reads_as_its_defaults_and_is_logged_once_until_it_changes() {
        let mut logged = Logged::new();
        let broken = "[demo]
on = \"yes\"
count = 3
";
        let (value, lines) = draw(broken, &mut logged);
        assert_eq!(
            value,
            Demo::default(),
            "one bad key drops the whole section"
        );
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("[demo]") && lines[0].ends_with("using the [demo] defaults"));
        assert!(!lines[0].contains('\n'), "{}", lines[0]);
        for _ in 0..3 {
            assert_eq!(draw(broken, &mut logged), (Demo::default(), Vec::new()));
        }
        let (_, again) = draw(
            "[demo]
count = \"many\"
",
            &mut logged,
        );
        assert_eq!(again.len(), 1, "broken differently");
        assert_ne!(again, lines);
        assert!(
            draw(
                "[demo]
count = \"many\"
",
                &mut logged
            )
            .1
            .is_empty()
        );
        assert_eq!(
            draw(
                "[demo]
count = 4
",
                &mut logged
            ),
            (
                Demo {
                    on: false,
                    count: 4
                },
                Vec::new()
            ),
            "fixed"
        );
        assert_eq!(
            draw(broken, &mut logged).1,
            lines,
            "broken again after a fix"
        );
    }

    #[test]
    fn a_missing_or_good_section_logs_nothing_and_other_sections_are_apart() {
        let mut logged = Logged::new();
        assert_eq!(draw("", &mut logged), (Demo::default(), Vec::new()));
        assert_eq!(
            draw(
                "[demo]
on = true
",
                &mut logged
            ),
            (Demo { on: true, count: 0 }, Vec::new())
        );
        assert_eq!(
            draw(
                "demo = 3
",
                &mut logged
            )
            .1
            .len(),
            1,
            "not a table"
        );
        let other = unlogged(&mut logged, "other", vec!["bad".into()]);
        assert_eq!(other, ["bad"], "another section's problem is its own");
        assert!(
            draw(
                "demo = 3
",
                &mut logged
            )
            .1
            .is_empty()
        );
    }

    #[test]
    fn by_key_each_bad_key_takes_its_default_alone_and_logs_once() {
        let mut logged = Logged::new();
        let config = parsed(
            "[demo]
on = \"yes\"
count = 3
",
        );
        let (value, problems) = read_section_by_key::<Demo>(&config, "demo");
        assert_eq!(
            value,
            Demo {
                on: false,
                count: 3
            }
        );
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("`on`") && problems[0].ends_with("using its default"));
        assert_eq!(unlogged(&mut logged, "demo", problems.clone()), problems);
        assert!(unlogged(&mut logged, "demo", problems).is_empty());
        let config = parsed(
            "[demo]
on = \"yes\"
count = \"x\"
",
        );
        let (value, problems) = read_section_by_key::<Demo>(&config, "demo");
        assert_eq!(value, Demo::default());
        assert_eq!(problems.len(), 2, "one line per bad key");
        assert_eq!(unlogged(&mut logged, "demo", problems).len(), 2);
    }

    #[test]
    fn a_logged_problem_keeps_the_key_and_drops_the_value() {
        let config = parsed("[demo]\non = \"secret-yes\"\ncount = 987654\n");
        let (_, by_key) = read_section_by_key::<Demo>(&config, "demo");
        assert_eq!(
            by_key
                .iter()
                .map(|line| without_value(line))
                .collect::<Vec<_>>(),
            ["invalid `on` in the [demo] section of the config; using its default"]
        );
        let (_, whole) = read_section::<Demo>(&config, "demo");
        let line = without_value(&whole[0]);
        assert!(
            !line.contains("secret") && !line.contains("987654"),
            "{line}"
        );
        assert!(line.ends_with("; using the [demo] defaults"), "{line}");
        assert_eq!(without_value("no colon; at all"), "no colon; at all");
        assert_eq!(without_value("head: tail"), "head");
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
        assert!(!startup.loaded);
    }
}
