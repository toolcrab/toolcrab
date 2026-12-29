//! Launch at login: `[general] launch_at_login` (on by default) and the OS's entry kept in step
//! with it at each GUI start, each change and every few seconds while the app runs. The entry
//! starts this program with [`crate::cli::BACKGROUND`], so a login start shows the tray icon and no
//! window (the window when no tray icon came: [`crate::tray::open_window_without_icon`]). An entry
//! the system switched off stays off while the setting is on; the General page's row says so, and
//! the Permissions list ([`crate::permissions::Need::LaunchAtLogin`]) asks for it back.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use gpui::App;
use serde_json::json;
use toolcrab_core::Settings;
use toolcrab_core::fault::Fault;
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_platform::login_item::{SYSTEM_SWITCH, SystemSwitch};
use toolcrab_platform::{
    Capability, LoginAction, LoginCommand, LoginItem, Permission, ProgramProblem, login_action,
    login_recheck_action,
};
use toolcrab_ui::i18n::{locale, text_in};
use toolcrab_ui::key;
use toolcrab_ui::settings_page::Text;

use crate::settings;

pub(crate) const SECTION: &str = "general";
pub(crate) const KEY: &str = "launch_at_login";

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
/// and the key is missing, the entry as the OS has it (what Start fresh saves); else [`wanted`].
pub fn shown(cx: &App) -> bool {
    shown_of(
        settings::get(cx),
        settings::config_unread(cx),
        known().latest.as_ref(),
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

/// The entry after a reconcile or a recheck.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Item(LoginItem),
    /// Reading or changing the entry failed.
    Failed(Failure),
}

/// Why the entry could not be read or changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    step: Step,
    /// What is wrong with the running program itself; said in place of the cause of `fault`.
    program: Option<ProgramProblem>,
    fault: Fault,
}

/// What failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Finding this program or reading the entry; nothing was changed.
    Read,
    /// Writing or removing the entry.
    Change,
}

impl Failure {
    fn of(step: Step, error: &anyhow::Error) -> Self {
        Self {
            step,
            program: error.downcast_ref().cloned(),
            fault: Fault::of(error),
        }
    }

    /// Whether the row keeps this failure after a recheck for `wanted` ([`WANTED`]) gave `next`. A
    /// failed read never does. A failed change does until the entry is as the setting asks
    /// ([`login_action`]) or a newer change fails.
    ///
    /// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
    fn outlasts(&self, wanted: u8, next: &Status) -> bool {
        self.step == Step::Change
            && match next {
                Status::Item(item) => {
                    wanted != UNSET && login_action(wanted == ON, *item) != LoginAction::Nothing
                }
                Status::Failed(next) => next.step == Step::Read,
            }
    }
}

/// What the app knows of the entry.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Known {
    /// The last result, for everything but the row's text; `None` before the first one.
    latest: Option<Status>,
    /// An earlier failure that [`Failure::outlasts`] `latest`; the row says it instead.
    kept: Option<Failure>,
}

impl Known {
    const NOTHING: Self = Self {
        latest: None,
        kept: None,
    };

    fn without_kept(self) -> Self {
        Self { kept: None, ..self }
    }

    /// The failure the row says.
    fn failure(&self) -> Option<&Failure> {
        self.kept.as_ref().or(match &self.latest {
            Some(Status::Failed(failure)) => Some(failure),
            _ => None,
        })
    }
}

static STATUS: Mutex<Known> = Mutex::new(Known::NOTHING);

fn known() -> Known {
    STATUS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone()
}

/// [`apply`] at the GUI start, unless the config file failed to load: its defaults say "on" and
/// would register an entry the user switched off. A fresh install (no file yet) registers.
pub fn apply_at_start(cx: &mut App) {
    if settings::loaded_at_start(cx) {
        apply(cx);
    } else {
        log::warn!("launch at login: left as it is, the config file did not load");
    }
}

/// Writes the entry as the OS has it into a missing `[general] launch_at_login` when Start fresh
/// lets go of a config file that failed to load ([`crate::features::fill_unchosen`]): a missing key
/// reads as on, and the next start would register an entry the user switched off. Nothing where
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

/// [`fill_unchosen`] with the entry read by `read` for `command`.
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

/// Brings the entry in line with the setting. A failure is logged and shown in the row, never more.
pub fn apply(cx: &mut App) {
    if !toolcrab_platform::capabilities().offers(Some(Capability::LaunchAtLogin)) {
        return;
    }
    let wanted = if wanted(settings::get(cx)) { ON } else { OFF };
    WANTED.store(wanted, Ordering::SeqCst);
    let mut owed = OWED.lock().unwrap_or_else(|poison| poison.into_inner());
    *owed = true;
    let status = run_owed(
        &mut owed,
        wanted,
        LoginCommand::this_program(&[crate::cli::BACKGROUND]),
        toolcrab_platform::launch_at_login,
        toolcrab_platform::set_launch_at_login,
    );
    keep(&STATUS, status);
    cx.refresh_windows();
}

