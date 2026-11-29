//! Launch at login: `[general] launch_at_login` (on by default) and the OS's entry kept in step
//! with it at each GUI start and each change. The entry starts this program with
//! `cli::BACKGROUND`, so a login start shows the tray icon and no window. An entry the system
//! switched off stays off while the setting is on; the General page's row says so, and the
//! Permissions list (`permissions::Need::LaunchAtLogin`) asks for it back.

use std::sync::Mutex;

use gpui::App;
use serde_json::json;
use toolcrab_core::Settings;
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_platform::login_item::{SYSTEM_SWITCH, SystemSwitch};
use toolcrab_platform::{
    Capability, LoginAction, LoginCommand, LoginItem, Permission, login_action,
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
        eprintln!("toolcrab: launch at login: left as it is, the config file did not load");
    }
}

/// Brings the entry in line with the setting; at the GUI start and after a change of it. A
/// failure is logged and shown in the row, never more.
pub fn apply(cx: &mut App) {
    if !toolcrab_platform::capabilities().offers(Some(Capability::LaunchAtLogin)) {
        return;
    }
    let status = reconcile(
        wanted(settings::get(cx)),
        LoginCommand::this_program(&[crate::cli::BACKGROUND]),
        toolcrab_platform::launch_at_login,
        toolcrab_platform::set_launch_at_login,
    );
    if let Status::Failed(error) = &status {
        eprintln!("toolcrab: launch at login: {error}");
    }
    *STATUS.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(status);
    cx.refresh_windows();
}

/// Reads the entry with `read` for `command`, changes it with `set` when `wanted` asks, and says
/// the result.
fn reconcile(
    wanted: bool,
    command: anyhow::Result<LoginCommand>,
    read: impl Fn(&LoginCommand) -> anyhow::Result<LoginItem>,
    set: impl Fn(bool, &LoginCommand) -> anyhow::Result<()>,
) -> Status {
    let run = || -> anyhow::Result<LoginItem> {
        let command = command?;
        let item = read(&command)?;
        match login_action(wanted, item) {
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
    permission_of(status.as_ref(), cfg!(not(target_os = "macos")))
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
        let status = LoginCommand::this_program(&[crate::cli::BACKGROUND])
            .and_then(|command| toolcrab_platform::launch_at_login(&command))
            .map_or_else(|error| Status::Failed(format!("{error:#}")), Status::Item);
        *STATUS.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(status);
    }
    permission()
}

/// Asks for the entry the system switched off back (`request_launch_at_login`): written afresh
/// where Toolcrab may, else the system's page of the switch. Returns whether it is on now.
pub fn request() -> bool {
    match LoginCommand::this_program(&[crate::cli::BACKGROUND]) {
        Ok(command) => toolcrab_platform::request_launch_at_login(&command),
        Err(error) => {
            eprintln!("toolcrab: launch at login: {error:#}");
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
        let program =
            toolcrab_platform::appimage_program(true, Some(std::ffi::OsStr::new(appimage)), |_| {
                true
            })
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
}
