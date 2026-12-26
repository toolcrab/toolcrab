//! The app's settings at runtime: loaded once at start, kept in a GPUI global, saved on change.
//! Nothing is written until `finish_start`, once this process is the single instance. A config
//! file that fails to load is then copied aside before anything is saved over it, and one whose
//! content a migration changed is copied before the migrated file is saved; a file the steps only
//! stamp with `config_version` is not written until the next save. A value that does not fit
//! reads as its default alone and is logged once.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gpui::{App, Global};
use serde::de::DeserializeOwned;
use toolcrab_core::{Loaded, Settings, Step};
use toolcrab_ui::host::read_section;

use crate::{backdrop, config_migrations, language, theme};

/// Current settings plus where they are saved. `None` path: not before `finish_start`, or the
/// config location is unknown, or saving is held (`held`); changes apply but are not saved.
struct AppSettings {
    settings: Settings,
    path: Option<PathBuf>,
    /// Where the config file is from `init` on, whether or not changes are saved there.
    location: Option<PathBuf>,
    /// The writes `finish_start` still has to make, with the config file's location; kept
    /// after a migration whose copy could not be made, for `save_again`.
    start: Option<(PathBuf, Plan)>,
    /// The copy of a config file that failed to load, until the user has looked at it.
    broken_copy: Option<PathBuf>,
    /// The copy of the config file as it was before a migration changed it, until the user
    /// has looked at it.
    migrated_copy: Option<PathBuf>,
    /// Whether the settings at start came from the config file (or from none yet).
    loaded: bool,
    /// Whether the last write of the config file, or the copy a migration needs before it,
    /// failed: changes apply for this session only.
    failed: bool,
    /// Saving waits for the user's word (`save_again`) since the start.
    held: Option<Hold>,
    /// The user's last word to save found that no copy of the held file could be made, so
    /// nothing was written (`not_copied`).
    not_copied: bool,
    /// The problems last logged per broken section (see `unlogged`).
    logged: RefCell<Logged>,
}

/// Section id → the problem lines last logged for it.
type Logged = BTreeMap<String, Vec<String>>;

/// What starting from the config file has still to write; the load half decides, `commit` writes.
#[derive(Debug, PartialEq)]
struct Plan {
    /// False when the file failed to load, so the settings are defaults the user never chose.
    loaded: bool,
    /// The file has values that do not fit: a copy is kept before it is saved over.
    problems: bool,
    /// `Some(version found)` when a step changed the content: copy, then save.
    migrated_from: Option<u32>,
    /// The file needs one save with no copy and no notice (an invalid version dropped, new
    /// defaults).
    dirty: bool,
    /// There was no file yet: a fresh install, which takes `features::fresh_defaults`.
    fresh: bool,
}

/// Why the config file at start is not saved over until the user says so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// It failed to load: the defaults are in use.
    Unreadable,
    /// Some values do not fit and no copy of it could be kept.
    Unfit,
}

/// A held start: why, and whether a copy of the file is kept already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Hold {
    held: Held,
    copied: bool,
}

/// What `commit` did.
#[derive(Debug, PartialEq)]
struct Committed {
    /// Whether changes may be saved over the file.
    save: bool,
    /// Set when saving waits for the user (`save` is false then).
    held: Option<Hold>,
    broken_copy: Option<PathBuf>,
    /// The copy kept of the file as it was before a migration changed it.
    migrated_copy: Option<PathBuf>,
    /// Whether a save it made, or the copy a migration needs before one, failed.
    failed: bool,
}

/// Reads `path` with the migration `steps` in memory and writes nothing. A file that fails to
/// load gives the fresh defaults.
fn load_start(path: &Path, steps: &[Step]) -> (Settings, Plan) {
    let fresh = !path.exists();
    match Settings::load_with(path, steps) {
        Ok(Loaded {
            settings,
            problems,
            migrated_from,
            version_dropped,
            ..
        }) => {
            for problem in &problems {
                log::warn!("{problem}");
            }
            let plan = Plan {
                loaded: true,
                problems: !problems.is_empty(),
                migrated_from,
                dirty: version_dropped,
                fresh,
            };
            (settings, plan)
        }
        Err(error) => {
            // Only the outer context: the TOML error quotes the file's lines.
            log::error!("using default settings: {error}");
            let plan = Plan {
                loaded: false,
                problems: false,
                migrated_from: None,
                dirty: false,
                fresh: false,
            };
            (Settings::fresh(steps), plan)
        }
    }
}

/// Makes the writes of `plan`: a file that failed to load is copied aside (`toolcrab_core::
/// keep_copy`) and not saved over until the user says so (`Held::Unreadable`), even with the
/// copy. A file with problems is copied the same way, with no notice, and its readable values
/// are used; without that copy it is held (`Held::Unfit`). A migrated file is copied to
/// `<path>.v<version found>` and then saved; without that copy the migrated settings stay in
/// memory only and the start counts as a failed write. Otherwise a `dirty` file is saved once,
/// and a file the steps only stamped is not written. At most one save.
fn commit(path: &Path, settings: &Settings, plan: &Plan) -> Committed {
    if !plan.loaded {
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
        let held = Hold {
            held: Held::Unreadable,
            copied: broken_copy.is_some(),
        };
        return Committed::held(held, broken_copy);
    }
    if plan.problems {
        // The next save writes the file again without the hand-written text.
        match toolcrab_core::keep_copy(path) {
            Ok(copy) => log::warn!(
                "the config file has values that do not fit; it was copied to {}",
                copy.display()
            ),
            Err(error) => {
                log::error!("settings will not be saved: cannot copy the config file: {error:#}");
                let held = Hold {
                    held: Held::Unfit,
                    copied: false,
                };
                return Committed::held(held, None);
            }
        }
    }
    let (save, migrated_copy, failed) = match plan.migrated_from {
        Some(from) => migrate_file(path, settings, from),
        None => (true, None, plan.dirty && !save_logged(settings, path)),
    };
    Committed {
        save,
        held: None,
        broken_copy: None,
        migrated_copy,
        failed,
    }
}

impl Committed {
    fn held(hold: Hold, broken_copy: Option<PathBuf>) -> Self {
        Committed {
            save: false,
            held: Some(hold),
            broken_copy,
            migrated_copy: None,
            failed: false,
        }
    }
}

