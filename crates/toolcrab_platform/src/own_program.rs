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
/// binary ([`appimage_program`]); `None` outside one and on other systems.
///
/// Decision record: `docs/adr/0015-running-program-path.md`.
pub fn own_appimage() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    appimage_program(
        cfg!(target_os = "linux"),
        std::env::var_os("APPIMAGE").as_deref(),
        appdir().as_deref().map(Path::as_os_str),
        &exe,
        Path::is_file,
    )
}

/// `$APPDIR` with its links resolved: the mount of the AppImage that started this process or one
/// of its parents.
pub(crate) fn appdir() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("APPDIR")?);
    Some(std::fs::canonicalize(&dir).unwrap_or(dir))
}

/// Whether `program` is a file now that is still there after this process ends
/// ([`in_lost_appimage`]).
pub(crate) fn is_lasting_file(program: &Path) -> bool {
    let lost = cfg!(target_os = "linux") && in_lost_appimage(program, appdir().as_deref());
    program.is_file() && !lost
}

/// Whether `program`, a path from [`lasting_program`], lies in the AppImage mount `mount`
/// ([`appdir`]). That path is the AppImage file while there is one, so a program in the mount
/// means that the file is gone, and the mount goes away with the process.
///
/// Decision record: `docs/adr/0015-running-program-path.md`.
pub(crate) fn in_lost_appimage(program: &Path, mount: Option<&Path>) -> bool {
    mount.is_some_and(|dir| dir.parent().is_some() && program.starts_with(dir))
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
        assert_eq!(
            pick_in(other, other_mount, "/usr/bin/toolcrab", true, true),
            None
        );
        assert_eq!(
            pick_in(other, Some("/tmp/.mount_Toolcr"), EXE, true, true),
            None,
            "a name prefix is not a folder"
        );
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

    #[cfg(unix)]
    #[test]
    fn only_a_program_in_the_mount_of_a_gone_appimage_is_lost() {
        let lost = |appimage: Option<&str>, mount: Option<&str>, exe: &str, exists: bool| {
            let program =
                pick_in(appimage, mount, exe, true, exists).unwrap_or_else(|| PathBuf::from(exe));
            in_lost_appimage(&program, mount.map(Path::new))
        };
        let deb = "/usr/bin/toolcrab";
        let other = Some("/home/ann/Apps/Editor.AppImage");
        let other_mount = Some("/tmp/.mount_EditorAb");
        assert!(
            lost(Some(APPIMAGE), Some(MOUNT), EXE, false),
            "the AppImage file is gone"
        );
        assert!(
            !lost(Some(APPIMAGE), Some(MOUNT), EXE, true),
            "the AppImage file is there"
        );
        for exists in [true, false] {
            assert!(!lost(other, other_mount, deb, exists), "another AppImage");
            assert!(
                !lost(other, Some("/tmp/.mount_Toolcr"), EXE, exists),
                "a name prefix is not a folder"
            );
            assert!(!lost(None, None, deb, exists), "no AppImage");
            assert!(
                !lost(Some(APPIMAGE), Some("/"), deb, exists),
                "the root holds every program"
            );
            assert!(!lost(Some(APPIMAGE), Some(""), deb, exists), "empty mount");
        }
    }

    #[test]
    fn a_lasting_file_is_a_file_that_is_there() {
        assert!(is_lasting_file(&std::env::current_exe().unwrap()));
        assert!(!is_lasting_file(&std::env::temp_dir()), "a folder");
        assert!(!is_lasting_file(Path::new("/nowhere/toolcrab")), "gone");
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
