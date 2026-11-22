//! Launch at login: `[general] launch_at_login` (on by default) and the OS's entry kept in step
//! with it at each GUI start and each change. The entry starts this program with
//! `cli::BACKGROUND`, so a login start shows the tray icon and no window. An entry the system
//! switched off stays off while the setting is on; the General page's row says so.

use std::sync::Mutex;

use gpui::App;
use serde_json::json;
use toolcrab_core::Settings;
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_platform::login_item::{SYSTEM_SWITCH, SystemSwitch};
use toolcrab_platform::{Capability, LoginAction, LoginCommand, LoginItem, login_action};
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
        toolcrab_platform::launch_at_login,
        toolcrab_platform::set_launch_at_login,
    );
    if let Status::Failed(error) = &status {
        eprintln!("toolcrab: launch at login: {error}");
    }
    *STATUS.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(status);
    cx.refresh_windows();
}

/// Reads the entry with `read`, changes it with `set` when `wanted` asks, and says the result.
fn reconcile(
    wanted: bool,
    read: impl Fn(&LoginCommand) -> anyhow::Result<LoginItem>,
    set: impl Fn(bool, &LoginCommand) -> anyhow::Result<()>,
) -> Status {
    let run = || -> anyhow::Result<LoginItem> {
        let command = LoginCommand::this_program(&[crate::cli::BACKGROUND])?;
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

    #[test]
    fn a_failed_read_or_write_is_said_and_stops_there() {
        let failed = reconcile(true, |_| anyhow::bail!("no home"), |_, _| unreachable!());
        assert_eq!(failed, Status::Failed("no home".into()));
        let failed = reconcile(
            true,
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
        let failed = describe(Some(&Status::Failed("denied".into())), None).text();
        assert!(failed.ends_with("denied"), "{failed}");
    }
}
