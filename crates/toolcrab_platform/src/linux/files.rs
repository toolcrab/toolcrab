//! Opening and showing files: `xdg-open` opens a file in its default app; the file manager's
//! `org.freedesktop.FileManager1` interface shows files selected, with `xdg-open` on their
//! folders where no file manager serves it; `xdg-open` opens URLs too. The commands are plain
//! Rust, tested on every OS.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// `xdg-open target`, without Toolcrab's input and output.
pub fn xdg_open(target: &Path) -> Command {
    let mut command = Command::new("xdg-open");
    command
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

/// Whether `url` starts with a URI scheme (RFC 3986), so `xdg-open` takes it as a URL, never
/// as an option or a file.
pub fn has_scheme(url: &str) -> bool {
    let Some((scheme, _)) = url.split_once(':') else {
        return false;
    };
    let mut chars = scheme.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && chars.all(|next| next.is_ascii_alphanumeric() || "+-.".contains(next))
}

/// The folders of `paths`, each once, in order; a path without a folder adds none.
pub fn folders(paths: &[PathBuf]) -> Vec<&Path> {
    crate::files_by_folder(paths)
        .into_iter()
        .map(|(folder, _)| folder)
        .collect()
}

/// Whether a reveal opens the files' folders instead, after the file manager's `answer` to
/// `ShowItems`: only a refusal does. No answer in time (`None`) counts as shown: the call is
/// still on its way and a file manager that starts slowly opens the window when it gets it.
pub fn reveal_falls_back<E>(answer: &Option<Result<(), E>>) -> bool {
    matches!(answer, Some(Err(_)))
}

#[cfg(target_os = "linux")]
mod os {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use anyhow::{Context, Result, ensure};

    use crate::RevealTarget;

    const FILE_MANAGER: &str = "org.freedesktop.FileManager1";
    const FILE_MANAGER_PATH: &str = "/org/freedesktop/FileManager1";
    /// The longest a reveal waits for the file manager's answer.
    const SHOW_TIMEOUT: Duration = Duration::from_secs(2);

    pub(crate) fn open_file(path: &Path) -> Result<()> {
        super::super::launch(super::xdg_open(path)).context("cannot run `xdg-open`")
    }

    pub(crate) fn open_url(url: &str) -> Result<()> {
        ensure!(super::has_scheme(url), "not a URL: {url}");
        super::super::launch(super::xdg_open(Path::new(url))).context("cannot run `xdg-open`")
    }

    pub(crate) fn reveal_files(paths: &[PathBuf]) -> Result<()> {
        ensure!(!paths.is_empty(), "no files to show");
        let uris: Vec<String> = paths
            .iter()
            .map(|path| super::super::selection::file_uri(path))
            .collect();
        let answer = super::super::tray::within(SHOW_TIMEOUT, move || {
            let shown = show_items(&uris);
            if let Err(error) = &shown {
                log::warn!("the file manager cannot show the files: {error}");
            }
            shown
        });
        if answer.is_none() {
            log::info!("the file manager did not answer within {SHOW_TIMEOUT:?}; still waiting");
        }
        if super::reveal_falls_back(&answer) {
            super::folders(paths).into_iter().try_for_each(open_file)
        } else {
            Ok(())
        }
    }

    pub(crate) fn reveal_in_file_manager(path: &Path) -> Result<()> {
        match crate::reveal_target(path, Path::exists)? {
            RevealTarget::Select(path) => reveal_files(&[path.to_path_buf()]),
            RevealTarget::OpenFolder(folder) => open_file(folder),
        }
    }

    fn show_items(uris: &[String]) -> zbus::Result<()> {
        let connection = zbus::blocking::Connection::session()?;
        connection.call_method(
            Some(FILE_MANAGER),
            FILE_MANAGER_PATH,
            Some(FILE_MANAGER),
            "ShowItems",
            &(uris, ""),
        )?;
        Ok(())
    }
}

#[cfg(target_os = "linux")]
pub(crate) use os::{open_file, open_url, reveal_files, reveal_in_file_manager};

#[cfg(test)]
mod tests {
    use super::*;

    fn args(command: &Command) -> Vec<&std::ffi::OsStr> {
        command.get_args().collect()
    }

    #[test]
    fn only_a_refusal_from_the_file_manager_opens_the_folders() {
        assert!(!reveal_falls_back::<String>(&Some(Ok(()))), "shown");
        assert!(
            reveal_falls_back(&Some(Err("no such interface"))),
            "refused: the folders open instead"
        );
        assert!(
            !reveal_falls_back::<String>(&None),
            "no answer in time: still on its way, so no second window and no error"
        );
    }

    #[test]
    fn xdg_open_gets_the_path_as_one_argument_whatever_it_holds() {
        for path in [
            "/a",
            "/home/u/a b; rm -rf ~.png",
            "/-flag",
            "/$(x)/`y`/'q\"",
        ] {
            let command = xdg_open(Path::new(path));
            assert_eq!(command.get_program(), "xdg-open");
            assert_eq!(args(&command), [std::ffi::OsStr::new(path)], "{path}");
        }
    }

    #[test]
    fn the_opener_gets_the_hidden_wayland_display_back_and_keeps_the_rest() {
        use std::ffi::OsStr;

        let url = "https://brew.sh";
        let restored = super::super::with_session_display(
            xdg_open(Path::new(url)),
            Some(OsStr::new("wayland-0")),
        );
        assert_eq!(restored.get_program(), "xdg-open");
        assert_eq!(args(&restored), [OsStr::new(url)]);
        let envs: Vec<_> = restored.get_envs().collect();
        assert_eq!(
            envs,
            [(OsStr::new("WAYLAND_DISPLAY"), Some(OsStr::new("wayland-0")))],
            "only the display is set; nothing is cleared or removed"
        );

        let untouched = super::super::with_session_display(xdg_open(Path::new(url)), None);
        assert_eq!(
            untouched.get_envs().count(),
            0,
            "nothing hidden: inherited as is"
        );
        assert_eq!(args(&untouched), [OsStr::new(url)]);
    }

    #[test]
    fn only_a_url_with_a_scheme_is_opened() {
        for url in [
            "https://brew.sh",
            "http://x",
            "mailto:someone@example.com",
            "x-scheme+v1.2:rest",
            "A:",
        ] {
            assert!(has_scheme(url), "{url}");
        }
        for not_url in [
            "",
            "brew.sh",
            "-https://x",
            "--help",
            "/path/with:colon",
            "1http://x",
            ":nothing",
            "ht tp://x",
            "ht_tp://x",
            "./a:b",
        ] {
            assert!(!has_scheme(not_url), "{not_url}");
        }
    }

    #[test]
    fn each_folder_is_opened_once_in_order() {
        let paths = |list: &[&str]| list.iter().map(PathBuf::from).collect::<Vec<_>>();
        assert_eq!(folders(&[]), Vec::<&Path>::new());
        assert_eq!(folders(&paths(&["/a/x"])), [Path::new("/a")]);
        assert_eq!(
            folders(&paths(&["/b/x", "/a/y", "/b/z", "/a/b/c"])),
            [Path::new("/b"), Path::new("/a"), Path::new("/a/b")]
        );
        assert_eq!(folders(&paths(&["/"])), Vec::<&Path>::new(), "no folder");
        assert_eq!(folders(&paths(&["/x"])), [Path::new("/")]);
    }
}
