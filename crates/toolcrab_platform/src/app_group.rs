//! Which app a process belongs to, read from its executable path, so an app and its helpers
//! can be shown as one.

/// The app an executable lies in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppGroup<'a> {
    /// Same for every process of one app install (on macOS the outermost `.app` bundle path).
    pub key: &'a str,
    /// The app's name for a row label.
    pub name: &'a str,
    /// Whether the executable is the app's own main executable, not a helper.
    pub is_main: bool,
}

/// The app group of the executable at `path` on this OS; `None` outside an app, or where
/// the OS has no app layout to read yet.
pub fn app_group_of(path: &str) -> Option<AppGroup<'_>> {
    #[cfg(target_os = "macos")]
    return macos_app_group(path);

    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        None
    }
}

/// The macOS rule: the outermost `.app` bundle the path lies in, named after the bundle; the
/// main executable is `<bundle>/Contents/MacOS/<name>`.
pub fn macos_app_group(path: &str) -> Option<AppGroup<'_>> {
    let end = path.find(".app/")? + ".app".len();
    let bundle = &path[..end];
    let folder = bundle.rsplit('/').next().unwrap_or(bundle);
    let is_main = path[end..]
        .strip_prefix("/Contents/MacOS/")
        .is_some_and(|name| !name.is_empty() && !name.contains('/'));
    Some(AppGroup {
        key: bundle,
        name: folder.trim_end_matches(".app"),
        is_main,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bundle_is_the_outermost_app() {
        assert_eq!(
            macos_app_group("/Applications/A.app/Contents/B.app/Contents/MacOS/B").map(|g| g.key),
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
        assert_eq!(group.map(|g| g.name), Some("Web Browser"));
        assert_eq!(
            macos_app_group("Relative.app/Contents/MacOS/R").map(|g| g.name),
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
    fn only_macos_reads_app_bundles() {
        let path = "/Applications/A.app/Contents/MacOS/A";
        assert_eq!(app_group_of(path).is_some(), cfg!(target_os = "macos"));
    }
}
