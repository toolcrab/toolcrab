//! Programs found on `PATH`, and the terminal: the user's `$TERMINAL`, else `xdg-terminal-exec`,
//! Debian's `x-terminal-emulator` or a common terminal app, started in the home folder. The
//! lookup is plain Rust, tested on every OS.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The terminal launchers, then the common terminal apps, preferred first. Each opens a window
/// with the user's shell when started without arguments.
pub const TERMINALS: [&str; 16] = [
    "xdg-terminal-exec",
    "x-terminal-emulator",
    "kgx",
    "gnome-terminal",
    "konsole",
    "xfce4-terminal",
    "mate-terminal",
    "lxterminal",
    "qterminal",
    "tilix",
    "terminator",
    "alacritty",
    "kitty",
    "foot",
    "wezterm",
    "xterm",
];
/// The search path where `PATH` is unset or empty.
const DEFAULT_PATH: &str = "/usr/local/bin:/usr/bin:/bin";

/// The first of `names` (in their order) that `is_executable` finds in a folder of `path` (a
/// `PATH` value; relative folders are skipped).
pub fn find_program(
    names: &[&str],
    path: Option<&str>,
    is_executable: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let path = path.filter(|path| !path.is_empty()).unwrap_or(DEFAULT_PATH);
    names.iter().find_map(|name| {
        path.split(':')
            .filter(|dir| dir.starts_with('/'))
            .map(|dir| Path::new(dir).join(name))
            .find(|candidate| is_executable(candidate))
    })
}

/// The terminal to open: `chosen` (`$TERMINAL`: a name looked up on `path`, or an absolute
/// path) when `is_executable` finds it, else the first of [`TERMINALS`] on `path`. A `chosen`
/// with arguments or a relative folder is passed over, as it cannot be run without a shell.
pub fn find_terminal(
    chosen: Option<&str>,
    path: Option<&str>,
    is_executable: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let chosen = chosen
        .map(str::trim)
        .filter(|name| !name.is_empty() && !name.contains(char::is_whitespace));
    let picked = chosen.and_then(|name| {
        if name.starts_with('/') {
            Some(PathBuf::from(name)).filter(|program| is_executable(program))
        } else if name.contains('/') {
            None
        } else {
            find_program(&[name], path, &is_executable)
        }
    });
    picked.or_else(|| find_program(&TERMINALS, path, &is_executable))
}

/// `program` without arguments in `home` (else this process's folder), without Toolcrab's
/// input and output.
pub fn terminal_command(program: &Path, home: Option<PathBuf>) -> Command {
    let mut command = Command::new(program);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(home) = home {
        command.current_dir(home);
    }
    command
}

#[cfg(target_os = "linux")]
mod os {
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    use anyhow::{Context, Result};

    fn env(name: &str) -> Option<String> {
        std::env::var(name).ok()
    }

    fn is_executable(path: &Path) -> bool {
        std::fs::metadata(path)
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    }

    /// The first of `names` on this process's `PATH`.
    pub(crate) fn find(names: &[&str]) -> Option<PathBuf> {
        super::find_program(names, env("PATH").as_deref(), is_executable)
    }

    fn terminal() -> Option<PathBuf> {
        super::find_terminal(
            env("TERMINAL").as_deref(),
            env("PATH").as_deref(),
            is_executable,
        )
    }

    pub(crate) fn terminal_support() -> crate::Support {
        match terminal() {
            Some(_) => crate::Support::Available,
            None => crate::Support::Absent,
        }
    }

    pub(crate) fn open_terminal() -> Result<()> {
        let program = terminal().ok_or(crate::Unsupported("opening a terminal"))?;
        let home = crate::dirs::absolute(&env, "HOME");
        super::super::launch(super::terminal_command(&program, home))
            .with_context(|| format!("cannot run `{}`", program.display()))
    }
}

#[cfg(target_os = "linux")]
pub(crate) use os::{find, open_terminal, terminal_support};

#[cfg(test)]
mod tests {
    use super::*;

