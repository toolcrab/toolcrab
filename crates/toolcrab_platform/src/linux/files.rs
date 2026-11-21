//! Opening and showing files: `xdg-open` opens a file in its default app; the file manager's
//! `org.freedesktop.FileManager1` interface shows files selected, with `xdg-open` on their
//! folders where no file manager serves it. The commands are plain Rust, tested on every OS.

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

/// The folders of `paths`, each once, in order; a path without a folder adds none.
pub fn folders(paths: &[PathBuf]) -> Vec<&Path> {
    let mut folders: Vec<&Path> = Vec::new();
    for folder in paths.iter().filter_map(|path| path.parent()) {
        if !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    folders
}

#[cfg(target_os = "linux")]
mod os {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use anyhow::{Context, Result, bail, ensure};

    use crate::RevealTarget;

    const FILE_MANAGER: &str = "org.freedesktop.FileManager1";
    const FILE_MANAGER_PATH: &str = "/org/freedesktop/FileManager1";
    /// The longest a reveal waits for the file manager's answer.
    const SHOW_TIMEOUT: Duration = Duration::from_secs(2);

    pub(crate) fn open_file(path: &Path) -> Result<()> {
        crate::spawn_and_reap(super::xdg_open(path)).context("cannot run `xdg-open`")
    }

    pub(crate) fn reveal_files(paths: &[PathBuf]) -> Result<()> {
        ensure!(!paths.is_empty(), "no files to show");
        let uris: Vec<String> = paths
            .iter()
            .map(|path| super::super::selection::file_uri(path))
            .collect();
        match super::super::tray::within(SHOW_TIMEOUT, move || show_items(&uris)) {
            Some(Ok(())) => Ok(()),
            Some(Err(_)) => super::folders(paths).into_iter().try_for_each(open_file),
            None => bail!("the file manager did not answer within {SHOW_TIMEOUT:?}"),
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
pub(crate) use os::{open_file, reveal_files, reveal_in_file_manager};

#[cfg(test)]
mod tests {
    use super::*;

    fn args(command: &Command) -> Vec<&std::ffi::OsStr> {
        command.get_args().collect()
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
