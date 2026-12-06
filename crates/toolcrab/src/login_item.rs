//! Launch at login: `[general] launch_at_login` (on by default) and the OS's entry kept in step
//! with it at each GUI start, each change and every few seconds while the app runs. The entry starts this program with
//! `cli::BACKGROUND`, so a login start shows the tray icon and no window (the window when no
//! tray icon came: `tray::open_window_without_icon`). An entry the system
//! switched off stays off while the setting is on; the General page's row says so, and the
//! Permissions list (`permissions::Need::LaunchAtLogin`) asks for it back.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use gpui::App;
use serde_json::json;
use toolcrab_core::Settings;
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_platform::login_item::{SYSTEM_SWITCH, SystemSwitch};
use toolcrab_platform::{
    Capability, LoginAction, LoginCommand, LoginItem, Permission, login_action,
    login_recheck_action,
};
use toolcrab_ui::settings_page::Text;
use toolcrab_ui::{key, t};

use crate::settings;

pub(crate) const SECTION: &str = "general";
pub(crate) const KEY: &str = "launch_at_login";

/// `[general] launch_at_login` for the settings registry.
pub fn setting() -> SettingSpec {
    SettingSpec::new(
        SECTION,
        KEY,
        "Launch at login",
        Kind::Bool,
        json!(true),
        "Starts Toolcrab in the background when you log in, without opening its window.",
    )
    .page("General")
}

/// `[general] launch_at_login`; missing or not a boolean, on.
pub fn wanted(settings: &Settings) -> bool {
    settings
        .other
        .get(SECTION)
        .and_then(|section| section.get(KEY))
        .and_then(|value| value.as_bool())
        .unwrap_or(true)
}

/// The setting as Settings and the Permissions list show it: while the config file is unread
/// and the key is missing, the entry as the OS has it (what Start fresh saves); else `wanted`.
pub fn shown(cx: &App) -> bool {
    let status = STATUS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    shown_of(
        settings::get(cx),
        settings::config_unread(cx),
        status.as_ref(),
    )
}

fn shown_of(settings: &Settings, unread: bool, status: Option<&Status>) -> bool {
    match status {
        Some(Status::Item(item)) if unread && !settings.has_key(SECTION, KEY) => on_at_login(*item),
        _ => wanted(settings),
    }
}

/// `item` as the setting: an entry the system switched off counts as on, since Toolcrab wrote
/// it and the setting on leaves it as the system keeps it.
fn on_at_login(item: LoginItem) -> bool {
    item != LoginItem::Off
}

/// The entry after the last reconcile, for the Settings row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Item(LoginItem),
    /// Reading or changing the entry failed, with the error.
    Failed(String),
}

static STATUS: Mutex<Option<Status>> = Mutex::new(None);

/// `apply` at the GUI start, unless the config file failed to load: its defaults say "on" and
/// would register an entry the user switched off. A fresh install (no file yet) registers.
pub fn apply_at_start(cx: &mut App) {
    if settings::loaded_at_start(cx) {
        apply(cx);
    } else {
        log::warn!("launch at login: left as it is, the config file did not load");
    }
}

/// Writes the entry as the OS has it into a missing `[general] launch_at_login` when Start fresh
/// lets go of a config file that failed to load (`features::fill_unchosen`): a missing key reads
/// as on, and the next start would register an entry the user switched off. Nothing where
/// launching at login is not offered or the entry cannot be read.
pub fn fill_unchosen(settings: &mut Settings) {
    if toolcrab_platform::capabilities().offers(Some(Capability::LaunchAtLogin)) {
        fill_from(
            settings,
            LoginCommand::this_program(&[crate::cli::BACKGROUND]),
            toolcrab_platform::launch_at_login,
        );
    }
}

/// `fill_unchosen` with the entry read by `read` for `command`, mapped by `on_at_login`.
fn fill_from(
    settings: &mut Settings,
    command: anyhow::Result<LoginCommand>,
    read: impl Fn(&LoginCommand) -> anyhow::Result<LoginItem>,
) {
    if settings.has_key(SECTION, KEY) {
        return;
    }
    match command.and_then(|command| read(&command)) {
        Ok(item) => settings.set_key_if_missing(SECTION, KEY, on_at_login(item)),
        Err(error) => log::warn!("launch at login: not saved, the entry was not read: {error:#}"),
    }
}