/// The setting as [`apply`] last saw it: [`UNSET`] until then, so [`watch`] only reads an entry the
/// start left alone ([`apply_at_start`]).
static WANTED: AtomicU8 = AtomicU8::new(UNSET);
const UNSET: u8 = 0;
const OFF: u8 = 1;
const ON: u8 = 2;
/// Whether the last [`apply`] still waits for a good read ([`still_owed`]). Held around a
/// reconcile, so a [`watch`] round never undoes a change [`apply`] just made.
static OWED: Mutex<bool> = Mutex::new(false);
/// How often [`watch`] reads the entry again.
const RECHECK: Duration = Duration::from_secs(2);

/// Reads the entry again each [`RECHECK`] while the app runs, off the UI thread, since the system's
/// switch tells the app nothing; writes a wanted entry that went missing
/// ([`login_recheck_action`]), repeats an [`apply`] whose read failed ([`run_owed`]), and redraws
/// when the result changes.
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
                    let mut owed = OWED.lock().unwrap_or_else(|poison| poison.into_inner());
                    let wanted = WANTED.load(Ordering::SeqCst);
                    let status = run_owed(
                        &mut owed,
                        wanted,
                        LoginCommand::this_program(&[crate::cli::BACKGROUND]),
                        toolcrab_platform::launch_at_login,
                        toolcrab_platform::set_launch_at_login,
                    );
                    keep_recheck(&STATUS, wanted, status)
                })
                .await;
            if changed {
                cx.update(|cx| cx.refresh_windows());
            }
        }
    })
    .detach();
}

/// The status of an [`apply`] or of one [`watch`] round for `wanted` ([`WANTED`]): a [`reconcile`]
/// while `owed` ([`OWED`]), else a [`refresh`]. Updates `owed`.
fn run_owed(
    owed: &mut bool,
    wanted: u8,
    command: anyhow::Result<LoginCommand>,
    read: impl Fn(&LoginCommand) -> anyhow::Result<LoginItem>,
    set: impl Fn(bool, &LoginCommand) -> anyhow::Result<()>,
) -> Status {
    let status = if *owed && wanted != UNSET {
        reconcile(wanted == ON, command, read, set)
    } else {
        refresh(wanted, command, read, set)
    };
    *owed = still_owed(*owed, &status);
    status
}

/// Whether a reconcile that was `owed` is owed again after it gave `status`: only when a read
/// failed. A recheck that was not owed never makes one owed.
fn still_owed(owed: bool, status: &Status) -> bool {
    owed && matches!(status, Status::Failed(failure) if failure.step == Step::Read)
}

/// The status of a recheck for `wanted` ([`WANTED`]): a reconcile by [`login_recheck_action`], or
/// only a read while it is [`UNSET`].
fn refresh(
    wanted: u8,
    command: anyhow::Result<LoginCommand>,
    read: impl Fn(&LoginCommand) -> anyhow::Result<LoginItem>,
    set: impl Fn(bool, &LoginCommand) -> anyhow::Result<()>,
) -> Status {
    if wanted != UNSET {
        return reconcile_by(login_recheck_action, wanted == ON, command, read, set);
    }
    command.and_then(|command| read(&command)).map_or_else(
        |error| Status::Failed(Failure::of(Step::Read, &error)),
        Status::Item,
    )
}

/// Puts the result of [`apply`] into `slot`; returns whether it changed.
fn keep(slot: &Mutex<Known>, status: Status) -> bool {
    let mut slot = slot.lock().unwrap_or_else(|poison| poison.into_inner());
    put(&mut slot, status, None)
}

/// [`keep`] for the result of a recheck for `wanted` ([`WANTED`]): the row keeps a failure that
/// [`Failure::outlasts`] it.
fn keep_recheck(slot: &Mutex<Known>, wanted: u8, status: Status) -> bool {
    let mut slot = slot.lock().unwrap_or_else(|poison| poison.into_inner());
    let kept = slot
        .failure()
        .filter(|failure| failure.outlasts(wanted, &status))
        .cloned();
    put(&mut slot, status, kept)
}

