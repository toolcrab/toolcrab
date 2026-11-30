//! The running macOS app bundle and what moving it needs of the OS: where it really is (App
//! Translocation hides that), whether its volume is read-only, the Trash, and whether another
//! process runs a bundle. Other systems have no app bundle: `None`, false or an error.

use std::path::{Path, PathBuf};

use anyhow::Result;

/// Where the running app bundle is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningBundle {
    /// The `….app` folder as this process sees it: a hidden copy when translocated.
    pub path: PathBuf,
    /// macOS runs it from a hidden read-only copy (App Translocation).
    pub translocated: bool,
    /// Where the user put it, when translocated and macOS tells it.
    pub original: Option<PathBuf>,
    /// The volume of `path` is mounted read-only.
    pub read_only_volume: bool,
}

impl RunningBundle {
    /// The place the user sees in Finder: the original of a translocated copy, else `path`;
    /// `None` when translocated and the original is unknown.
    pub fn place(&self) -> Option<&Path> {
        match (self.translocated, &self.original) {
            (false, _) => Some(&self.path),
            (true, original) => original.as_deref(),
        }
    }
}

/// The `….app` folder of the executable `exe` (`….app/Contents/MacOS/<name>`).
pub fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    let named = |path: &Path, name: &str| path.file_name().is_some_and(|n| n == name);
    let is_app = app.extension().is_some_and(|ext| ext == "app");
    (named(macos, "MacOS") && named(contents, "Contents") && is_app).then(|| app.to_path_buf())
}

/// The running app bundle; `None` outside one and on other systems.
pub fn running_bundle() -> Option<RunningBundle> {
    #[cfg(target_os = "macos")]
    return crate::macos::app_bundle::running_bundle();

    #[cfg(not(target_os = "macos"))]
    None
}

/// The volume of `path` is mounted read-only (a disk image).
pub fn read_only_volume(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    return crate::macos::app_bundle::read_only_volume(path);

    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        false
    }
}

/// Moves `path` to the user's Trash.
pub fn move_to_trash(path: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    return crate::macos::app_bundle::move_to_trash(path);

    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        Err(crate::Unsupported("the Trash").into())
    }
}

/// Another process runs the app `bundle_id` from the bundle at `bundle`.
pub fn bundle_running_at(bundle_id: &str, bundle: &Path) -> bool {
    #[cfg(target_os = "macos")]
    return crate::macos::app_bundle::bundle_running_at(bundle_id, bundle);

    #[cfg(not(target_os = "macos"))]
    {
        let _ = (bundle_id, bundle);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bundle_is_three_folders_up_from_the_executable() {
        assert_eq!(
            bundle_of(Path::new(
                "/Applications/Toolcrab.app/Contents/MacOS/toolcrab"
            )),
            Some(PathBuf::from("/Applications/Toolcrab.app"))
        );
        assert_eq!(
            bundle_of(Path::new(
                "/Volumes/Toolcrab 0.1.5/Toolcrab.app/Contents/MacOS/x"
            )),
            Some(PathBuf::from("/Volumes/Toolcrab 0.1.5/Toolcrab.app"))
        );
    }

    #[test]
    fn an_executable_outside_a_bundle_has_none() {
        for exe in [
            "/usr/local/bin/toolcrab",
            "/Applications/Toolcrab/Contents/MacOS/toolcrab",
            "/Applications/Toolcrab.app/Contents/toolcrab",
            "/Applications/Toolcrab.app/MacOS/Contents/toolcrab",
            "Contents/MacOS/toolcrab",
            "toolcrab",
            "",
        ] {
            assert_eq!(bundle_of(Path::new(exe)), None, "{exe:?}");
        }
    }

    fn running(translocated: bool, original: Option<&str>) -> RunningBundle {
        RunningBundle {
            path: "/private/var/folders/x/AppTranslocation/1/d/Toolcrab.app".into(),
            translocated,
            original: original.map(PathBuf::from),
            read_only_volume: translocated,
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_sealed_system_volume_is_read_only_and_the_temp_folder_is_not() {
        assert!(read_only_volume(Path::new("/System/Library")));
        assert!(!read_only_volume(&std::env::temp_dir()));
        assert!(!read_only_volume(Path::new("/no/such/place")));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_test_binary_is_not_in_a_bundle_and_no_folder_runs_an_unknown_app() {
        assert_eq!(running_bundle(), None);
        assert!(!bundle_running_at(
            "org.toolcrab.Toolcrab.none",
            &std::env::temp_dir()
        ));
    }

    #[test]
    fn the_place_is_the_original_of_a_translocated_copy() {
        let original = "/Users/me/Downloads/Toolcrab.app";
        assert_eq!(
            running(true, Some(original)).place(),
            Some(Path::new(original))
        );
        assert_eq!(running(true, None).place(), None);
        let plain = running(false, Some(original));
        assert_eq!(plain.place(), Some(plain.path.as_path()));
    }
}
