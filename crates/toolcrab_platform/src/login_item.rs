//! Launch at login, the part every OS shares: the command a login start runs, the state of the
//! OS's entry for it against the command wanted, and what to do so it matches the setting. Each
//! OS writes its own format; the file-based ones read, write and remove their file through the
//! helpers here.

use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::Support;

/// The entry's name where the OS shows one (the Windows `Run` value, the desktop entry's
/// `Name`). Every build, dev or release, shares this entry as it shares the config, so it
/// starts the build last started with the setting on, and switching it off removes it.
pub const ENTRY_NAME: &str = "Toolcrab";

/// The entry's file name and label (the LaunchAgent, the autostart entry): the release app id
/// in every build, for the same reason as [`ENTRY_NAME`].
pub const ENTRY_ID: &str = "org.toolcrab.Toolcrab";

/// Why the running program cannot be put into an entry; the person can put it right. Carried inside
/// `anyhow::Error`, so callers can `downcast_ref` it.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProgramProblem {
    /// No file is at this path, or only one that goes away with this process: the program, or the
    /// AppImage it runs from, was moved, replaced or deleted while it runs.
    Gone(PathBuf),
    /// macOS runs it from a copy that is gone after a restart.
    TemporaryCopy,
}

impl std::fmt::Display for ProgramProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Gone(program) => write!(
                f,
                "{} is no longer there; start Toolcrab again from where it is now",
                program.display()
            ),
            Self::TemporaryCopy => f.write_str(
                "Toolcrab runs from a temporary copy; move it to the Applications folder first",
            ),
        }
    }
}

impl std::error::Error for ProgramProblem {}

/// What the OS starts at login: a program and its arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
}

impl LoginCommand {
    /// This program, by the path that starts it again ([`crate::lasting_program`]), with `args`.
    pub fn this_program(args: &[&str]) -> Result<Self> {
        Ok(Self {
            program: crate::lasting_program().context("cannot find this program's path")?,
            args: args.iter().map(|arg| arg.to_string()).collect(),
        })
    }

    /// The program as text; a path that is not Unicode cannot be written into an entry.
    pub fn program_text(&self) -> Result<&str> {
        self.program
            .to_str()
            .with_context(|| format!("the path {} is not Unicode", self.program.display()))
    }

    /// [`ProgramProblem::Gone`] unless `is_file` accepts the program. This program's path goes stale
    /// when it is replaced or moved while it runs, and an entry must never start nothing.
    pub fn check_program(&self, is_file: impl Fn(&Path) -> bool) -> Result<()> {
        if !is_file(&self.program) {
            return Err(ProgramProblem::Gone(self.program.clone()).into());
        }
        Ok(())
    }
}

/// What one OS entry says, as read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginEntry {
    pub command: LoginCommand,
    /// False when the system's own switch for it is off (Task Manager, a desktop tool).
    pub enabled: bool,
}

/// The entry that starts the app at login.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginItem {
    Off,
    /// `stale`: it starts another command than the one wanted (the app moved).
    On {
        stale: bool,
    },
    /// There, but switched off with the system's own switch, outside Toolcrab.
    OffBySystem,
}

impl LoginItem {
    /// The state of `entry` (`None`: there is none) for the command `wanted`.
    pub fn of(entry: Option<&LoginEntry>, wanted: &LoginCommand) -> Self {
        match entry {
            None => LoginItem::Off,
            Some(entry) if !entry.enabled => LoginItem::OffBySystem,
            Some(entry) => LoginItem::On {
                stale: entry.command != *wanted,
            },
        }
    }
}

/// What brings the entry in line with the setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginAction {
    Nothing,
    /// Writes the entry with the wanted command (new, or over a stale one).
    Write,
    Remove,
}

/// The action for the setting `wanted` and the entry `item`. An entry the system switched off
/// stays as it is while the setting is on: the user's choice there wins over the default.
pub fn login_action(wanted: bool, item: LoginItem) -> LoginAction {
    match (wanted, item) {
        (true, LoginItem::Off | LoginItem::On { stale: true }) => LoginAction::Write,
        (true, LoginItem::On { stale: false } | LoginItem::OffBySystem) => LoginAction::Nothing,
        (false, LoginItem::Off) => LoginAction::Nothing,
        (false, LoginItem::On { .. } | LoginItem::OffBySystem) => LoginAction::Remove,
    }
}