/// Brings the entry in line with the setting; at the GUI start and after a change of it. A
/// failure is logged and shown in the row, never more.
pub fn apply(cx: &mut App) {
    if !toolcrab_platform::capabilities().offers(Some(Capability::LaunchAtLogin)) {
        return;
    }
    let wanted = wanted(settings::get(cx));
    WANTED.store(if wanted { ON } else { OFF }, Ordering::SeqCst);
    let _one_at_a_time = RECONCILE
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let status = reconcile(
        wanted,
        LoginCommand::this_program(&[crate::cli::BACKGROUND]),
        toolcrab_platform::launch_at_login,
        toolcrab_platform::set_launch_at_login,
    );
    keep(&STATUS, status);
    cx.refresh_windows();
}

/// The setting as `apply` last saw it: `UNSET` until then, so `watch` only reads an entry the
/// start left alone (`apply_at_start`).
static WANTED: AtomicU8 = AtomicU8::new(UNSET);
const UNSET: u8 = 0;
const OFF: u8 = 1;
const ON: u8 = 2;
/// Held around a reconcile, so a `watch` round never undoes a change `apply` just made.
static RECONCILE: Mutex<()> = Mutex::new(());
/// How often `watch` reads the entry again.
const RECHECK: Duration = Duration::from_secs(2);

/// Reads the entry again each `RECHECK` while the app runs, off the UI thread, since the system's
/// switch tells the app nothing; writes a wanted entry that went missing
/// (`login_recheck_action`), and redraws when the result changes. The warnings and the Permissions
/// group read the result through `permission`.
pub fn watch(cx: &mut App) {
    if !toolcrab_platform::capabilities().offers(Some(Capability::LaunchAtLogin)) {
        return;
    }
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(RECHECK).await;
            let changed = cx
                .background_executor()
                .spawn(async {
                    let _one_at_a_time = RECONCILE
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner());
                    let status = refresh(
                        WANTED.load(Ordering::SeqCst),
                        LoginCommand::this_program(&[crate::cli::BACKGROUND]),
                        toolcrab_platform::launch_at_login,
                        toolcrab_platform::set_launch_at_login,
                    );
                    keep(&STATUS, status)
                })
                .await;
            if changed {
                cx.update(|cx| cx.refresh_windows());
            }
        }
    })
    .detach();
}

/// The status of one `watch` round for `wanted` (`WANTED`): a reconcile by
/// `login_recheck_action`, or only a read while it is `UNSET`.
fn refresh(
    wanted: u8,
    command: anyhow::Result<LoginCommand>,
    read: impl Fn(&LoginCommand) -> anyhow::Result<LoginItem>,
    set: impl Fn(bool, &LoginCommand) -> anyhow::Result<()>,
) -> Status {
    if wanted != UNSET {
        return reconcile_by(login_recheck_action, wanted == ON, command, read, set);
    }
    command
        .and_then(|command| read(&command))
        .map_or_else(|error| Status::Failed(format!("{error:#}")), Status::Item)
}

/// Puts `status` into `slot`; returns whether it changed. A new failure is logged once.
fn keep(slot: &Mutex<Option<Status>>, status: Status) -> bool {
    let mut slot = slot.lock().unwrap_or_else(|poison| poison.into_inner());
    if slot.as_ref() == Some(&status) {
        return false;
    }
    if let Status::Failed(error) = &status {
        log::warn!("launch at login: {error}");
    }
    *slot = Some(status);
    true
}

/// Reads the entry with `read` for `command`, changes it with `set` when `wanted` asks, and says
/// the result.
fn reconcile(
    wanted: bool,
    command: anyhow::Result<LoginCommand>,
    read: impl Fn(&LoginCommand) -> anyhow::Result<LoginItem>,
    set: impl Fn(bool, &LoginCommand) -> anyhow::Result<()>,
) -> Status {
    reconcile_by(login_action, wanted, command, read, set)
}

