//! Programs found on `PATH`, and the terminal: `xdg-terminal-exec`, else Debian's
//! `x-terminal-emulator`, started in the home folder. The lookup is plain Rust, tested on
//! every OS.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The terminal launchers, preferred first.
pub const TERMINALS: [&str; 2] = ["xdg-terminal-exec", "x-terminal-emulator"];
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

    pub(crate) fn terminal_support() -> crate::Support {
        match find(&super::TERMINALS) {
            Some(_) => crate::Support::Available,
            None => crate::Support::Absent,
        }
    }

    pub(crate) fn open_terminal() -> Result<()> {
        let program = find(&super::TERMINALS).ok_or(crate::Unsupported("opening a terminal"))?;
        let home = crate::dirs::absolute(&env, "HOME");
        crate::spawn_and_reap(super::terminal_command(&program, home))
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