/// The action of a recheck while the app runs: only a wanted entry that is missing is written.
/// A stale entry and an unwanted one are left for the next start or change of the setting (or for
/// the round that repeats such a change after a failed read), since another copy of Toolcrab
/// (another path, its own setting) may have written them, and two copies would rewrite each other's
/// entry at every recheck.
pub fn login_recheck_action(wanted: bool, item: LoginItem) -> LoginAction {
    match login_action(wanted, item) {
        LoginAction::Write if item == LoginItem::Off => LoginAction::Write,
        _ => LoginAction::Nothing,
    }
}

/// Where the user switches the entry off outside Toolcrab, on this OS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemSwitch {
    /// System Settings → General → Login Items.
    LoginItems,
    /// Task Manager → Startup apps (or Settings → Apps → Startup).
    StartupApps,
    /// The desktop's own startup-apps tool.
    DesktopTool,
}

pub const SYSTEM_SWITCH: Option<SystemSwitch> = if cfg!(target_os = "macos") {
    Some(SystemSwitch::LoginItems)
} else if cfg!(target_os = "windows") {
    Some(SystemSwitch::StartupApps)
} else if cfg!(target_os = "linux") {
    Some(SystemSwitch::DesktopTool)
} else {
    None
};

impl SystemSwitch {
    /// The settings page of the switch; the desktops' tools have none in common.
    pub fn page(self) -> Option<&'static str> {
        match self {
            SystemSwitch::LoginItems => {
                Some("x-apple.systempreferences:com.apple.LoginItems-Settings.extension")
            }
            SystemSwitch::StartupApps => Some("ms-settings:startupapps"),
            SystemSwitch::DesktopTool => None,
        }
    }
}

/// The value of [`crate::Capabilities::launch_at_login`], without probing the session: it is fixed
/// per build, never blocks and starts no thread. Available on macOS, Linux and Windows, but never in
/// a test build (this crate's tests or feature `test-support`), so no test writes the user's login
/// items.
pub fn support() -> Support {
    let has_backend = cfg!(any(
        target_os = "macos",
        target_os = "linux",
        target_os = "windows"
    ));
    if has_backend && !cfg!(any(test, feature = "test-support")) {
        Support::Available
    } else {
        Support::Absent
    }
}

/// The file of the entry that starts the app at login, whether it exists or not; `None` on an OS
/// that keeps the entry in no file (Windows: a `Run` value in the registry). An error when the home
/// folder is unknown. Reads only the environment, also in a test build.
pub fn entry_file() -> Result<Option<PathBuf>> {
    #[cfg(target_os = "macos")]
    return crate::macos::login_item::path().map(Some);
    #[cfg(target_os = "linux")]
    return crate::linux::login_item::path().map(Some);
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    Ok(None)
}

/// Whether `error` proves that nothing is at the path asked for: it is missing, or one of its
/// parents is a plain file.
pub(crate) fn is_missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// The entry in the file `path`, read with `parse`; `None` when there is no file. A file that
/// is not UTF-8 is read as far as it is, so it shows as stale and is rewritten.
pub fn read_entry<T>(path: &Path, parse: fn(&str) -> T) -> Result<Option<T>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(parse(&String::from_utf8_lossy(&bytes)))),
        Err(error) if is_missing(&error) => Ok(None),
        Err(error) => Err(error).with_context(|| format!("cannot read {}", path.display())),
    }
}

/// Writes `text` to the file `path` in one step, creating its folder.
pub fn write_entry(path: &Path, text: &str) -> Result<()> {
    crate::owner_only::write_atomically(path, text.as_bytes())
}