/// What a held start needs before the file at `path` may be saved over: a copy, unless one is
/// kept already or there is no file any more. Gives the copy made; an error leaves it held.
fn copy_before_release(path: &Path, hold: Hold) -> anyhow::Result<Option<PathBuf>> {
    if hold.copied || !path.exists() {
        return Ok(None);
    }
    toolcrab_core::keep_copy(path).map(Some)
}

/// Saves `settings` to `path`, logging a failure; gives whether it worked.
fn save_logged(settings: &Settings, path: &Path) -> bool {
    let result = settings.save(path);
    if let Err(error) = &result {
        log::error!("cannot save settings: {error:#}");
    }
    result.is_ok()
}

/// Keeps the original file as `<path>.v<from>`, then saves the migrated `settings`. Gives
/// whether later changes may be saved, the copy, and whether a write failed (the copy or the
/// save).
fn migrate_file(path: &Path, settings: &Settings, from: u32) -> (bool, Option<PathBuf>, bool) {
    let copy = match toolcrab_core::keep_copy_as(path, &format!("v{from}")) {
        Ok(copy) => copy,
        Err(error) => {
            log::error!("settings will not be saved: {error:#}");
            return (false, None, true);
        }
    };
    log::info!(
        "the config file was migrated from version {from}; the old one was copied to {}",
        copy.display()
    );
    let failed = !save_logged(settings, path);
    (true, Some(copy), failed)
}

impl Global for AppSettings {}

/// Makes the app data folder the owner's only (`toolcrab_core::restrict_to_owner`), loads the
/// config file, stores the settings as a global and applies the theme and the language. Writes
/// no settings (only a missing themes folder is made): `finish_start` does, once this process
/// is the single instance.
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
    let (mut settings, mut plan) = match &path {
        Some(path) => load_start(path, config_migrations::STEPS),
        None => (
            Settings::fresh(config_migrations::STEPS),
            Plan {
                loaded: false,
                problems: false,
                migrated_from: None,
                dirty: false,
                fresh: false,
            },
        ),
    };
    if plan.fresh {
        crate::features::fresh_defaults(&mut settings);
    }
    let loaded = path.is_some() && plan.loaded;
    // A record change alone goes with the next save.
    if loaded
        && crate::settings_commands::offer_new_defaults(
            &mut settings,
            &toolcrab_platform::capabilities(),
        )
    {
        plan.dirty = true;
    }
    language::init(&settings);
    backdrop::init(cx);
    store(cx, settings, path, plan, loaded);
    theme::watch(cx);
}

/// Stores the settings loaded from `path` (the config file's place, if known) and applies the
/// theme; nothing is saved until `finish_start`.
fn store(cx: &mut App, settings: Settings, path: Option<PathBuf>, plan: Plan, loaded: bool) {
    cx.set_global(AppSettings {
        settings,
        path: None,
        location: path.clone(),
        start: path.map(|path| (path, plan)),
        broken_copy: None,
        migrated_copy: None,
        loaded,
        failed: false,
        held: None,
        not_copied: false,
        logged: RefCell::default(),
    });
    theme::init(cx);
}

/// Makes the writes `init` held back (see `commit`) and lets later changes save. Call it once
/// this process is the single instance, before the features start.
pub fn finish_start(cx: &mut App) {
    let app_settings = cx.global_mut::<AppSettings>();
    let Some((path, plan)) = app_settings.start.take() else {
        return;
    };
    let committed = commit(&path, &app_settings.settings, &plan);
    if !committed.save && committed.held.is_none() {
        app_settings.start = Some((path.clone(), plan));
    }
    app_settings.path = committed.save.then_some(path);
    app_settings.broken_copy = committed.broken_copy;
    app_settings.migrated_copy = committed.migrated_copy;
    app_settings.failed = committed.failed;
    app_settings.held = committed.held;
}

/// Why saving is held since the start, until the user says to save (`save_again`).
pub fn held(cx: &App) -> Option<Held> {
    cx.global::<AppSettings>().held.map(|hold| hold.held)
}

/// The config file a held start could not copy when the user said to save (`save_again`): still
/// held, nothing written; `None` once a copy is made, or before the user tried.
pub fn not_copied(cx: &App) -> Option<PathBuf> {
    let app_settings = cx.global::<AppSettings>();
    app_settings
        .held
        .filter(|_| app_settings.not_copied)
        .and(app_settings.location.clone())
}

/// The copy kept of a config file that failed to load at start, until `forget_broken_copy`.
pub fn broken_copy(cx: &App) -> Option<PathBuf> {
    cx.global::<AppSettings>().broken_copy.clone()
}

/// The copy kept of a config file that a migration changed at start, until
/// `forget_migrated_copy`.
pub fn migrated_copy(cx: &App) -> Option<PathBuf> {
    cx.global::<AppSettings>().migrated_copy.clone()
}

/// Whether the settings at start were read from the config file, or there was none yet (a
/// fresh install); false when it failed to load or its location is unknown.
pub fn loaded_at_start(cx: &App) -> bool {
    cx.global::<AppSettings>().loaded
}

/// Whether the config file failed to load at start and saving is still held for it: the user
/// has neither started fresh nor fixed the file and restarted.
pub fn config_unread(cx: &App) -> bool {
    held(cx) == Some(Held::Unreadable)
}

/// The user has seen the copy: its attention item goes away (the copy stays on disk).
pub fn forget_broken_copy(cx: &mut App) {
    cx.global_mut::<AppSettings>().broken_copy = None;
}

/// The user has seen the copy: its attention item goes away (the copy stays on disk).
pub fn forget_migrated_copy(cx: &mut App) {
    cx.global_mut::<AppSettings>().migrated_copy = None;
}

/// Where the config file is (it may not exist yet); `None` when the location is unknown.
pub fn config_path(cx: &App) -> Option<PathBuf> {
    cx.global::<AppSettings>().location.clone()
}

/// Whether the settings are stored, so `get` may be called.
pub fn ready(cx: &App) -> bool {
    cx.has_global::<AppSettings>()
}

/// The current settings.
pub fn get(cx: &App) -> &Settings {
    &cx.global::<AppSettings>().settings
}

/// Section `[id]` as `T`; a key that does not fit takes its default alone, logged once until
/// the problem changes.
pub fn section<T: DeserializeOwned + Default>(cx: &App, id: &str) -> T {
    let (value, problems) = read_section(get(cx), id);
    log_problems(cx, id, problems);
    value
}