/// Puts `status` and `kept` into `slot`; returns whether it changed. A failure is logged when it is
/// not the last result already, also while the row says `kept`.
fn put(slot: &mut Known, status: Status, kept: Option<Failure>) -> bool {
    let next = Known {
        latest: Some(status),
        kept,
    };
    if *slot == next {
        return false;
    }
    if let Some(Status::Failed(failure)) = &next.latest
        && slot.latest != next.latest
    {
        log::warn!("launch at login: {}", failure.fault.reason);
    }
    *slot = next;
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

/// [`reconcile`] with the rule `action` ([`login_action`], [`login_recheck_action`]).
fn reconcile_by(
    action: fn(bool, LoginItem) -> LoginAction,
    wanted: bool,
    command: anyhow::Result<LoginCommand>,
    read: impl Fn(&LoginCommand) -> anyhow::Result<LoginItem>,
    set: impl Fn(bool, &LoginCommand) -> anyhow::Result<()>,
) -> Status {
    let unread = |error| Failure::of(Step::Read, &error);
    let unchanged = |error| Failure::of(Step::Change, &error);
    let run = || -> Result<LoginItem, Failure> {
        let command = command.map_err(unread)?;
        let item = read(&command).map_err(unread)?;
        match action(wanted, item) {
            LoginAction::Nothing => Ok(item),
            LoginAction::Write => {
                set(true, &command).map_err(unchanged)?;
                read(&command).map_err(unread)
            }
            LoginAction::Remove => {
                set(false, &command).map_err(unchanged)?;
                Ok(LoginItem::Off)
            }
        }
    };
    run().map_or_else(Status::Failed, Status::Item)
}

/// The entry as a permission, from the last reconcile or [`recheck`]: [`Permission::Granted`] while
/// it runs at login, [`Permission::Missing`] while the system's own switch keeps it off
/// (`can_request` where Toolcrab may switch it back on), else [`Permission::NotNeeded`] (off as
/// set, or that last one failed). A failure the row keeps from earlier changes nothing here.
pub fn permission() -> Permission {
    permission_of(known().latest.as_ref(), CAN_SWITCH_ON)
}

/// Toolcrab may switch an entry the system switched off back on (not on macOS).
const CAN_SWITCH_ON: bool = cfg!(not(target_os = "macos"));

/// `item` (`None`: it could not be read) as a permission, as [`permission`] reads it in the app.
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

/// Reads the entry again (nothing is written) and keeps it for the row.
pub fn recheck() -> Permission {
    if toolcrab_platform::capabilities().offers(Some(Capability::LaunchAtLogin)) {
        let status = refresh(
            UNSET,
            LoginCommand::this_program(&[crate::cli::BACKGROUND]),
            toolcrab_platform::launch_at_login,
            |_, _| unreachable!("a read only"),
        );
        keep_recheck(&STATUS, WANTED.load(Ordering::SeqCst), status);
    }
    permission()
}

/// Asks for the entry the system switched off back
/// ([`toolcrab_platform::request_launch_at_login`]): written afresh where Toolcrab may, else the
/// system's page of the switch. Returns whether it is on now.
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
    describe(&known(), SYSTEM_SWITCH)
}

/// The description of the entry's line in the Permissions list: [`description`] without a failure
/// that only the row keeps, so it agrees with [`permission`].
pub fn permission_description() -> Text {
    describe(&known().without_kept(), SYSTEM_SWITCH)
}