    fn installed<'a>(paths: &'a [&'a str]) -> impl Fn(&Path) -> bool + 'a {
        move |candidate| paths.iter().any(|path| Path::new(path) == candidate)
    }

    #[test]
    fn the_preferred_name_wins_wherever_it_is_on_the_path() {
        let both = installed(&["/usr/bin/x-terminal-emulator", "/opt/bin/xdg-terminal-exec"]);
        assert_eq!(
            find_program(&TERMINALS, Some("/usr/bin:/opt/bin"), both),
            Some(PathBuf::from("/opt/bin/xdg-terminal-exec"))
        );
        let fallback = installed(&["/usr/bin/x-terminal-emulator"]);
        assert_eq!(
            find_program(&TERMINALS, Some("/usr/bin:/opt/bin"), fallback),
            Some(PathBuf::from("/usr/bin/x-terminal-emulator"))
        );
    }

    #[test]
    fn the_first_folder_holding_a_name_wins() {
        let twice = installed(&["/a/xdg-terminal-exec", "/b/xdg-terminal-exec"]);
        assert_eq!(
            find_program(&TERMINALS, Some("/b:/a"), &twice),
            Some(PathBuf::from("/b/xdg-terminal-exec"))
        );
        assert_eq!(
            find_program(&TERMINALS, Some("/a:/b"), &twice),
            Some(PathBuf::from("/a/xdg-terminal-exec"))
        );
    }

    #[test]
    fn relative_and_empty_folders_are_skipped_and_no_path_searches_the_default() {
        let relative = installed(&["bin/xdg-terminal-exec", "/xdg-terminal-exec"]);
        assert_eq!(find_program(&TERMINALS, Some("bin:.::"), &relative), None);
        let usr = installed(&["/usr/bin/x-terminal-emulator"]);
        assert_eq!(
            find_program(&TERMINALS, None, &usr),
            Some(PathBuf::from("/usr/bin/x-terminal-emulator"))
        );
        assert_eq!(
            find_program(&TERMINALS, Some(""), &usr),
            Some(PathBuf::from("/usr/bin/x-terminal-emulator")),
            "an empty PATH is unset"
        );
        assert_eq!(find_program(&TERMINALS, Some("/opt/bin"), &usr), None);
        assert_eq!(find_program(&[], Some("/usr/bin"), &usr), None);
    }

    #[test]
    fn the_users_terminal_comes_first_by_name_or_absolute_path() {
        let path = Some("/usr/bin:/opt/bin");
        let both = installed(&["/usr/bin/xdg-terminal-exec", "/opt/bin/alacritty"]);
        assert_eq!(
            find_terminal(Some("alacritty"), path, &both),
            Some(PathBuf::from("/opt/bin/alacritty"))
        );
        assert_eq!(
            find_terminal(Some(" alacritty\n"), path, &both),
            Some(PathBuf::from("/opt/bin/alacritty")),
            "trimmed"
        );
        let elsewhere = installed(&["/home/me/bin/st", "/usr/bin/xdg-terminal-exec"]);
        assert_eq!(
            find_terminal(Some("/home/me/bin/st"), path, &elsewhere),
            Some(PathBuf::from("/home/me/bin/st")),
            "an absolute path off PATH"
        );
    }

    #[test]
    fn a_users_terminal_not_found_or_not_runnable_falls_back_to_the_list() {
        let path = Some("/usr/bin");
        let launcher = installed(&["/usr/bin/xdg-terminal-exec", "/usr/bin/kitty"]);
        let fallback = Some(PathBuf::from("/usr/bin/xdg-terminal-exec"));
        for chosen in [
            None,
            Some(""),
            Some("   "),
            Some("missing"),
            Some("/usr/local/bin/kitty"),
            Some("bin/kitty"),
            Some("kitty --single-instance"),
        ] {
            assert_eq!(
                find_terminal(chosen, path, &launcher),
                fallback,
                "{chosen:?}"
            );
        }
    }

    #[test]
    fn without_a_launcher_a_common_terminal_app_is_found_and_xterm_is_the_last_resort() {
        let path = Some("/usr/bin");
        let arch = installed(&["/usr/bin/xterm", "/usr/bin/alacritty"]);
        assert_eq!(
            find_terminal(None, path, &arch),
            Some(PathBuf::from("/usr/bin/alacritty"))
        );
        let fedora_kde = installed(&["/usr/bin/konsole"]);
        assert_eq!(
            find_terminal(None, path, &fedora_kde),
            Some(PathBuf::from("/usr/bin/konsole"))
        );
        let bare = installed(&["/usr/bin/xterm"]);
        assert_eq!(
            find_terminal(None, path, &bare),
            Some(PathBuf::from("/usr/bin/xterm"))
        );
        assert_eq!(find_terminal(None, path, installed(&[])), None);
        assert_eq!(TERMINALS[..2], ["xdg-terminal-exec", "x-terminal-emulator"]);
        assert_eq!(TERMINALS.last(), Some(&"xterm"));
    }

    #[test]
    fn the_terminal_starts_in_home_without_arguments() {
        let command = terminal_command(
            Path::new("/usr/bin/xdg-terminal-exec"),
            Some(PathBuf::from("/home/someone")),
        );
        assert_eq!(command.get_program(), "/usr/bin/xdg-terminal-exec");
        assert_eq!(command.get_args().count(), 0);
        assert_eq!(command.get_current_dir(), Some(Path::new("/home/someone")));
        let no_home = terminal_command(Path::new("/usr/bin/x-terminal-emulator"), None);
        assert_eq!(no_home.get_current_dir(), None);
    }
}