/// Logs a section's problems once until they change.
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
    if let Some(path) = path {
        write(cx, &settings, &path);
    }
}

/// Writes `settings` to `path` and keeps whether that failed (`saved`).
fn write(cx: &mut App, settings: &Settings, path: &Path) -> bool {
    let written = save_logged(settings, path);
    cx.global_mut::<AppSettings>().failed = !written;
    written
}

/// Whether changes reach the config file: saving is on and its last write did not fail. False
/// means the settings apply for this session only.
pub fn saved(cx: &App) -> bool {
    let app_settings = cx.global::<AppSettings>();
    app_settings.path.is_some() && !app_settings.failed
}

/// Whether the last write of the config file failed, until one succeeds.
pub fn write_failed(cx: &App) -> bool {
    cx.global::<AppSettings>().failed
}

/// Writes the current settings again where they are saved (the user's "Try again", "Start
/// fresh" or "Copy and save"); gives whether that worked. A held start is let go first, once
/// the file is copied (`copy_before_release`); otherwise nothing is written and it stays held
/// (`not_copied`). Letting go of a file that failed to load first fills in the values that
/// apply in place of defaults the user never chose (`features::fill_unchosen`). A migration
/// whose copy could not be made at start is tried again, copy first.
pub fn save_again(cx: &mut App) -> bool {
    let app_settings = cx.global::<AppSettings>();
    if app_settings.failed && app_settings.start.is_some() {
        finish_start(cx);
        return saved(cx);
    }
    let app_settings = cx.global_mut::<AppSettings>();
    if let (Some(hold), Some(location)) = (app_settings.held, app_settings.location.clone()) {
        match copy_before_release(&location, hold) {
            Ok(copy) => {
                if let Some(copy) = copy {
                    log::warn!("the config file was copied to {}", copy.display());
                    if hold.held == Held::Unreadable {
                        app_settings.broken_copy = Some(copy);
                    }
                }
                if hold.held == Held::Unreadable {
                    crate::features::fill_unchosen(&mut app_settings.settings);
                }
                app_settings.held = None;
                app_settings.not_copied = false;
                app_settings.path = Some(location);
            }
            Err(error) => {
                log::error!("settings are still not saved: {error:#}");
                app_settings.not_copied = true;
                return false;
            }
        }
    }
    let Some(path) = app_settings.path.clone() else {
        return false;
    };
    let settings = app_settings.settings.clone();
    write(cx, &settings, &path)
}

/// What both halves of the start give.
#[cfg(test)]
#[derive(Debug, PartialEq)]
struct Startup {
    settings: Settings,
    save: bool,
    held: Option<Hold>,
    broken_copy: Option<PathBuf>,
    migrated_copy: Option<PathBuf>,
    loaded: bool,
    fresh: bool,
}

#[cfg(test)]
fn start_with(path: &Path, steps: &[Step]) -> Startup {
    let (settings, plan) = load_start(path, steps);
    let committed = commit(path, &settings, &plan);
    Startup {
        settings,
        save: committed.save,
        held: committed.held,
        broken_copy: committed.broken_copy,
        migrated_copy: committed.migrated_copy,
        loaded: plan.loaded,
        fresh: plan.fresh,
    }
}

#[cfg(test)]
fn start(path: &Path) -> Startup {
    start_with(path, config_migrations::STEPS)
}

/// Stores `settings` as the app's, with no config file: changes are never saved. Needs
/// `gpui_component::init`.
#[cfg(test)]
pub(crate) fn store_for_test(cx: &mut App, settings: Settings) {
    store_at_for_test(cx, settings, None);
}

/// `store_for_test` with changes saved to the config file `path`, when there is one.
#[cfg(test)]
pub(crate) fn store_at_for_test(cx: &mut App, settings: Settings, path: Option<PathBuf>) {
    let plan = Plan {
        loaded: true,
        problems: false,
        migrated_from: None,
        dirty: false,
        fresh: false,
    };
    store(cx, settings, path, plan, true);
    finish_start(cx);
}

#[cfg(test)]
mod released;

#[cfg(test)]
mod tests {
    use std::fs;

    use toolcrab_core::ThemeMode;
    use toolcrab_core::testing::TempDir;

    use super::*;

    #[test]
    fn a_start_save_that_fails_is_kept_and_saving_stays_on() {
        let dir = TempDir::new("app-settings-start-write");
        fs::write(dir.join("not-a-folder"), "").unwrap();
        let path = dir.join("not-a-folder").join("config.toml");
        let settings = Settings::fresh(config_migrations::STEPS);
        let plan = |dirty| Plan {
            loaded: true,
            problems: false,
            migrated_from: None,
            dirty,
            fresh: false,
        };
        let committed = commit(&path, &settings, &plan(true));
        assert!(committed.save && committed.failed, "{committed:?}");
        assert!(
            !commit(&path, &settings, &plan(false)).failed,
            "nothing to write: nothing failed"
        );
        let good = dir.join("config.toml");
        assert!(!commit(&good, &settings, &plan(true)).failed);
        assert!(good.exists());
    }