/// Removes the file `path`; none there is no error.
pub fn remove_entry(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if !is_missing(&error) => {
            Err(error).with_context(|| format!("cannot remove {}", path.display()))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(program: &str) -> LoginCommand {
        LoginCommand {
            program: program.into(),
            args: vec!["--background".into()],
        }
    }

    fn entry(program: &str, enabled: bool) -> LoginEntry {
        LoginEntry {
            command: command(program),
            enabled,
        }
    }

    const APP: &str = "/Applications/Toolcrab.app/Contents/MacOS/toolcrab";

    #[test]
    fn the_state_tells_a_missing_a_current_a_stale_and_a_switched_off_entry_apart() {
        let wanted = command(APP);
        assert_eq!(LoginItem::of(None, &wanted), LoginItem::Off);
        assert_eq!(
            LoginItem::of(Some(&entry(APP, true)), &wanted),
            LoginItem::On { stale: false }
        );
        assert_eq!(
            LoginItem::of(Some(&entry("/Users/x/Downloads/toolcrab", true)), &wanted),
            LoginItem::On { stale: true },
            "moved app"
        );
        let mut other_args = entry(APP, true);
        other_args.command.args.clear();
        assert_eq!(
            LoginItem::of(Some(&other_args), &wanted),
            LoginItem::On { stale: true },
            "without the background argument"
        );
        assert_eq!(
            LoginItem::of(Some(&entry("/elsewhere", false)), &wanted),
            LoginItem::OffBySystem,
            "switched off wins over stale"
        );
        let mut empty = entry("", true);
        empty.command.args.clear();
        assert_eq!(
            LoginItem::of(Some(&empty), &wanted),
            LoginItem::On { stale: true },
            "an entry that could not be read"
        );
    }

    #[test]
    fn the_action_for_every_setting_and_state() {
        use LoginAction::*;
        let table = [
            (true, LoginItem::Off, Write),
            (true, LoginItem::On { stale: false }, Nothing),
            (true, LoginItem::On { stale: true }, Write),
            (true, LoginItem::OffBySystem, Nothing),
            (false, LoginItem::Off, Nothing),
            (false, LoginItem::On { stale: false }, Remove),
            (false, LoginItem::On { stale: true }, Remove),
            (false, LoginItem::OffBySystem, Remove),
        ];
        for (wanted, item, action) in table {
            assert_eq!(login_action(wanted, item), action, "{wanted} {item:?}");
            let recheck = if (wanted, item) == (true, LoginItem::Off) {
                Write
            } else {
                Nothing
            };
            assert_eq!(
                login_recheck_action(wanted, item),
                recheck,
                "a recheck writes only a missing entry: {wanted} {item:?}"
            );
        }
    }

    #[test]
    fn this_program_is_an_absolute_path_with_the_arguments_in_order() {
        let command = LoginCommand::this_program(&["--background", "x y"]).unwrap();
        assert!(
            command.program.is_absolute(),
            "{}",
            command.program.display()
        );
        assert_eq!(command.args, ["--background", "x y"]);
        assert!(command.program_text().is_ok());
    }

    #[test]
    fn only_a_program_that_is_a_file_now_may_be_written() {
        let command = command(APP);
        assert!(command.check_program(|path| path == Path::new(APP)).is_ok());
        let error = command.check_program(|_| false).unwrap_err();
        assert!(error.to_string().starts_with(APP), "{error}");
        assert_eq!(
            error.context("not written").downcast_ref(),
            Some(&ProgramProblem::Gone(APP.into())),
            "the kind is found under a context"
        );
        let replaced = LoginCommand {
            program: "/usr/bin/toolcrab (deleted)".into(),
            args: vec![],
        };
        assert!(
            replaced.check_program(Path::is_file).is_err(),
            "Linux: replaced while running"
        );
        let moved = LoginCommand {
            program: "/Applications/Gone.app/Contents/MacOS/toolcrab".into(),
            args: vec![],
        };
        assert!(
            moved.check_program(Path::is_file).is_err(),
            "macOS: moved while running"
        );
        let this = LoginCommand::this_program(&[]).unwrap();
        assert!(this.check_program(Path::is_file).is_ok(), "the test binary");
        let folder = LoginCommand {
            program: std::env::temp_dir(),
            args: vec![],
        };
        assert!(folder.check_program(Path::is_file).is_err(), "a folder");
    }

    #[test]
    fn the_entry_has_a_file_only_where_the_os_keeps_one() {
        let file = entry_file().unwrap();
        assert_eq!(
            file.is_some(),
            cfg!(any(target_os = "macos", target_os = "linux")),
            "Windows keeps a registry value"
        );
        if let Some(file) = file {
            let name = file.file_name().unwrap().to_str().unwrap();
            assert!(name.starts_with(ENTRY_ID), "{name}");
            assert!(file.is_absolute(), "{}", file.display());
        }
    }

    #[test]
    fn every_build_shares_the_release_entry() {
        assert_eq!(ENTRY_NAME, "Toolcrab");
        assert_eq!(ENTRY_ID, "org.toolcrab.Toolcrab");
        assert!(crate::APP_ID.starts_with(ENTRY_ID), "{}", crate::APP_ID);
    }

    #[cfg(unix)]
    #[test]
    fn a_path_that_is_not_unicode_cannot_be_written() {
        use std::os::unix::ffi::OsStrExt;
        let command = LoginCommand {
            program: std::ffi::OsStr::from_bytes(b"/usr/bin/tool\xffcrab").into(),
            args: vec![],
        };
        assert!(command.program_text().is_err());
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("toolcrab-login-item-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn parse_lines(text: &str) -> LoginEntry {
        let mut lines = text.lines();
        LoginEntry {
            command: LoginCommand {
                program: lines.next().unwrap_or_default().into(),
                args: lines.map(String::from).collect(),
            },
            enabled: true,
        }
    }

    #[test]
    fn an_entry_file_is_written_read_back_replaced_and_removed() {
        let dir = temp_dir("cycle");
        let path = dir.join("nested").join("org.toolcrab.Toolcrab.plist");
        assert_eq!(
            read_entry(&path, parse_lines).unwrap(),
            None,
            "no folder yet"
        );
        remove_entry(&path).unwrap();
        write_entry(&path, "/usr/bin/toolcrab\n--background").unwrap();
        assert_eq!(
            read_entry(&path, parse_lines).unwrap(),
            Some(entry("/usr/bin/toolcrab", true))
        );
        write_entry(&path, "/opt/toolcrab\n--background").unwrap();
        assert_eq!(
            read_entry(&path, parse_lines).unwrap(),
            Some(entry("/opt/toolcrab", true)),
            "replaced"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "the owner's only");
        }
        remove_entry(&path).unwrap();
        assert_eq!(read_entry(&path, parse_lines).unwrap(), None);
        remove_entry(&path).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_that_is_not_utf8_is_read_and_a_folder_in_its_place_is_an_error() {
        let dir = temp_dir("odd");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("entry");
        std::fs::write(&path, b"/usr/bin/tool\xffcrab").unwrap();
        let read = read_entry(&path, parse_lines).unwrap().unwrap();
        assert_eq!(
            read.command.program,
            PathBuf::from("/usr/bin/tool\u{fffd}crab")
        );
        let folder = dir.join("folder");
        std::fs::create_dir(&folder).unwrap();
        assert!(read_entry(&folder, parse_lines).is_err());
        assert!(remove_entry(&folder).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A path with a plain file where one of its parent folders should be.
    fn under_a_file(dir: &Path) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let file = dir.join("LaunchAgents");
        std::fs::write(&file, "a file").unwrap();
        file.join("org.toolcrab.Toolcrab.plist")
    }

    #[test]
    fn reading_under_a_plain_file_finds_no_entry() {
        let dir = temp_dir("read-under-file");
        let read = read_entry(&under_a_file(&dir), parse_lines);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(read.unwrap(), None);
    }

    #[test]
    fn removing_under_a_plain_file_is_no_error_and_keeps_that_file() {
        let dir = temp_dir("remove-under-file");
        let path = under_a_file(&dir);
        let removed = remove_entry(&path);
        let file = std::fs::read_to_string(path.parent().unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
        removed.unwrap();
        assert_eq!(file.unwrap(), "a file");
    }

    #[cfg(unix)]
    #[test]
    fn an_entry_in_a_folder_that_may_not_be_entered_is_an_error() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("locked");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("entry");
        let lock =
            |mode| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
        lock(0o000);
        let (read, removed) = (read_entry(&path, parse_lines), remove_entry(&path));
        lock(0o700);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(read.is_err(), "{read:?}");
        assert!(removed.is_err(), "{removed:?}");
    }

    #[test]
    fn a_test_build_never_offers_launch_at_login() {
        assert_eq!(support(), Support::Absent);
    }

    #[test]
    fn the_support_is_the_one_of_the_capabilities() {
        assert_eq!(support(), crate::capabilities().launch_at_login);
    }
}