fn describe(known: &Known, switch: Option<SystemSwitch>) -> Text {
    if let Some(failure) = known.failure() {
        return Text::Plain(failed_in(&locale(), failure));
    }
    match (&known.latest, switch) {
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

/// The row's description in the language `locale` after `failure`: what the setting does, why it
/// did not work and what to do.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
fn failed_in(locale: &str, failure: &Failure) -> String {
    let reason = match &failure.program {
        Some(ProgramProblem::Gone(_)) => {
            text_in(locale, key!("settings.general.launch_at_login.moved"), &[])
        }
        Some(ProgramProblem::TemporaryCopy) => text_in(
            locale,
            key!("settings.general.launch_at_login.temporary_copy"),
            &[],
        ),
        None => toolcrab_ui::fault::reason_in(locale, failure.fault.cause),
    };
    let lead = match failure.step {
        Step::Read => key!("settings.general.launch_at_login.not_working"),
        Step::Change => key!("settings.general.launch_at_login.failed"),
    };
    text_in(locale, lead, &[("reason", &reason)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::io::{Error, ErrorKind};
    #[cfg(unix)]
    use std::path::Path;
    use toolcrab_core::testing::{capture_logs, logged_here};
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
        for unknown in [None, Some(denied())] {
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

    /// The status after a write the system refused.
    fn denied() -> Status {
        let error = Error::from(ErrorKind::PermissionDenied);
        Status::Failed(Failure::of(Step::Change, &anyhow::Error::from(error)))
    }

    /// The row in the language `locale` and the log's text after a reconcile that failed.
    fn said(locale: &str, status: &Status) -> (String, String) {
        let Status::Failed(failure) = status else {
            panic!("not a failure: {status:?}");
        };
        (failed_in(locale, failure), failure.fault.reason.clone())
    }

    /// A reconcile whose write fails with `error`.
    fn refused_write(error: anyhow::Error) -> Status {
        let error = RefCell::new(Some(error.context("cannot write")));
        reconcile(
            true,
            this_command(),
            |_| Ok(LoginItem::Off),
            |_, _| Err(error.take().expect("one write")),
        )
    }

    /// A recheck whose read fails with `error`.
    fn refused_read(error: anyhow::Error) -> Status {
        let error = RefCell::new(Some(error.context("cannot read")));
        refresh(
            ON,
            this_command(),
            |_| Err(error.take().expect("one read")),
            |_, _| unreachable!(),
        )
    }

    /// The row over time, against an entry on a fake disk.
    struct Row {
        slot: Mutex<Known>,
        wanted: u8,
        owed: Cell<bool>,
        item: RefCell<LoginItem>,
        /// The changes that worked, in order.
        sets: RefCell<Vec<bool>>,
        read_fails: Option<ErrorKind>,
        change_fails: Option<ErrorKind>,
    }

    impl Row {
        fn new(item: LoginItem) -> Self {
            Self {
                slot: Mutex::new(Known::NOTHING),
                wanted: UNSET,
                owed: Cell::new(false),
                item: RefCell::new(item),
                sets: RefCell::default(),
                read_fails: None,
                change_fails: None,
            }
        }

        fn read(&self) -> anyhow::Result<LoginItem> {
            match self.read_fails {
                Some(kind) => Err(Error::from(kind).into()),
                None => Ok(*self.item.borrow()),
            }
        }

        fn change(&self, enabled: bool) -> anyhow::Result<()> {
            if let Some(kind) = self.change_fails {
                return Err(Error::from(kind).into());
            }
            self.sets.borrow_mut().push(enabled);
            *self.item.borrow_mut() = if enabled {
                LoginItem::On { stale: false }
            } else {
                LoginItem::Off
            };
            Ok(())
        }

        /// What [`apply`] does for the setting `wanted`; the row after it.
        fn set(&mut self, wanted: bool) -> String {
            self.wanted = if wanted { ON } else { OFF };
            self.owed.set(true);
            let status = self.run_owed();
            keep(&self.slot, status);
            self.text()
        }

        fn run_owed(&self) -> Status {
            let mut owed = self.owed.get();
            let status = run_owed(
                &mut owed,
                self.wanted,
                this_command(),
                |_| self.read(),
                |enabled, _| self.change(enabled),
            );
            self.owed.set(owed);
            status
        }

        /// What a [`watch`] round does; whether the windows are redrawn, and the row after it.
        fn recheck(&self) -> (bool, String) {
            let status = self.run_owed();
            let changed = keep_recheck(&self.slot, self.wanted, status);
            (changed, self.text())
        }

        fn text(&self) -> String {
            let known = self.slot.lock().unwrap().clone();
            describe(&known, Some(SystemSwitch::LoginItems)).text()
        }

        /// The entry's line in the Permissions list; `None`: not listed.
        fn permission(&self) -> Option<(Permission, String)> {
            let entry = permission_entry(&self.slot);
            let known = self.slot.lock().unwrap().clone().without_kept();
            let text = describe(&known, Some(SystemSwitch::LoginItems)).text();
            entry.shown().then_some((entry.state, text))
        }
    }

    /// The failures of the login item that this test logged so far.
    fn logged_failures() -> Vec<String> {
        logged_here()
            .into_iter()
            .filter(|line| line.starts_with("launch at login: "))
            .collect()
    }

    const CHANGE_FAILED: &str = "The change did not work: Toolcrab is not allowed to do this.";
    const NOT_WORKING: &str = "This does not work now: Toolcrab is not allowed to do this.";

    fn plain() -> String {
        Text::SettingDescription("general.launch_at_login").text()
    }

    #[test]
    fn a_failed_change_stays_over_rechecks_until_the_entry_is_as_the_setting_asks() {
        let on = LoginItem::On { stale: false };
        let stale = LoginItem::On { stale: true };
        for (what, wanted, before, repaired) in [
            ("removal", false, on, LoginItem::Off),
            ("removal of another copy's", false, stale, LoginItem::Off),
            ("rewrite", true, stale, on),
            ("write", true, LoginItem::Off, on),
        ] {
            let mut row = Row::new(before);
            row.change_fails = Some(ErrorKind::PermissionDenied);
            let failed = row.set(wanted);
            assert!(failed.contains(CHANGE_FAILED), "{what}: {failed}");
            for round in 1..=3 {
                let (changed, text) = row.recheck();
                assert_eq!(text, failed, "{what}: {round}");
                assert!(!changed || round == 1, "{what}: {round}, drawn again");
            }
            *row.item.borrow_mut() = repaired;
            assert_eq!(row.recheck(), (true, plain()), "{what}: repaired outside");
            assert_eq!(row.recheck(), (false, plain()), "{what}: nothing new");
        }
    }

    #[test]
    fn a_failed_read_goes_at_the_next_good_one_whatever_the_entry_holds() {
        let on = LoginItem::On { stale: false };
        let stale = LoginItem::On { stale: true };
        for (wanted, item) in [
            (true, on),
            (true, stale),
            (false, LoginItem::Off),
            (false, on),
            (false, stale),
        ] {
            let mut row = Row::new(item);
            row.read_fails = Some(ErrorKind::PermissionDenied);
            assert!(row.set(wanted).contains(NOT_WORKING), "{wanted} {item:?}");
            assert!(row.recheck().1.contains(NOT_WORKING), "still unreadable");
            row.read_fails = None;
            assert_eq!(row.recheck(), (true, plain()), "{wanted} {item:?}");

            row.read_fails = Some(ErrorKind::PermissionDenied);
            assert!(row.recheck().1.contains(NOT_WORKING), "failed in a recheck");
            row.read_fails = None;
            assert_eq!(row.recheck(), (true, plain()), "{wanted} {item:?}");
        }
    }

    #[test]
    fn a_kept_failure_leaves_the_permissions_line_as_the_entry_is() {
        let granted = Some((Permission::Granted, plain()));
        for (wanted, item) in [
            (true, LoginItem::On { stale: true }),
            (false, LoginItem::On { stale: false }),
        ] {
            let mut row = Row::new(item);
            row.change_fails = Some(ErrorKind::PermissionDenied);
            let failed = row.set(wanted);
            assert!(failed.contains(CHANGE_FAILED), "{failed}");
            assert_eq!(row.permission(), None, "not read since the failure");
            assert_eq!(row.recheck(), (true, failed.clone()), "drawn for the line");
            assert_eq!(row.permission(), granted);
            assert_eq!(row.recheck(), (false, failed.clone()));
            assert_eq!(row.permission(), granted);
            row.read_fails = Some(ErrorKind::TimedOut);
            assert_eq!(row.recheck(), (true, failed.clone()));
            assert_eq!(row.permission(), None, "the entry is not known");
            row.read_fails = None;
            assert_eq!(row.recheck(), (true, failed));
            assert_eq!(row.permission(), granted);
        }
    }

    #[test]
    fn a_failed_read_under_a_kept_failure_is_logged_once_each_time_it_starts() {
        capture_logs();
        let raw = |kind| format!("launch at login: {}", Error::from(kind));
        let denied = raw(ErrorKind::PermissionDenied);
        let timed_out = raw(ErrorKind::TimedOut);
        let mut row = Row::new(LoginItem::On { stale: false });
        row.change_fails = Some(ErrorKind::PermissionDenied);
        let failed = row.set(false);
        assert_eq!(logged_failures(), [denied.as_str()]);
        row.read_fails = Some(ErrorKind::TimedOut);
        for _ in 0..3 {
            assert_eq!(row.recheck().1, failed);
            assert_eq!(logged_failures(), [denied.clone(), timed_out.clone()]);
        }
        row.read_fails = None;
        for _ in 0..2 {
            assert_eq!(row.recheck().1, failed);
            assert_eq!(logged_failures().len(), 2, "the kept one is not said again");
        }
        row.read_fails = Some(ErrorKind::TimedOut);
        row.recheck();
        row.recheck();
        assert_eq!(logged_failures(), [denied, timed_out.clone(), timed_out]);
    }

    #[test]
    fn an_entry_repaired_before_the_first_recheck_clears_the_failure_at_once() {
        let mut row = Row::new(LoginItem::On { stale: false });
        row.change_fails = Some(ErrorKind::PermissionDenied);
        assert!(row.set(false).contains(CHANGE_FAILED));
        *row.item.borrow_mut() = LoginItem::Off;
        assert_eq!(row.recheck(), (true, plain()));
    }

    #[test]
    fn a_change_of_the_setting_ends_the_failure() {
        let mut row = Row::new(LoginItem::On { stale: false });
        row.change_fails = Some(ErrorKind::PermissionDenied);
        assert!(row.set(false).contains(CHANGE_FAILED));
        assert_eq!(row.set(true), plain(), "back on: the entry is there");
        assert_eq!(row.recheck(), (false, plain()));
        assert!(row.set(false).contains(CHANGE_FAILED));
        row.change_fails = None;
        assert_eq!(row.set(false), plain(), "tried again: removed");
        assert_eq!(*row.item.borrow(), LoginItem::Off);
    }

    #[test]
    fn the_system_switch_ends_a_failure_only_while_the_setting_is_on() {
        for (wanted, before) in [
            (true, LoginItem::On { stale: true }),
            (false, LoginItem::On { stale: false }),
        ] {
            let mut row = Row::new(before);
            row.change_fails = Some(ErrorKind::PermissionDenied);
            let failed = row.set(wanted);
            *row.item.borrow_mut() = LoginItem::OffBySystem;
            let (_, text) = row.recheck();
            assert_eq!(text.contains("Turned off in System Settings"), wanted);
            assert_eq!(text == failed, !wanted, "off: the entry is still there");
        }
    }

    #[test]
    fn a_later_failure_replaces_the_row_unless_only_a_read_failed_after_a_change() {
        let denied = Some(ErrorKind::PermissionDenied);
        let full = Some(ErrorKind::StorageFull);
        let mut row = Row::new(LoginItem::Off);
        row.change_fails = denied;
        let failed = row.set(true);
        row.read_fails = full;
        assert_eq!(row.recheck().1, failed, "the change is still said");
        row.read_fails = None;
        row.change_fails = full;
        let (changed, text) = row.recheck();
        assert!(changed);
        assert!(text.contains("The change did not work: the disk is full."));

        let mut row = Row::new(LoginItem::Off);
        row.read_fails = denied;
        assert!(row.set(true).contains(NOT_WORKING));
        row.read_fails = full;
        let (changed, text) = row.recheck();
        assert!(changed);
        assert!(text.contains("This does not work now: the disk is full."));
        row.read_fails = None;
        row.change_fails = denied;
        let (changed, text) = row.recheck();
        assert!(changed);
        assert!(text.contains(CHANGE_FAILED), "{text}");
    }

    #[test]
    fn a_start_that_left_the_entry_alone_forgets_a_failed_read_at_the_next_good_one() {
        for item in [LoginItem::Off, LoginItem::On { stale: true }] {
            let mut row = Row::new(item);
            row.read_fails = Some(ErrorKind::PermissionDenied);
            let (changed, text) = row.recheck();
            assert!(changed && text.contains(NOT_WORKING), "{text}");
            row.read_fails = None;
            assert_eq!(row.recheck(), (true, plain()), "no setting to match");
        }
    }

    #[test]
    fn a_failed_read_or_write_is_said_and_stops_there() {
        const PLAIN: &str = "Starts Toolcrab in the background when you log in.";
        let (now, change) = ("This does not work now:", "The change did not work:");
        let unexpected = "something unexpected went wrong. Try again; the log says why.";
        let no_command = reconcile(
            true,
            Err(anyhow::anyhow!("cannot find this program's path")),
            |_| unreachable!(),
            |_, _| unreachable!(),
        );
        let no_read = reconcile(
            true,
            this_command(),
            |_| anyhow::bail!("no home"),
            |_, _| unreachable!(),
        );
        let only_read = refresh(
            UNSET,
            this_command(),
            |_| Err(Error::from_raw_os_error(5).into()),
            |_, _| unreachable!(),
        );
        let no_write = refused_write(Error::new(ErrorKind::PermissionDenied, "raw").into());
        let not_allowed =
            "Toolcrab is not allowed to do this. Check the permissions, then try again.";
        for (status, lead, shown, logged) in [
            (
                no_command,
                now,
                unexpected,
                "cannot find this program's path",
            ),
            (no_read, now, unexpected, "no home"),
            (no_write, change, not_allowed, "cannot write: raw"),
        ] {
            assert_eq!(
                said("en", &status),
                (format!("{PLAIN} {lead} {shown}"), logged.to_string())
            );
        }
        let (shown, logged) = said("en", &only_read);
        assert!(shown.starts_with(&format!("{PLAIN} {now} ")), "{shown}");
        assert!(!shown.contains("os error"), "{shown}");
        assert!(logged.contains("os error 5"), "{logged}");
    }

    #[test]
    fn a_moved_app_and_a_temporary_copy_are_told_what_to_do() {
        let gone = LoginCommand {
            program: "/Applications/Gone.app/toolcrab".into(),
            args: vec![],
        };
        let gone = gone.check_program(|_| false).unwrap_err();
        for (error, shown, logged) in [
            (
                gone,
                "Toolcrab was moved or replaced while it was running. Quit it and open it again.",
                "/Applications/Gone.app/toolcrab is no longer there",
            ),
            (
                ProgramProblem::TemporaryCopy.into(),
                "Toolcrab runs from a temporary copy. Move it to the Applications folder, then \
                 open it from there.",
                "Toolcrab runs from a temporary copy;",
            ),
        ] {
            let (row, log) = said("en", &refused_write(error));
            assert!(row.ends_with(&format!("The change did not work: {shown}")));
            assert!(log.starts_with(&format!("cannot write: {logged}")), "{log}");
        }
    }

    #[test]
    fn each_failure_has_a_row_of_its_own_in_each_language_without_the_raw_error() {
        let raw = "Permission denied (os error 13)";
        let shared = || {
            [
                ErrorKind::PermissionDenied,
                ErrorKind::StorageFull,
                ErrorKind::NotFound,
                ErrorKind::ResourceBusy,
                ErrorKind::TimedOut,
                ErrorKind::Other,
            ]
            .map(|kind| anyhow::Error::from(Error::new(kind, raw)))
        };
        let program = [
            ProgramProblem::Gone("/opt/raw".into()),
            ProgramProblem::TemporaryCopy,
        ]
        .map(anyhow::Error::from);
        let reads = shared().map(refused_read);
        let read_count = reads.len();
        let changes = shared().into_iter().chain(program).map(refused_write);
        let failures: Vec<Status> = reads.into_iter().chain(changes).collect();
        for language in toolcrab_ui::i18n::LANGUAGES {
            let code = language.code;
            let rows: Vec<String> = failures.iter().map(|it| said(code, it).0).collect();
            let lead = |key| text_in(code, key, &[("reason", &"")]);
            let not_working = lead(key!("settings.general.launch_at_login.not_working"));
            let change_failed = lead(key!("settings.general.launch_at_login.failed"));
            for (n, row) in rows.iter().enumerate() {
                let read = n < read_count;
                assert_eq!(row.starts_with(&not_working), read, "{code}: {row}");
                assert_eq!(row.starts_with(&change_failed), !read, "{code}: {row}");
                assert!(row.ends_with(['.', '。']), "{code}: {row}");
                for never in [
                    "os error",
                    "denied",
                    "/opt/raw",
                    "cannot write",
                    "cannot read",
                    "%{",
                    "settings.",
                ] {
                    assert!(!row.contains(never), "{code}: {row}");
                }
                assert!(!rows[..n].contains(row), "{code}: {row} twice");
                assert!(
                    code == "en" || *row != said("en", &failures[n]).0,
                    "{row} untranslated in {code}"
                );
            }
        }
    }

    #[test]
    fn the_row_says_what_it_does_or_where_the_system_switched_it_off() {
        let off = Status::Item(LoginItem::OffBySystem);
        let describe = |latest: Option<&Status>, switch| {
            let known = Known {
                latest: latest.cloned(),
                kept: None,
            };
            super::describe(&known, switch)
        };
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
        assert_eq!(
            describe(Some(&denied()), None).text(),
            "Starts Toolcrab in the background when you log in. The change did not work: Toolcrab \
             is not allowed to do this. Check the permissions, then try again."
        );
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
        for not_asked in [None, Some(Status::Item(LoginItem::Off)), Some(denied())] {
            assert_eq!(
                permission_of(not_asked.as_ref(), true),
                Permission::NotNeeded,
                "turned off in Toolcrab, or a failure the row says: {not_asked:?}"
            );
        }
    }

    /// The entry as `slot` holds it, for the Permissions list and the warnings, with the setting on.
    fn permission_entry(slot: &Mutex<Known>) -> crate::permissions::Entry {
        crate::permissions::Entry {
            need: crate::permissions::Need::LaunchAtLogin,
            state: permission_of(slot.lock().unwrap().latest.as_ref(), true),
            used: true,
            needed: true,
        }
    }

    fn warnings(slot: &Mutex<Known>) -> Vec<&'static str> {
        crate::attention::permission_items(&[permission_entry(slot)])
            .iter()
            .map(|item| item.id)
            .collect()
    }

    #[test]
    fn a_refresh_that_reads_another_state_changes_the_warnings() {
        let slot = Mutex::new(Known::NOTHING);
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
        assert!(keep(&slot, denied()));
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

    const ENTRY: LoginItem = LoginItem::On { stale: false };
    const STALE: LoginItem = LoginItem::On { stale: true };
    /// No change, as [`sets`] gives it.
    const NONE: [bool; 0] = [];

    /// A row whose setting changed to `wanted` while the entry `item` could not be read.
    fn unread_change(wanted: bool, item: LoginItem) -> Row {
        let mut row = Row::new(item);
        row.read_fails = Some(ErrorKind::PermissionDenied);
        assert!(row.set(wanted).contains(NOT_WORKING));
        assert_eq!(*row.item.borrow(), item, "nothing changed unread");
        row
    }

    /// The changes that worked since the last call.
    fn sets(row: &Row) -> Vec<bool> {
        row.sets.take()
    }

    #[test]
    fn a_switch_off_whose_read_failed_is_repeated_once_at_the_next_good_read() {
        for item in [ENTRY, STALE, LoginItem::OffBySystem] {
            let mut row = unread_change(false, item);
            row.read_fails = None;
            assert_eq!(row.recheck(), (true, plain()));
            assert_eq!(sets(&row), [false], "{item:?}");
            assert_eq!(*row.item.borrow(), LoginItem::Off);

            *row.item.borrow_mut() = item;
            row.recheck();
            assert_eq!(sets(&row), NONE, "written by another copy later: {item:?}");
            assert_eq!(*row.item.borrow(), item);
        }
    }

    #[test]
    fn failed_reads_in_between_keep_the_change_owed() {
        for (wanted, item) in [(false, ENTRY), (true, STALE)] {
            let mut row = unread_change(wanted, item);
            for _ in 0..2 {
                assert!(row.recheck().1.contains(NOT_WORKING));
                assert_eq!(sets(&row), NONE);
            }
            row.read_fails = None;
            row.recheck();
            row.recheck();
            assert_eq!(sets(&row), [wanted], "{item:?}");
        }
    }

    #[test]
    fn a_switch_on_whose_read_failed_rewrites_a_stale_entry_once() {
        let mut row = unread_change(true, STALE);
        row.read_fails = None;
        row.recheck();
        assert_eq!(sets(&row), [true]);
        assert_eq!(*row.item.borrow(), ENTRY);
        *row.item.borrow_mut() = STALE;
        row.recheck();
        assert_eq!(sets(&row), NONE, "another copy's path, later");
    }

    #[test]
    fn a_good_read_with_nothing_to_change_ends_the_owed_change() {
        for (wanted, asked, later) in [(false, LoginItem::Off, ENTRY), (true, ENTRY, STALE)] {
            let mut row = unread_change(wanted, asked);
            row.read_fails = None;
            row.recheck();
            *row.item.borrow_mut() = later;
            row.recheck();
            assert_eq!(sets(&row), NONE, "{wanted}");
        }
    }

    #[test]
    fn a_read_that_fails_in_a_round_after_a_good_change_makes_nothing_owed() {
        for (wanted, asked, later) in [(false, LoginItem::Off, ENTRY), (true, ENTRY, STALE)] {
            let mut row = Row::new(asked);
            row.set(wanted);
            row.read_fails = Some(ErrorKind::TimedOut);
            row.recheck();
            row.read_fails = None;
            *row.item.borrow_mut() = later;
            row.recheck();
            assert_eq!(sets(&row), NONE, "{wanted}");
        }
    }

    #[test]
    fn a_new_change_replaces_the_owed_one() {
        let mut row = unread_change(false, ENTRY);
        row.read_fails = None;
        row.set(true);
        row.recheck();
        assert_eq!(sets(&row), NONE, "back on: the entry is kept");
        *row.item.borrow_mut() = STALE;
        row.recheck();
        assert_eq!(sets(&row), NONE, "read well: nothing is owed");

        let mut row = unread_change(false, STALE);
        assert!(row.set(true).contains(NOT_WORKING));
        row.read_fails = None;
        row.recheck();
        assert_eq!(sets(&row), [true], "the newer one is repeated");
    }

    #[test]
    fn a_repeat_the_system_refuses_is_said_and_not_tried_again() {
        let mut row = unread_change(false, ENTRY);
        row.read_fails = None;
        row.change_fails = Some(ErrorKind::PermissionDenied);
        assert!(row.recheck().1.contains(CHANGE_FAILED));
        row.change_fails = None;
        assert!(row.recheck().1.contains(CHANGE_FAILED));
        assert_eq!(sets(&row), NONE);
    }

    #[test]
    fn a_reconcile_stays_owed_only_after_a_failed_read() {
        let failed = |step| Status::Failed(Failure::of(step, &anyhow::anyhow!("raw")));
        for (owed, status, after) in [
            (true, failed(Step::Read), true),
            (true, failed(Step::Change), false),
            (true, Status::Item(LoginItem::Off), false),
            (true, Status::Item(ENTRY), false),
            (false, failed(Step::Read), false),
            (false, failed(Step::Change), false),
            (false, Status::Item(ENTRY), false),
        ] {
            assert_eq!(still_owed(owed, &status), after, "{owed} {status:?}");
        }
    }

    #[test]
    fn without_a_known_setting_a_round_only_reads_even_when_owed() {
        for item in [LoginItem::Off, ENTRY, STALE, LoginItem::OffBySystem] {
            for owed in [false, true] {
                let row = Row::new(item);
                row.owed.set(owed);
                row.recheck();
                assert_eq!(sets(&row), NONE, "{owed} {item:?}");
            }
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
            let slot = Mutex::new(Known::NOTHING);
            keep(&slot, status);
            assert_eq!(!warnings(&slot).is_empty(), warns, "{file:?}");
        }
    }
}
