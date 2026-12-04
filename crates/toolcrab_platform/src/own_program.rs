//! The path that starts this program again, for what is stored and run later: the login entry,
//! the user's apps-menu entry, the agents' MCP config. Inside a running AppImage the running
//! binary lives in a mount that goes away when the app exits, so the AppImage file is that path.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

/// The path that starts this program again: on Linux the AppImage it runs from, else the
/// running binary.
pub fn lasting_program() -> io::Result<PathBuf> {
    match own_appimage() {
        Some(path) => Ok(path),
        None => std::env::current_exe(),
    }
}

/// The AppImage file this program runs from, read from `$APPIMAGE` / `$APPDIR` and the running
/// binary (`appimage_program`); `None` outside one and on other systems.
pub fn own_appimage() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let appdir = std::env::var_os("APPDIR").map(|dir| {
        // The mount path in `$APPDIR` may run through a link; the running binary's path does not.
        std::fs::canonicalize(&dir).map_or(dir, PathBuf::into_os_string)
    });
    appimage_program(
        cfg!(target_os = "linux"),
        std::env::var_os("APPIMAGE").as_deref(),
        appdir.as_deref(),
        &exe,
        Path::is_file,
    )
}

/// The AppImage file that `appimage` (`$APPIMAGE`) names, when `linux`, it is an absolute path
/// to a file (`is_file`) and the running binary `exe` lies inside the AppImage's mount `appdir`
/// (`$APPDIR`). Both variables are inherited by every process an AppImage starts, so without
/// the mount check another AppImage's file would pass for ours. `None` means the running binary
/// is the path.
pub fn appimage_program(
    linux: bool,
    appimage: Option<&OsStr>,
    appdir: Option<&OsStr>,
    exe: &Path,
    is_file: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let path = Path::new(appimage.filter(|_| linux)?);
    let mount = Path::new(appdir?);
    let runs_inside = mount.is_absolute() && mount.parent().is_some() && exe.starts_with(mount);
    (runs_inside && path.is_absolute() && is_file(path)).then(|| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    const APPIMAGE: &str = "/home/ann/Apps/Toolcrab-x86_64.AppImage";
    #[cfg(unix)]
    const MOUNT: &str = "/tmp/.mount_ToolcrXyz";
    #[cfg(unix)]
    const EXE: &str = "/tmp/.mount_ToolcrXyz/usr/bin/toolcrab";
    #[cfg(windows)]
    const APPIMAGE: &str = r"C:\Apps\Toolcrab-x86_64.AppImage";
    #[cfg(windows)]
    const MOUNT: &str = r"C:\Temp\.mount_ToolcrXyz";
    #[cfg(windows)]
    const EXE: &str = r"C:\Temp\.mount_ToolcrXyz\usr\bin\toolcrab";

    fn pick(linux: bool, value: Option<&str>, exists: bool) -> Option<PathBuf> {
        pick_in(value, Some(MOUNT), EXE, linux, exists)
    }

    fn pick_in(
        value: Option<&str>,
        mount: Option<&str>,
        exe: &str,
        linux: bool,
        exists: bool,
    ) -> Option<PathBuf> {
        appimage_program(
            linux,
            value.map(OsStr::new),
            mount.map(OsStr::new),
            Path::new(exe),
            |_| exists,
        )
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

    #[cfg(unix)]
    #[test]
    fn an_appimage_inherited_from_another_app_is_not_ours() {
        let other = Some("/home/ann/Apps/Editor.AppImage");
        let other_mount = Some("/tmp/.mount_EditorAb");
        // A .deb build started from inside another AppImage's process tree.
        assert_eq!(
            pick_in(other, other_mount, "/usr/bin/toolcrab", true, true),
            None
        );
        // Another mount whose name only begins like ours.
        assert_eq!(
            pick_in(other, Some("/tmp/.mount_Toolcr"), EXE, true, true),
            None,
            "a name prefix is not a folder"
        );
        // Only `$APPIMAGE` inherited, `$APPDIR` missing or unusable.
        assert_eq!(pick_in(other, None, "/usr/bin/toolcrab", true, true), None);
        assert_eq!(
            pick_in(Some(APPIMAGE), None, EXE, true, true),
            None,
            "no mount"
        );
        assert_eq!(
            pick_in(Some(APPIMAGE), Some(""), EXE, true, true),
            None,
            "empty mount"
        );
        assert_eq!(
            pick_in(
                Some(APPIMAGE),
                Some("tmp/.mount_ToolcrXyz"),
                "tmp/.mount_ToolcrXyz/usr/bin/toolcrab",
                true,
                true
            ),
            None,
            "relative mount"
        );
        assert_eq!(
            pick_in(Some(APPIMAGE), Some("/"), "/usr/bin/toolcrab", true, true),
            None,
            "the root holds every program"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_running_binary_anywhere_inside_the_mount_counts() {
        let ours = Some(PathBuf::from(APPIMAGE));
        assert_eq!(pick_in(Some(APPIMAGE), Some(MOUNT), EXE, true, true), ours);
        assert_eq!(
            pick_in(
                Some(APPIMAGE),
                Some("/tmp/.mount_ToolcrXyz/"),
                EXE,
                true,
                true
            ),
            ours,
            "trailing slash"
        );
        assert_eq!(
            pick_in(
                Some(APPIMAGE),
                Some(MOUNT),
                "/tmp/.mount_ToolcrXyz/AppRun",
                true,
                true
            ),
            ours,
            "binary at the mount's top"
        );
    }

    #[test]
    fn a_folder_is_not_an_appimage() {
        let folder = std::env::temp_dir();
        let folder = folder.as_os_str();
        assert_eq!(
            appimage_program(
                true,
                Some(folder),
                Some(OsStr::new(MOUNT)),
                Path::new(EXE),
                Path::is_file
            ),
            None
        );
    }

    #[test]
    fn outside_an_appimage_the_path_is_the_running_binary() {
        if std::env::var_os("APPIMAGE").is_none() {
            assert_eq!(own_appimage(), None);
            assert_eq!(lasting_program().unwrap(), std::env::current_exe().unwrap());
        }
    }
}
