//! Which app a process belongs to, so an app and its helpers can be shown as one.

use crate::Pid;

/// The app a process belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppGroup {
    /// Same for every process of one app (on macOS the outermost `.app` bundle path, on Linux
    /// the desktop file id).
    pub key: String,
    /// The app's name for a row label.
    pub name: String,
    /// Whether the executable is the app's own main executable, not a helper.
    pub is_main: bool,
}

/// The app group of process `pid`, whose executable is at `path`: on macOS the bundle the path
/// lies in, on Linux the app the process itself names (its sandbox, systemd unit, launch or
/// executable; not a parent's). `None` outside an app or where the OS names no apps. Takes a
/// few file reads on Linux: cache it per process.
pub fn app_group_of(pid: Pid, path: Option<&str>) -> Option<AppGroup> {
    #[cfg(target_os = "macos")]
    {
        let _ = pid;
        macos_app_group(path?)
    }

    #[cfg(target_os = "linux")]
    {
        let _ = path;
        crate::linux::app_system::app_group(pid)
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (pid, path);
        None
    }
}

/// The macOS rule: the outermost `.app` bundle the path lies in, named after the bundle; the
/// main executable is `<bundle>/Contents/MacOS/<name>`.
pub fn macos_app_group(path: &str) -> Option<AppGroup> {
    let end = path.find(".app/")? + ".app".len();
    let bundle = &path[..end];
    let folder = bundle.rsplit('/').next().unwrap_or(bundle);
    let is_main = path[end..]
        .strip_prefix("/Contents/MacOS/")
        .is_some_and(|name| !name.is_empty() && !name.contains('/'));
    Some(AppGroup {
        key: bundle.to_owned(),
        name: folder.trim_end_matches(".app").to_owned(),
        is_main,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bundle_is_the_outermost_app() {
        assert_eq!(
            macos_app_group("/Applications/A.app/Contents/B.app/Contents/MacOS/B")
                .map(|g| g.key)
                .as_deref(),
            Some("/Applications/A.app")
        );
        assert_eq!(macos_app_group("/usr/bin/node"), None);
        assert_eq!(
            macos_app_group("/Applications/A.app"),
            None,
            "the bundle itself is no member"
        );
    }

    #[test]
    fn the_name_is_the_bundle_folder_without_the_extension() {
        let group = macos_app_group("/Applications/Web Browser.app/Contents/MacOS/Web Browser");
        assert_eq!(group.map(|g| g.name).as_deref(), Some("Web Browser"));
        assert_eq!(
            macos_app_group("Relative.app/Contents/MacOS/R")
                .map(|g| g.name)
                .as_deref(),
            Some("Relative"),
            "no leading slash"
        );
    }

    #[test]
    fn only_a_direct_child_of_contents_macos_is_the_main_executable() {
        let main = |path| macos_app_group(path).map(|g| g.is_main);
        assert_eq!(main("/A.app/Contents/MacOS/A"), Some(true));
        assert_eq!(main("/A.app/Contents/MacOS/"), Some(false), "no name");
        assert_eq!(main("/A.app/Contents/MacOS/sub/A"), Some(false), "nested");
        assert_eq!(
            main("/A.app/Contents/XPCServices/S.xpc/Contents/MacOS/S"),
            Some(false)
        );
        assert_eq!(
            main("/A.app/Contents/B.app/Contents/MacOS/B"),
            Some(false),
            "a nested app's executable is a helper of the outer one"
        );
    }

    #[test]
    fn macos_groups_by_the_path_and_without_one_there_is_no_group() {
        let path = Some("/Applications/A.app/Contents/MacOS/A");
        let found = app_group_of(Pid(u32::MAX), path);
        assert_eq!(found.is_some(), cfg!(target_os = "macos"));
        assert_eq!(app_group_of(Pid(u32::MAX), None), None);
    }
}
