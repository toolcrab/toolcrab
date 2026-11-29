//! The path that starts this program again, for what is stored and run later: the login entry,
//! the user's apps-menu entry, the agents' MCP config. Inside a running AppImage the running
//! binary lives in a mount that goes away when the app exits, so the AppImage file is that path.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

/// The path that starts this program again: on Linux the AppImage it runs from (`$APPIMAGE`),
/// else the running binary.
pub fn lasting_program() -> io::Result<PathBuf> {
    let appimage = std::env::var_os("APPIMAGE");
    match appimage_program(
        cfg!(target_os = "linux"),
        appimage.as_deref(),
        Path::is_file,
    ) {
        Some(path) => Ok(path),
        None => std::env::current_exe(),
    }
}

/// The AppImage file that `appimage` (`$APPIMAGE`) names, when `linux` and it is an absolute
/// path to a file (`is_file`); `None` means the running binary is the path.
pub fn appimage_program(
    linux: bool,
    appimage: Option<&OsStr>,
    is_file: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let path = Path::new(appimage.filter(|_| linux)?);
    (path.is_absolute() && is_file(path)).then(|| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    const APPIMAGE: &str = "/home/ann/Apps/Toolcrab-x86_64.AppImage";
    #[cfg(windows)]
    const APPIMAGE: &str = r"C:\Apps\Toolcrab-x86_64.AppImage";

    fn pick(linux: bool, value: Option<&str>, exists: bool) -> Option<PathBuf> {
        appimage_program(linux, value.map(OsStr::new), |_| exists)
    }

    #[test]
    fn an_absolute_appimage_that_is_there_is_the_path_on_linux() {
        assert_eq!(
            pick(true, Some(APPIMAGE), true),
            Some(PathBuf::from(APPIMAGE))
        );
    }

    #[test]
    fn anything_else_leaves_the_running_binary() {
        assert_eq!(pick(true, None, true), None, "not in an AppImage");
        assert_eq!(pick(true, Some(""), true), None, "empty");
        assert_eq!(
            pick(true, Some("Toolcrab.AppImage"), true),
            None,
            "relative"
        );
        assert_eq!(
            pick(true, Some("./Apps/x.AppImage"), true),
            None,
            "relative"
        );
        assert_eq!(pick(true, Some(APPIMAGE), false), None, "moved or deleted");
        assert_eq!(pick(false, Some(APPIMAGE), true), None, "not Linux");
    }

    #[test]
    fn a_folder_is_not_an_appimage() {
        let folder = std::env::temp_dir();
        let folder = folder.as_os_str();
        assert_eq!(appimage_program(true, Some(folder), Path::is_file), None);
    }

    #[test]
    fn outside_an_appimage_the_path_is_the_running_binary() {
        if std::env::var_os("APPIMAGE").is_none() {
            assert_eq!(lasting_program().unwrap(), std::env::current_exe().unwrap());
        }
    }
}