/// `reconcile` with the rule `action` (`login_action`, `login_recheck_action`).
fn reconcile_by(
    action: fn(bool, LoginItem) -> LoginAction,
    wanted: bool,
    command: anyhow::Result<LoginCommand>,
    read: impl Fn(&LoginCommand) -> anyhow::Result<LoginItem>,
    set: impl Fn(bool, &LoginCommand) -> anyhow::Result<()>,
) -> Status {
    let run = || -> anyhow::Result<LoginItem> {
        let command = command?;
        let item = read(&command)?;
        match action(wanted, item) {
            LoginAction::Nothing => Ok(item),
            LoginAction::Write => {
                set(true, &command)?;
                read(&command)
            }
            LoginAction::Remove => {
                set(false, &command)?;
                Ok(LoginItem::Off)
            }
        }
    };
    run().map_or_else(|error| Status::Failed(format!("{error:#}")), Status::Item)
}

/// The entry as a permission, from the last reconcile or `recheck`: `Granted` while it runs at
/// login, `Missing` while the system's own switch keeps it off (`can_request` where Toolcrab may
/// switch it back on), else `NotNeeded` (off as set, or a failure the row says).
pub fn permission() -> Permission {
    let status = STATUS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    permission_of(status.as_ref(), CAN_SWITCH_ON)
}

/// Toolcrab may switch an entry the system switched off back on (not on macOS).
const CAN_SWITCH_ON: bool = cfg!(not(target_os = "macos"));

/// `item` (`None`: it could not be read) as a permission, as `permission` reads it in the app.
pub fn item_permission(item: Option<LoginItem>) -> Permission {
    permission_of(item.map(Status::Item).as_ref(), CAN_SWITCH_ON)
}

fn permission_of(status: Option<&Status>, can_switch_on: bool) -> Permission {
    match status {
        Some(Status::Item(LoginItem::On { .. })) => Permission::Granted,
        Some(Status::Item(LoginItem::OffBySystem)) => Permission::Missing {
            can_request: can_switch_on,
        },
        _ => Permission::NotNeeded,
    }
}

/// Reads the entry again (nothing is written) and keeps it for the row; the watch after a
/// request reads it with this.
pub fn recheck() -> Permission {
    if toolcrab_platform::capabilities().offers(Some(Capability::LaunchAtLogin)) {
        let status = refresh(
            UNSET,
            LoginCommand::this_program(&[crate::cli::BACKGROUND]),
            toolcrab_platform::launch_at_login,
            |_, _| unreachable!("a read only"),
        );
        keep(&STATUS, status);
    }
    permission()
}

/// Asks for the entry the system switched off back (`request_launch_at_login`): written afresh
/// where Toolcrab may, else the system's page of the switch. Returns whether it is on now.
pub fn request() -> bool {
    match LoginCommand::this_program(&[crate::cli::BACKGROUND]) {
        Ok(command) => toolcrab_platform::request_launch_at_login(&command),
        Err(error) => {
            log::warn!("launch at login: {error:#}");
            false
        }
    }
}

/// The row's description: what the setting does, or why the entry is not as it says.
pub fn description() -> Text {
    let status = STATUS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    describe(status.as_ref(), SYSTEM_SWITCH)
}