    #[test]
    fn a_good_or_missing_file_loads_and_makes_no_copy() {
        let dir = TempDir::new("app-settings-good");
        let path = dir.join("config.toml");
        assert_eq!(
            start(&path),
            Startup {
                settings: Settings::fresh(config_migrations::STEPS),
                save: true,
                held: None,
                broken_copy: None,
                migrated_copy: None,
                loaded: true,
                fresh: true,
            },
            "a fresh install"
        );
        fs::write(&path, "theme = \"dark\"\n").unwrap();
        let startup = start(&path);
        assert_eq!(startup.settings.theme, ThemeMode::Dark);
        assert!(startup.save && startup.broken_copy.is_none() && startup.loaded);
        assert!(!startup.fresh, "a file the user has: not a fresh install");
        let empty = TempDir::new("app-settings-empty");
        fs::write(empty.join("config.toml"), "").unwrap();
        let emptied = start(&empty.join("config.toml"));
        assert_eq!(emptied.broken_copy, None);
        assert!(!emptied.fresh, "an empty file is the user's too");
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
    fn a_broken_file_is_copied_and_held_until_the_user_starts_fresh() {
        let dir = TempDir::new("app-settings-broken");
        let path = dir.join("config.toml");
        let text = "theme = \"auto\n[clipboard.apps]\n\"com.1password.1password\" = \"never\"\n";
        fs::write(&path, text).unwrap();
        let startup = start(&path);
        assert_eq!(startup.settings, Settings::fresh(config_migrations::STEPS));
        assert!(
            !startup.save,
            "no incidental save writes the defaults over it"
        );
        let hold = Hold {
            held: Held::Unreadable,
            copied: true,
        };
        assert_eq!(startup.held, Some(hold));
        assert!(!startup.loaded, "defaults the user never chose");
        let copy = startup.broken_copy.expect("a copy");
        assert_eq!(copy, dir.join("config.toml.broken"));
        assert_eq!(fs::read_to_string(&path).unwrap(), text, "left as it was");
        assert_eq!(
            copy_before_release(&path, hold).unwrap(),
            None,
            "Start fresh needs no second copy"
        );
        assert_eq!(fs::read_to_string(&copy).unwrap(), text);
    }

    #[test]
    fn a_held_file_without_a_copy_is_copied_before_it_is_let_go() {
        let dir = TempDir::new("app-settings-release");
        let path = dir.join("config.toml");
        let uncopied = |held| Hold {
            held,
            copied: false,
        };
        assert_eq!(
            copy_before_release(&path, uncopied(Held::Unreadable)).unwrap(),
            None,
            "the file is gone: nothing to lose"
        );
        fs::write(&path, "theme = \"1").unwrap();
        let copy = copy_before_release(&path, uncopied(Held::Unfit))
            .unwrap()
            .expect("a copy first");
        assert_eq!(fs::read_to_string(copy).unwrap(), "theme = \"1");
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(
            copy_before_release(&path, uncopied(Held::Unreadable)).is_err(),
            "still no copy: still held"
        );
    }

    #[test]
    fn a_file_broken_again_keeps_both_copies_and_the_same_one_is_kept_once() {
        let dir = TempDir::new("app-settings-twice");
        let path = dir.join("config.toml");
        fs::write(&path, "theme = \"1").unwrap();
        assert_eq!(
            start(&path).broken_copy,
            Some(dir.join("config.toml.broken"))
        );
        assert_eq!(
            start(&path).broken_copy,
            Some(dir.join("config.toml.broken")),
            "a relaunch without a save keeps one copy"
        );
        fs::write(&path, "theme = \"2").unwrap();
        assert_eq!(
            start(&path).broken_copy,
            Some(dir.join("config.toml.broken.1"))
        );
        assert_eq!(
            fs::read_to_string(dir.join("config.toml.broken")).unwrap(),
            "theme = \"1"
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
    fn a_broken_key_reads_as_its_default_and_is_logged_once_until_it_changes() {
        let mut logged = Logged::new();
        let broken = "[demo]
on = \"yes\"
count = 3
";
        let (value, lines) = draw(broken, &mut logged);
        assert_eq!(
            value,
            Demo {
                on: false,
                count: 3
            },
            "one bad key drops that key alone"
        );
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("[demo]") && lines[0].ends_with("using its default"));
        assert!(!lines[0].contains('\n'), "{}", lines[0]);
        for _ in 0..3 {
            assert_eq!(
                draw(broken, &mut logged),
                (
                    Demo {
                        on: false,
                        count: 3
                    },
                    Vec::new()
                )
            );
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
        let (value, problems) = read_section::<Demo>(&config, "demo");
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
        let (value, problems) = read_section::<Demo>(&config, "demo");
        assert_eq!(value, Demo::default());
        assert_eq!(problems.len(), 2, "one line per bad key");
        assert_eq!(unlogged(&mut logged, "demo", problems).len(), 2);
    }

    #[test]
    fn a_logged_problem_keeps_the_key_and_drops_the_value() {
        let config = parsed("[demo]\non = \"secret-yes\"\ncount = 987654\n");
        let (_, by_key) = read_section::<Demo>(&config, "demo");
        assert_eq!(
            by_key
                .iter()
                .map(|line| without_value(line))
                .collect::<Vec<_>>(),
            ["invalid `on` in the [demo] section of the config; using its default"]
        );
        assert!(
            !without_value(&by_key[0]).contains("secret"),
            "{}",
            without_value(&by_key[0])
        );
        assert_eq!(without_value("no colon; at all"), "no colon; at all");
        assert_eq!(without_value("head: tail"), "head");
    }

    #[test]
    fn a_file_that_cannot_be_copied_is_never_saved_over() {
        let dir = TempDir::new("app-settings-unreadable");
        let path = dir.join("config.toml");
        fs::create_dir(&path).unwrap();
        let startup = start(&path);
        assert_eq!(startup.settings, Settings::fresh(config_migrations::STEPS));
        assert!(!startup.save);
        assert_eq!(
            startup.held,
            Some(Hold {
                held: Held::Unreadable,
                copied: false
            })
        );
        assert_eq!(startup.broken_copy, None);
        assert!(!startup.loaded);
    }

    const RENAME_OLD: &[Step] = &[|table| toolcrab_core::rename_key(table, "demo", "old", "count")];

    const OLD_FILE: &str = "theme = \"dark\"\n\n[demo]\nold = 4\n";

    #[test]
    fn a_migrated_file_is_copied_then_saved_and_a_second_start_changes_nothing() {
        let dir = TempDir::new("app-settings-migrated");
        let path = dir.join("config.toml");
        fs::write(&path, OLD_FILE).unwrap();
        let startup = start_with(&path, RENAME_OLD);
        assert!(startup.save && startup.loaded && startup.broken_copy.is_none());
        let copy = dir.join("config.toml.v0");
        assert_eq!(startup.migrated_copy, Some(copy.clone()));
        assert_eq!(fs::read_to_string(&copy).unwrap(), OLD_FILE);
        let saved = fs::read_to_string(&path).unwrap();
        assert!(saved.contains("config_version = 1"), "{saved}");
        assert!(
            saved.contains("count = 4") && !saved.contains("old"),
            "{saved}"
        );
        assert_eq!(startup.settings.section::<Demo>("demo").unwrap().count, 4);

        let again = start_with(&path, RENAME_OLD);
        assert_eq!(again.migrated_copy, None);
        assert!(again.save && again.loaded);
        assert_eq!(fs::read_to_string(&path).unwrap(), saved);
        assert_eq!(fs::read_dir(&*dir).unwrap().count(), 2, "one copy only");
    }

    #[test]
    fn a_newer_file_is_not_touched_or_copied() {
        let dir = TempDir::new("app-settings-newer");
        let path = dir.join("config.toml");
        let text = "config_version = 5\n\n[demo]\nold = 4\n";
        fs::write(&path, text).unwrap();
        let startup = start_with(&path, RENAME_OLD);
        assert!(startup.save && startup.loaded);
        assert_eq!(startup.migrated_copy, None);
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        assert_eq!(fs::read_dir(&*dir).unwrap().count(), 1);
    }

    #[test]
    fn a_bad_theme_loads_everything_else_and_keeps_a_copy_without_the_notice() {
        let dir = TempDir::new("app-settings-bad-theme");
        let path = dir.join("config.toml");
        let text = "theme = \"purple\"\n[features]\nclipboard = false\n[demo]\ncount = 2\n";
        fs::write(&path, text).unwrap();
        let startup = start(&path);
        assert!(startup.loaded && startup.save);
        assert_eq!((startup.broken_copy, startup.migrated_copy), (None, None));
        assert_eq!(startup.settings.theme, ThemeMode::System);
        assert!(!startup.settings.feature_enabled("clipboard"));
        assert_eq!(startup.settings.section::<Demo>("demo").unwrap().count, 2);
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        assert_eq!(
            fs::read_to_string(dir.join("config.toml.broken")).unwrap(),
            text,
            "the hand-written text survives the next save"
        );
        assert_eq!(fs::read_dir(&*dir).unwrap().count(), 2);
        startup.settings.save(&path).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("config.toml.broken")).unwrap(),
            text
        );
    }

    #[test]
    fn a_non_bool_feature_reads_as_off_and_keeps_a_copy() {
        let dir = TempDir::new("app-settings-feature-typo");
        let path = dir.join("config.toml");
        fs::write(&path, "[features]\nclipboard = \"no\"\n").unwrap();
        let startup = start(&path);
        assert!(startup.loaded && startup.broken_copy.is_none());
        assert!(!startup.settings.feature_enabled("clipboard"));
        assert!(dir.join("config.toml.broken").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_file_with_problems_that_cannot_be_copied_is_held() {
        use toolcrab_core::testing::set_mode;
        let dir = TempDir::new("app-settings-problem-no-copy");
        let path = dir.join("config.toml");
        fs::write(&path, "theme = \"purple\"\n").unwrap();
        set_mode(&dir, 0o500);
        let startup = start(&path);
        set_mode(&dir, 0o700);
        assert!(
            startup.loaded && !startup.save,
            "readable, but not saved over"
        );
        assert_eq!(
            startup.held,
            Some(Hold {
                held: Held::Unfit,
                copied: false
            })
        );
        assert_eq!(startup.broken_copy, None);
        assert!(!dir.join("config.toml.broken").exists());
        assert_eq!(fs::read_to_string(&path).unwrap(), "theme = \"purple\"\n");
    }

    #[gpui::test]
    fn only_a_failed_load_not_yet_started_fresh_is_unread(cx: &mut gpui::TestAppContext) {
        let dir = TempDir::new("app-settings-unread");
        let path = dir.join("config.toml");
        let begin = |cx: &mut gpui::TestAppContext| {
            cx.update(|cx| {
                gpui_component::init(cx);
                let (settings, plan) = load_start(&path, config_migrations::STEPS);
                let loaded = plan.loaded;
                store(cx, settings, Some(path.clone()), plan, loaded);
                finish_start(cx);
                config_unread(cx)
            })
        };
        assert!(!begin(cx), "a first launch, no file");
        fs::write(&path, "theme = \"dark\"\n").unwrap();
        assert!(!begin(cx), "a file that loads");
        fs::write(&path, "theme = 7\n").unwrap();
        assert!(!begin(cx), "a file with a value that does not fit");
        fs::write(&path, "theme = \"dark\n").unwrap();
        assert!(begin(cx), "a file that fails to load");
        assert!(cx.update(save_again), "Start fresh");
        assert!(
            !cx.update(|cx| config_unread(cx)),
            "the defaults are the user's now"
        );
    }

    /// What the fallbacks of a failed load (`loaded` false) give for `raw`.
    fn applied(raw: &Settings, loaded: bool) -> String {
        let section = |id| {
            raw.other
                .get(id)
                .cloned()
                .unwrap_or(toml::Value::Table(Default::default()))
        };
        let dictation: toolcrab_dictation::DictationSettings =
            section(toolcrab_dictation::ID).try_into().unwrap();
        let color: toolcrab_color::ColorSettings = section(toolcrab_color::ID).try_into().unwrap();
        let timer: toolcrab_timer::TimerSettings = section(toolcrab_timer::ID).try_into().unwrap();
        let clipboard: toolcrab_clipboard::ClipboardSettings =
            section("clipboard").try_into().unwrap();
        let dictation = dictation.keep_unless_chosen(loaded, raw);
        format!(
            "{:?} {:?} {} {:?} {} {:?}",
            dictation.audio_days(),
            dictation.prompt_days(),
            color.keep_unless_chosen(loaded, raw).history_limit(),
            timer.keep_unless_chosen(loaded, raw).keep_done(),
            clipboard.private_unless_chosen(loaded, raw).privacy,
            crate::capture::mode_of(raw, loaded),
        )
    }

    #[gpui::test]
    fn start_fresh_saves_the_values_that_apply_and_keeps_what_the_user_set(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = TempDir::new("app-settings-start-fresh-fallbacks");
        let path = dir.join("config.toml");
        fs::write(&path, "theme = \"dark\n").unwrap();
        cx.update(|cx| {
            gpui_component::init(cx);
            let (settings, plan) = load_start(&path, config_migrations::STEPS);
            store(cx, settings, Some(path.clone()), plan, false);
            finish_start(cx);
            update(cx, |settings| {
                settings.set_key(toolcrab_timer::ID, "keep_done", "1h")
            });
        });
        let session = cx.update(|cx| applied(get(cx), false));
        assert_eq!(
            session, "Forever Forever 500 Hour true Always",
            "the fallbacks, and the user's own keep_done"
        );
        assert!(cx.update(save_again), "Start fresh");
        assert_eq!(
            cx.update(|cx| applied(get(cx), false)),
            session,
            "this session"
        );
        let (reloaded, plan) = load_start(&path, config_migrations::STEPS);
        assert!(plan.loaded);
        assert_eq!(applied(&reloaded, true), session, "after a restart");
        assert_eq!(
            applied(&Settings::default(), true),
            "Seven Seven 50 Day false Clipboard",
            "what a file without these keys would give"
        );
    }

    #[gpui::test]
    fn saving_again_a_file_that_loaded_adds_no_key(cx: &mut gpui::TestAppContext) {
        let dir = TempDir::new("app-settings-save-again-loaded");
        let path = dir.join("config.toml");
        fs::write(&path, "theme = \"dark\"\n").unwrap();
        cx.update(|cx| {
            gpui_component::init(cx);
            let (settings, plan) = load_start(&path, config_migrations::STEPS);
            store(cx, settings, Some(path.clone()), plan, true);
            finish_start(cx);
        });
        assert!(cx.update(save_again), "Try again");
        let (reloaded, _) = load_start(&path, config_migrations::STEPS);
        assert_eq!(
            applied(&reloaded, true),
            "Seven Seven 50 Day false Clipboard",
            "the defaults, not the fallbacks"
        );
        for id in [
            toolcrab_dictation::ID,
            toolcrab_color::ID,
            toolcrab_timer::ID,
            "clipboard",
            "general",
        ] {
            assert!(!reloaded.other.contains_key(id), "[{id}]");
        }
    }

    #[cfg(unix)]
    #[gpui::test]
    fn copy_and_save_without_a_copy_writes_nothing_and_says_so(cx: &mut gpui::TestAppContext) {
        use toolcrab_core::testing::set_mode;
        let dir = TempDir::new("app-settings-release-no-copy");
        let path = dir.join("config.toml");
        let text = "theme = \"purple\"\n";
        fs::write(&path, text).unwrap();
        set_mode(&dir, 0o500);
        let state =
            |cx: &mut gpui::TestAppContext| cx.update(|cx| (held(cx), not_copied(cx), saved(cx)));
        cx.update(|cx| {
            gpui_component::init(cx);
            let (settings, plan) = load_start(&path, config_migrations::STEPS);
            store(cx, settings, Some(path.clone()), plan, true);
            finish_start(cx);
        });
        assert_eq!(
            state(cx),
            (Some(Held::Unfit), None, false),
            "held, the user not asked yet"
        );
        for attempt in 1..=2 {
            assert!(!cx.update(save_again), "attempt {attempt}");
            assert_eq!(
                state(cx),
                (Some(Held::Unfit), Some(path.clone()), false),
                "still held and says why, attempt {attempt}"
            );
        }
        set_mode(&dir, 0o700);
        assert_eq!(fs::read_to_string(&path).unwrap(), text, "not saved over");
        assert!(!dir.join("config.toml.broken").exists());

        assert!(cx.update(save_again), "a copy can be made now");
        assert_eq!(state(cx), (None, None, true));
        assert_eq!(
            fs::read_to_string(dir.join("config.toml.broken")).unwrap(),
            text,
            "copied before it is saved over"
        );
        assert_ne!(fs::read_to_string(&path).unwrap(), text);
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_that_cannot_be_made_keeps_the_migration_in_memory_and_writes_nothing() {
        use toolcrab_core::testing::set_mode;
        let dir = TempDir::new("app-settings-no-copy");
        let path = dir.join("config.toml");
        fs::write(&path, OLD_FILE).unwrap();
        set_mode(&dir, 0o500);
        let startup = start_with(&path, RENAME_OLD);
        set_mode(&dir, 0o700);
        assert!(!startup.save, "no copy, no save");
        assert!(startup.loaded);
        assert_eq!(startup.migrated_copy, None);
        assert_eq!(startup.settings.section::<Demo>("demo").unwrap().count, 4);
        assert_eq!(fs::read_to_string(&path).unwrap(), OLD_FILE);
        assert_eq!(fs::read_dir(&*dir).unwrap().count(), 1);
    }

    /// The directory's files with their bytes.
    fn snapshot_dir(dir: &Path) -> BTreeMap<String, Vec<u8>> {
        fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    fs::read(entry.path()).unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn the_load_half_writes_nothing_and_the_commit_half_writes_as_before() {
        let none: &[Step] = &[];
        for (name, text, steps, files) in [
            ("migration", OLD_FILE, RENAME_OLD, 2),
            ("bad-theme", "theme = \"purple\"\n", none, 2),
            ("stamp", "theme = \"dark\"\n", RENAME_OLD, 1),
            ("broken", "theme = \"dark", none, 2),
        ] {
            let dir = TempDir::new(&format!("app-settings-load-only-{name}"));
            let path = dir.join("config.toml");
            fs::write(&path, text).unwrap();
            let (settings, plan) = load_start(&path, steps);
            assert_eq!(
                snapshot_dir(&dir),
                BTreeMap::from([("config.toml".to_string(), text.as_bytes().to_vec())]),
                "{name}: the load half"
            );
            commit(&path, &settings, &plan);
            assert_eq!(fs::read_dir(&*dir).unwrap().count(), files, "{name}");
        }
    }

    #[test]
    fn a_fresh_install_carries_the_version_and_a_second_start_does_nothing() {
        let dir = TempDir::new("app-settings-fresh-version");
        let path = dir.join("config.toml");
        let first = start_with(&path, RENAME_OLD);
        assert_eq!(first.settings, Settings::fresh(RENAME_OLD));
        assert!(first.save && first.loaded && first.migrated_copy.is_none());
        assert!(!path.exists(), "nothing is written before the first change");
        first.settings.save(&path).unwrap();
        let saved = fs::read_to_string(&path).unwrap();
        assert!(saved.contains("config_version = 1"), "{saved}");
        let second = start_with(&path, RENAME_OLD);
        assert_eq!((second.migrated_copy, second.broken_copy), (None, None));
        assert_eq!(fs::read_to_string(&path).unwrap(), saved);
        assert_eq!(fs::read_dir(&*dir).unwrap().count(), 1, "no copy");
    }

    #[test]
    fn a_file_no_step_alters_is_stamped_quietly() {
        let dir = TempDir::new("app-settings-stamp");
        let path = dir.join("config.toml");
        fs::write(&path, "theme = \"dark\"\n").unwrap();
        let startup = start_with(&path, RENAME_OLD);
        assert!(startup.save && startup.loaded);
        assert_eq!((startup.migrated_copy, startup.broken_copy), (None, None));
        let saved = fs::read_to_string(&path).unwrap();
        assert_eq!(saved, "theme = \"dark\"\n", "not written at start");
        assert_eq!(
            startup.settings.other["config_version"].as_integer(),
            Some(1),
            "stamped in memory, written with the next save"
        );
        assert_eq!(fs::read_dir(&*dir).unwrap().count(), 1, "no .v0 copy");
        let again = start_with(&path, RENAME_OLD);
        assert_eq!(again.migrated_copy, None);
        assert_eq!(fs::read_to_string(&path).unwrap(), saved);
    }

    #[test]
    fn a_bad_config_version_is_dropped_and_saved_once() {
        let dir = TempDir::new("app-settings-bad-version");
        let path = dir.join("config.toml");
        fs::write(&path, "config_version = \"x\"\ntheme = \"dark\"\n").unwrap();
        let startup = start_with(&path, &[]);
        assert!(startup.save && startup.migrated_copy.is_none());
        let saved = fs::read_to_string(&path).unwrap();
        assert!(!saved.contains("config_version"), "{saved}");
        start_with(&path, &[]);
        assert_eq!(fs::read_to_string(&path).unwrap(), saved);
        assert!(dir.join("config.toml.broken").exists());
        assert_eq!(fs::read_dir(&*dir).unwrap().count(), 2, "one copy only");
    }

    #[cfg(unix)]
    #[test]
    fn a_migration_copy_that_cannot_be_made_shows_as_a_failed_write() {
        use toolcrab_core::testing::set_mode;
        let dir = TempDir::new("app-settings-no-copy-failed");
        let path = dir.join("config.toml");
        fs::write(&path, OLD_FILE).unwrap();
        let (settings, plan) = load_start(&path, RENAME_OLD);
        set_mode(&dir, 0o500);
        let committed = commit(&path, &settings, &plan);
        set_mode(&dir, 0o700);
        assert!(!committed.save && committed.failed, "{committed:?}");
        assert_eq!(committed.migrated_copy, None);
        assert_eq!(
            crate::attention::unsaved_items(committed.failed).len(),
            1,
            "the item of a failed write"
        );
    }

    #[cfg(unix)]
    #[gpui::test]
    fn try_again_after_a_migration_copy_that_failed_copies_then_saves(
        cx: &mut gpui::TestAppContext,
    ) {
        use toolcrab_core::testing::set_mode;
        let dir = TempDir::new("app-settings-no-copy-retry");
        let path = dir.join("config.toml");
        fs::write(&path, OLD_FILE).unwrap();
        set_mode(&dir, 0o500);
        cx.update(|cx| {
            gpui_component::init(cx);
            let (settings, plan) = load_start(&path, RENAME_OLD);
            store(cx, settings, Some(path.clone()), plan, true);
            finish_start(cx);
        });
        let state = |cx: &mut gpui::TestAppContext| {
            cx.update(|cx| (write_failed(cx), saved(cx), migrated_copy(cx)))
        };
        assert_eq!(state(cx), (true, false, None), "shown as a failed write");
        assert!(!cx.update(save_again), "still no room for the copy");
        assert_eq!(state(cx), (true, false, None));
        set_mode(&dir, 0o700);
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            OLD_FILE,
            "not saved over"
        );

        assert!(cx.update(save_again), "Try again");
        let copy = dir.join("config.toml.v0");
        assert_eq!(state(cx), (false, true, Some(copy.clone())));
        assert_eq!(fs::read_to_string(&copy).unwrap(), OLD_FILE);
        assert!(fs::read_to_string(&path).unwrap().contains("count = 4"));
    }

    /// A version-0 config with every key the first step moves, other `[clipboard]` keys and a
    /// comment.
    const SELECTION_V0: &str = "# my settings\ntheme = \"dark\"\n\n[clipboard]\nprivacy = true\n\
        copy_on_select = true\nselect_read_only = false\nselect_fields = true\n\
        paste_on_select = true\n\n[clipboard.apps]\n\"com.p\" = \"never\"\n\n\
        [clipboard.select_apps]\n\"com.a\" = \"off\"\n";

    #[test]
    fn the_real_steps_move_the_selection_keys_through_the_loader() {
        let dir = TempDir::new("app-settings-selection-v0");
        let path = dir.join("config.toml");
        fs::write(&path, SELECTION_V0).unwrap();
        let startup = start(&path);
        assert!(startup.save && startup.loaded && startup.broken_copy.is_none());
        let copy = dir.join("config.toml.v0");
        assert_eq!(startup.migrated_copy, Some(copy.clone()));
        assert_eq!(fs::read(&copy).unwrap(), SELECTION_V0.as_bytes());

        let saved = fs::read_to_string(&path).unwrap();
        let table: toml::Table = saved.parse().unwrap();
        assert_eq!(table["config_version"].as_integer(), Some(2), "{saved}");
        let clipboard = table["clipboard"].as_table().unwrap();
        for old in [
            "copy_on_select",
            "select_read_only",
            "select_fields",
            "select_apps",
        ] {
            assert!(!clipboard.contains_key(old), "{old}: {saved}");
        }
        assert_eq!(clipboard["privacy"].as_bool(), Some(true));
        assert_eq!(clipboard["paste_on_select"].as_bool(), Some(true));
        assert_eq!(clipboard["apps"]["com.p"].as_str(), Some("never"));

        let selection: toolcrab_clipboard::SelectionSettings = table[toolcrab_clipboard::SELECTION]
            .clone()
            .try_into()
            .unwrap();
        assert_eq!(
            selection,
            toolcrab_clipboard::SelectionSettings {
                quick_action: toolcrab_clipboard::QuickAction::Copy,
                read_only: false,
                fields: true,
                apps: Some(BTreeMap::from([("com.a".into(), "off".into())])),
            }
        );

        let again = start(&path);
        assert_eq!(again.migrated_copy, None);
        assert!(again.save && again.loaded);
        assert_eq!(fs::read_to_string(&path).unwrap(), saved);
        assert_eq!(fs::read_dir(&*dir).unwrap().count(), 2, "one copy only");
    }

    #[test]
    fn the_real_steps_leave_a_file_without_old_keys_byte_for_byte() {
        let dir = TempDir::new("app-settings-selection-none");
        let path = dir.join("config.toml");
        let text = "# mine\ntheme = \"dark\"\n\n[clipboard]\nprivacy = true # keep\n";
        fs::write(&path, text).unwrap();
        let startup = start(&path);
        assert!(startup.save && startup.loaded);
        assert_eq!((startup.migrated_copy, startup.broken_copy), (None, None));
        assert_eq!(fs::read(&path).unwrap(), text.as_bytes());
        assert!(!dir.join("config.toml.v0").exists());
        assert_eq!(fs::read_dir(&*dir).unwrap().count(), 1);
    }

    mod themes {
        use gpui::TestAppContext;
        use gpui_component::{Theme, ThemeMode as Mode};

        use super::*;

        const MINE: &str = r##"{"name": "Mine", "themes": [
            {"name": "Mine Dark", "mode": "dark", "colors": {"background": "#102030"}}
        ]}"##;

        /// Stores the settings read from `<dir>/config.toml` as `init` does, without the real
        /// config folder and without the folder watch (the test scheduler fails a test that an
        /// OS file event wakes).
        fn start_in(dir: &Path, cx: &mut TestAppContext) {
            let path = dir.join("config.toml");
            cx.update(|cx| {
                gpui_component::init(cx);
                let (settings, plan) = load_start(&path, config_migrations::STEPS);
                let loaded = plan.loaded;
                store(cx, settings, Some(path), plan, loaded);
            });
        }

        fn shown(cx: &mut TestAppContext) -> (Mode, String, String) {
            cx.update(|cx| {
                let theme = Theme::global(cx);
                (
                    theme.mode,
                    theme.light_theme.name.to_string(),
                    theme.dark_theme.name.to_string(),
                )
            })
        }

        #[gpui::test]
        fn a_window_that_opens_shows_the_system_look_it_opens_in(cx: &mut TestAppContext) {
            let dir = TempDir::new("app-settings-system-theme");
            fs::write(dir.join("config.toml"), "theme = \"system\"\n").unwrap();
            start_in(&dir, cx);
            let window = cx.add_empty_window();
            let system = window.update(|window, _| window.appearance());
            let (system_mode, other) = match system {
                gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark => {
                    (Mode::Dark, Mode::Light)
                }
                _ => (Mode::Light, Mode::Dark),
            };
            // The system switched while no window was open: the theme still shows the old look.
            window.update(|_, cx| Theme::change(other, None, cx));
            let _follow = window.update(crate::theme::follow_system);
            assert_eq!(shown(window).0, system_mode);
        }

        #[gpui::test]
        fn a_window_that_opens_keeps_a_chosen_look(cx: &mut TestAppContext) {
            let dir = TempDir::new("app-settings-chosen-theme");
            let window = cx.add_empty_window();
            let system = window.update(|window, _| window.appearance());
            let (config, chosen) = match system {
                gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark => {
                    ("theme = \"light\"\n", Mode::Light)
                }
                _ => ("theme = \"dark\"\n", Mode::Dark),
            };
            fs::write(dir.join("config.toml"), config).unwrap();
            start_in(&dir, window);
            let _follow = window.update(crate::theme::follow_system);
            assert_eq!(shown(window).0, chosen);
        }

        #[gpui::test]
        fn a_saved_user_theme_shows_from_the_start_and_stays(cx: &mut TestAppContext) {
            let dir = TempDir::new("app-settings-user-theme");
            let config = "theme = \"dark\"\n[general]\ntheme_dark = \"Mine Dark\"\n";
            fs::write(dir.join("config.toml"), config).unwrap();
            fs::create_dir(dir.join("themes")).unwrap();
            fs::write(dir.join("themes/mine.json"), MINE).unwrap();
            fs::write(dir.join("themes/broken.json"), "{ not json").unwrap();
            fs::write(dir.join("themes/shape.json"), r#"{"name": 1}"#).unwrap();
            fs::write(dir.join("themes/binary.json"), [0xff, 0xfe, 0x00]).unwrap();

            start_in(&dir, cx);
            assert_eq!(
                cx.update(|cx| crate::theme::themes_dir(cx)),
                Some(dir.join("themes")),
                "known before finish_start"
            );
            assert_eq!(
                cx.update(|cx| config_path(cx)),
                Some(dir.join("config.toml"))
            );
            let (mode, _, dark) = shown(cx);
            assert_eq!(
                (mode, dark.as_str()),
                (Mode::Dark, "Mine Dark"),
                "no default first"
            );
            assert!(crate::theme::offered(Mode::Dark).contains(&"Mine Dark".into()));
            assert!(
                crate::theme::offered(Mode::Dark).contains(&"Tokyo Night".into()),
                "a broken file stops neither the user's nor the bundled themes"
            );

            cx.run_until_parked();
            assert_eq!(shown(cx).2, "Mine Dark");
            assert!(crate::theme::offered(Mode::Dark).contains(&"Mine Dark".into()));
            assert!(crate::theme::offered(Mode::Dark).contains(&"Tokyo Night".into()));
            assert_eq!(
                fs::read_to_string(dir.join("config.toml")).unwrap(),
                config,
                "nothing saved before finish_start"
            );
        }

        #[gpui::test]
        fn the_folder_is_made_and_an_unknown_name_shows_the_default_and_is_kept(
            cx: &mut TestAppContext,
        ) {
            let dir = TempDir::new("app-settings-theme-folder");
            let config = "theme = \"light\"\n[general]\ntheme_light = \"Gone Light\"\n";
            fs::write(dir.join("config.toml"), config).unwrap();

            start_in(&dir, cx);
            cx.run_until_parked();
            assert!(dir.join("themes").is_dir(), "made at start");
            let default_light = cx.update(|cx| {
                gpui_component::ThemeRegistry::global(cx)
                    .default_light_theme()
                    .name
                    .to_string()
            });
            assert_eq!(
                shown(cx).1,
                default_light,
                "an unknown name shows the default"
            );
            assert!(!crate::theme::offered(Mode::Light).contains(&"Gone Light".into()));

            assert_eq!(
                cx.update(|cx| crate::theme::chosen_of(get(cx), Mode::Light).to_string()),
                "Gone Light"
            );
            assert_eq!(
                fs::read_to_string(dir.join("config.toml")).unwrap(),
                config,
                "the unknown name was never written over"
            );
        }
    }
}