fn describe(status: Option<&Status>, switch: Option<SystemSwitch>) -> Text {
    match (status, switch) {
        (Some(Status::Failed(error)), _) => {
            Text::Plain(t!("settings.general.launch_at_login.failed", error = error))
        }
        (Some(Status::Item(LoginItem::OffBySystem)), Some(SystemSwitch::LoginItems)) => {
            Text::Key(key!("settings.general.launch_at_login.off_in_login_items"))
        }
        (Some(Status::Item(LoginItem::OffBySystem)), Some(SystemSwitch::StartupApps)) => {
            Text::Key(key!("settings.general.launch_at_login.off_in_startup_apps"))
        }
        (Some(Status::Item(LoginItem::OffBySystem)), _) => {
            Text::Key(key!("settings.general.launch_at_login.off_in_desktop_tool"))
        }
        _ => Text::SettingDescription("general.launch_at_login"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    #[cfg(unix)]
    use std::path::Path;
    #[cfg(unix)]
    use toolcrab_platform::LoginEntry;

    #[test]
    fn the_setting_is_on_unless_it_says_false() {
        let mut settings = Settings::default();
        assert!(wanted(&settings), "a fresh install starts at login");
        settings.set_key(SECTION, KEY, false);
        assert!(!wanted(&settings));
        settings.set_key(SECTION, KEY, true);
        assert!(wanted(&settings));
        settings.set_key(SECTION, KEY, "no");
        assert!(wanted(&settings), "not a boolean: the default");
        assert_eq!(setting().default, json!(true));
    }

    /// Runs `reconcile` against an entry that starts as `item` and records each change.
    fn run(wanted: bool, item: LoginItem) -> (Status, Vec<bool>) {
        let state = RefCell::new(item);
        let sets = RefCell::new(Vec::new());
        let status = reconcile(
            wanted,
            LoginCommand::this_program(&[crate::cli::BACKGROUND]),
            |command| {
                assert_eq!(command.args, [crate::cli::BACKGROUND]);
                assert!(command.program.is_absolute());
                Ok(*state.borrow())
            },
            |enabled, _| {
                sets.borrow_mut().push(enabled);
                *state.borrow_mut() = if enabled {
                    LoginItem::On { stale: false }
                } else {
                    LoginItem::Off
                };
                Ok(())
            },
        );
        (status, sets.into_inner())
    }

    #[test]
    fn reconciling_writes_a_missing_or_stale_entry_and_removes_an_unwanted_one() {
        let on = LoginItem::On { stale: false };
        let stale = LoginItem::On { stale: true };
        let cases = [
            (true, LoginItem::Off, on, vec![true]),
            (true, stale, on, vec![true]),
            (true, on, on, vec![]),
            (true, LoginItem::OffBySystem, LoginItem::OffBySystem, vec![]),
            (false, on, LoginItem::Off, vec![false]),
            (false, stale, LoginItem::Off, vec![false]),
            (false, LoginItem::OffBySystem, LoginItem::Off, vec![false]),
            (false, LoginItem::Off, LoginItem::Off, vec![]),
        ];
        for (wanted, before, after, sets) in cases {
            assert_eq!(
                run(wanted, before),
                (Status::Item(after), sets),
                "{wanted} {before:?}"
            );
        }
    }

    /// Reconciles the entry `stored` (`None`: none) for the AppImage `appimage` as the OS
    /// would compare it, and gives back the entry after it.
    #[cfg(unix)]
    fn reconcile_appimage(
        stored: Option<&str>,
        appimage: &str,
    ) -> (Status, Option<LoginEntry>, usize) {
        let program = toolcrab_platform::appimage_program(
            true,
            Some(std::ffi::OsStr::new(appimage)),
            Some(std::ffi::OsStr::new("/tmp/.mount_ToolcrXyz")),
            Path::new("/tmp/.mount_ToolcrXyz/usr/bin/toolcrab"),
            |_| true,
        )
        .unwrap();
        let entry = |program: &str| LoginEntry {
            command: LoginCommand {
                program: program.into(),
                args: vec![crate::cli::BACKGROUND.into()],
            },
            enabled: true,
        };
        let store = RefCell::new(stored.map(entry));
        let writes = RefCell::new(0);
        let status = reconcile(
            true,
            Ok(LoginCommand {
                program,
                args: vec![crate::cli::BACKGROUND.into()],
            }),
            |wanted| Ok(LoginItem::of(store.borrow().as_ref(), wanted)),
            |enabled, command| {
                assert!(enabled);
                *writes.borrow_mut() += 1;
                *store.borrow_mut() = Some(LoginEntry {
                    command: command.clone(),
                    enabled: true,
                });
                Ok(())
            },
        );
        (status, store.into_inner(), writes.into_inner())
    }

    #[cfg(unix)]
    #[test]
    fn inside_an_appimage_the_entry_starts_the_appimage_and_an_earlier_path_is_rewritten() {
        const APPIMAGE: &str = "/home/ann/Apps/Toolcrab-x86_64.AppImage";
        let on = Status::Item(LoginItem::On { stale: false });
        for earlier in [
            None,
            Some("/tmp/.mount_ToolcrAbC123/usr/bin/toolcrab"),
            Some("/home/ann/Downloads/Toolcrab-x86_64.AppImage"),
        ] {
            let (status, entry, writes) = reconcile_appimage(earlier, APPIMAGE);
            assert_eq!((status, writes), (on.clone(), 1), "{earlier:?}");
            let entry = entry.unwrap();
            assert_eq!(entry.command.program, Path::new(APPIMAGE), "{earlier:?}");
            let text = toolcrab_platform::linux::login_item::render(
                &entry.command,
                "Toolcrab",
                "org.toolcrab.Toolcrab",
            )
            .unwrap();
            assert!(
                text.contains(&format!("\nExec={APPIMAGE} --background\n")),
                "{text}"
            );
        }
        let (status, _, writes) = reconcile_appimage(Some(APPIMAGE), APPIMAGE);
        assert_eq!((status, writes), (on, 0), "already right: left alone");
    }

    /// Start fresh with the entry `item` (`None`: it cannot be read) and the session's own
    /// `[general]` value `set`; gives the settings as the next start reads them.
    fn start_fresh(item: Option<LoginItem>, set: Option<bool>) -> Settings {
        let mut session = Settings::default();
        if let Some(value) = set {
            session.set_key(SECTION, KEY, value);
        }
        fill_from(&mut session, this_command(), |_| {
            item.ok_or_else(|| anyhow::anyhow!("denied"))
        });
        toml::from_str(&toml::to_string(&session).unwrap()).unwrap()
    }

    #[test]
    fn start_fresh_saves_the_entry_as_the_os_has_it_unless_the_user_set_it() {
        let on = LoginItem::On { stale: false };
        let stale = LoginItem::On { stale: true };
        let reloaded = start_fresh(Some(LoginItem::Off), None);
        assert!(!wanted(&reloaded), "switched off: stays off");
        assert_eq!(
            run(wanted(&reloaded), LoginItem::Off),
            (Status::Item(LoginItem::Off), vec![]),
            "nothing registered at the next start"
        );
        for item in [on, stale, LoginItem::OffBySystem] {
            assert!(
                wanted(&start_fresh(Some(item), None)),
                "on: stays on, {item:?}"
            );
        }
        assert_eq!(
            run(true, LoginItem::OffBySystem),
            (Status::Item(LoginItem::OffBySystem), vec![]),
            "switched off by the system: left as the system keeps it"
        );
        for (item, set) in [
            (LoginItem::Off, true),
            (on, false),
            (LoginItem::OffBySystem, false),
        ] {
            assert_eq!(
                wanted(&start_fresh(Some(item), Some(set))),
                set,
                "the user's value in that session wins: {item:?}"
            );
        }
        let unread = start_fresh(None, None);
        assert!(
            !unread.has_key(SECTION, KEY),
            "a failed read writes nothing"
        );
        assert!(!unread.other.contains_key(SECTION));
        let mut no_command = Settings::default();
        fill_from(
            &mut no_command,
            Err(anyhow::anyhow!("no path")),
            |_| unreachable!(),
        );
        assert!(!no_command.has_key(SECTION, KEY));
        let mut set = Settings::default();
        set.set_key(SECTION, KEY, "flase");
        fill_from(&mut set, this_command(), |_| {
            unreachable!("read only when missing")
        });
        assert_eq!(set.other[SECTION][KEY].as_str(), Some("flase"));
    }

    #[test]
    fn an_unread_config_without_the_key_shows_the_entry_as_start_fresh_would_save_it() {
        let on = LoginItem::On { stale: false };
        let stale = LoginItem::On { stale: true };
        let missing = Settings::default();
        for item in [LoginItem::Off, on, stale, LoginItem::OffBySystem] {
            assert_eq!(
                shown_of(&missing, true, Some(&Status::Item(item))),
                wanted(&start_fresh(Some(item), None)),
                "as Start fresh saves it: {item:?}"
            );
        }
        assert!(!shown_of(
            &missing,
            true,
            Some(&Status::Item(LoginItem::Off))
        ));
        for unknown in [None, Some(Status::Failed("denied".into()))] {
            assert!(
                shown_of(&missing, true, unknown.as_ref()),
                "not read: the setting, {unknown:?}"
            );
        }
        let off = Status::Item(LoginItem::Off);
        assert!(
            shown_of(&missing, false, Some(&off)),
            "config read: the setting"
        );
        let mut set = Settings::default();
        set.set_key(SECTION, KEY, true);
        assert!(
            shown_of(&set, true, Some(&off)),
            "the switch set in that session wins"
        );
        set.set_key(SECTION, KEY, false);
        let by_system = Status::Item(LoginItem::OffBySystem);
        assert!(!shown_of(&set, true, Some(&by_system)));
        assert!(!shown_of(&set, false, Some(&by_system)));
    }

    fn this_command() -> anyhow::Result<LoginCommand> {
        LoginCommand::this_program(&[crate::cli::BACKGROUND])
    }

    #[test]
    fn a_failed_read_or_write_is_said_and_stops_there() {
        let failed = reconcile(
            true,
            Err(anyhow::anyhow!("cannot find this program's path")),
            |_| unreachable!(),
            |_, _| unreachable!(),
        );
        assert_eq!(
            failed,
            Status::Failed("cannot find this program's path".into())
        );
        let this = || LoginCommand::this_program(&[]);
        let failed = reconcile(
            true,
            this(),
            |_| anyhow::bail!("no home"),
            |_, _| unreachable!(),
        );
        assert_eq!(failed, Status::Failed("no home".into()));
        let failed = reconcile(
            true,
            this(),
            |_| Ok(LoginItem::Off),
            |_, _| Err(anyhow::anyhow!("denied").context("cannot write")),
        );
        assert_eq!(failed, Status::Failed("cannot write: denied".into()));
    }

    #[test]
    fn the_row_says_what_it_does_or_where_the_system_switched_it_off() {
        let off = Status::Item(LoginItem::OffBySystem);
        let plain = describe(None, Some(SystemSwitch::StartupApps));
        assert_eq!(plain, Text::SettingDescription("general.launch_at_login"));
        assert_eq!(
            describe(Some(&Status::Item(LoginItem::On { stale: false })), None),
            plain
        );
        assert!(
            describe(Some(&off), Some(SystemSwitch::StartupApps))
                .text()
                .contains("Task Manager")
        );
        assert!(
            describe(Some(&off), Some(SystemSwitch::DesktopTool))
                .text()
                .contains("startup apps")
        );
        assert!(
            describe(Some(&off), Some(SystemSwitch::LoginItems))
                .text()
                .contains("Login Items")
        );
        let failed = describe(Some(&Status::Failed("denied".into())), None).text();
        assert!(failed.ends_with("denied"), "{failed}");
    }

    #[test]
    fn the_entry_reads_as_a_permission_only_while_the_system_keeps_it_off() {
        let off = Status::Item(LoginItem::OffBySystem);
        assert_eq!(
            permission_of(Some(&off), false),
            Permission::Missing { can_request: false },
            "macOS: only the user switches it back on"
        );
        assert_eq!(
            permission_of(Some(&off), true),
            Permission::Missing { can_request: true },
            "rewritten where Toolcrab may"
        );
        for stale in [false, true] {
            assert_eq!(
                permission_of(Some(&Status::Item(LoginItem::On { stale })), true),
                Permission::Granted
            );
        }
        for not_asked in [
            None,
            Some(Status::Item(LoginItem::Off)),
            Some(Status::Failed("denied".into())),
        ] {
            assert_eq!(
                permission_of(not_asked.as_ref(), true),
                Permission::NotNeeded,
                "turned off in Toolcrab, or a failure the row says: {not_asked:?}"
            );
        }
    }

    /// The warnings for the entry as `slot` holds it, with the setting on.
    fn warnings(slot: &Mutex<Option<Status>>) -> Vec<&'static str> {
        let state = permission_of(slot.lock().unwrap().as_ref(), true);
        let entry = crate::permissions::Entry {
            need: crate::permissions::Need::LaunchAtLogin,
            state,
            used: true,
            needed: true,
        };
        crate::attention::permission_items(&[entry])
            .iter()
            .map(|item| item.id)
            .collect()
    }

    #[test]
    fn a_refresh_that_reads_another_state_changes_the_warnings() {
        let slot = Mutex::new(None);
        assert!(warnings(&slot).is_empty(), "nothing read yet");
        let on = Status::Item(LoginItem::On { stale: false });
        let off = Status::Item(LoginItem::OffBySystem);
        assert!(keep(&slot, on.clone()));
        assert!(warnings(&slot).is_empty());
        assert!(!keep(&slot, on.clone()), "the same state: no redraw");
        assert!(keep(&slot, off.clone()), "switched off in the system");
        assert_eq!(warnings(&slot), ["launch_at_login.blocked"]);
        assert!(!keep(&slot, off));
        assert!(keep(&slot, on), "switched back on");
        assert!(warnings(&slot).is_empty());
        assert!(keep(&slot, Status::Failed("denied".into())));
        assert!(warnings(&slot).is_empty(), "a failure the row says");
    }

    /// One `watch` round for the setting `wanted` against an entry that starts as `item`.
    fn round(wanted: u8, item: LoginItem) -> (Status, Vec<bool>) {
        let state = RefCell::new(item);
        let sets = RefCell::new(Vec::new());
        let status = refresh(
            wanted,
            LoginCommand::this_program(&[crate::cli::BACKGROUND]),
            |_| Ok(*state.borrow()),
            |enabled, _| {
                sets.borrow_mut().push(enabled);
                *state.borrow_mut() = if enabled {
                    LoginItem::On { stale: false }
                } else {
                    LoginItem::Off
                };
                Ok(())
            },
        );
        (status, sets.into_inner())
    }

    #[test]
    fn a_round_writes_only_a_wanted_entry_that_went_missing() {
        let on = LoginItem::On { stale: false };
        assert_eq!(round(ON, LoginItem::Off), (Status::Item(on), vec![true]));
        assert_eq!(
            round(ON, LoginItem::OffBySystem),
            (Status::Item(LoginItem::OffBySystem), vec![])
        );
        assert_eq!(round(ON, on), (Status::Item(on), vec![]));
        let stale = LoginItem::On { stale: true };
        assert_eq!(
            round(ON, stale),
            (Status::Item(stale), vec![]),
            "another copy's path: left for the start, never fought over"
        );
        for item in [on, stale, LoginItem::OffBySystem, LoginItem::Off] {
            assert_eq!(
                round(OFF, item),
                (Status::Item(item), vec![]),
                "removed only by a change of the setting or the start: {item:?}"
            );
        }
        for item in [LoginItem::Off, LoginItem::OffBySystem, on] {
            assert_eq!(
                round(UNSET, item),
                (Status::Item(item), vec![]),
                "the start left it alone (config not loaded): only read, {item:?}"
            );
        }
    }

    /// The three ways an autostart file reads with the setting on, after one `watch` round: a
    /// desktop's switch keeps it off and warns, a missing file is written again. A deleted
    /// Windows Run value reads as the missing file.
    #[cfg(unix)]
    #[test]
    fn on_linux_a_switched_off_file_warns_and_a_missing_one_is_written_again() {
        use toolcrab_platform::linux::login_item::{parse, render};
        let command = LoginCommand::this_program(&[crate::cli::BACKGROUND]).unwrap();
        let written = render(&command, "Toolcrab", "org.toolcrab.Toolcrab").unwrap();
        let gnome_off = written.replace(
            "X-GNOME-Autostart-enabled=true",
            "X-GNOME-Autostart-enabled=false",
        );
        assert_ne!(gnome_off, written);
        let hidden = format!("{written}Hidden=true\n");
        for (file, after, writes, warns) in [
            (Some(gnome_off), LoginItem::OffBySystem, 0, true),
            (Some(hidden), LoginItem::OffBySystem, 0, true),
            (None, LoginItem::On { stale: false }, 1, false),
            (Some(written), LoginItem::On { stale: false }, 0, false),
        ] {
            let store = RefCell::new(file.as_deref().map(parse));
            let count = RefCell::new(0);
            let status = refresh(
                ON,
                Ok(command.clone()),
                |wanted| Ok(LoginItem::of(store.borrow().as_ref(), wanted)),
                |enabled, command| {
                    assert!(enabled);
                    *count.borrow_mut() += 1;
                    let text = render(command, "Toolcrab", "org.toolcrab.Toolcrab")?;
                    *store.borrow_mut() = Some(parse(&text));
                    Ok(())
                },
            );
            assert_eq!(status, Status::Item(after), "{file:?}");
            assert_eq!(count.into_inner(), writes, "{file:?}");
            let slot = Mutex::new(Some(status));
            assert_eq!(!warnings(&slot).is_empty(), warns, "{file:?}");
        }
    }
}
