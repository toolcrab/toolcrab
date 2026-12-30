//! App icons as PNG bytes, apps by bundle id, and opening URLs.

use objc2::rc::{Retained, autoreleasepool};
use objc2_app_kit::{
    NSApplicationActivationPolicy, NSBitmapImageFileType, NSBitmapImageRep, NSRunningApplication,
    NSWorkspace,
};
use objc2_foundation::{NSDictionary, NSString, NSURL};

use crate::AppId;
use crate::InstalledApp;
use crate::Pid;
use crate::audio::AppInfo;

/// The icon of the running app `pid`, as PNG, in the size closest to `pixels` (at least that
/// big when available).
pub(crate) fn app_icon_png(pid: Pid, pixels: u32) -> Option<Vec<u8>> {
    let pid = i32::try_from(pid).ok()?;
    autoreleasepool(|_| {
        let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?;
        let icon = app.icon()?;
        image_png(&icon, pixels)
    })
}

/// The installed app with `bundle_id`: the running app's name (else the app file's), and its
/// icon in the size closest to `pixels`.
pub(crate) fn installed_app(bundle_id: &str, pixels: u32) -> Option<InstalledApp> {
    autoreleasepool(|_| {
        let id = NSString::from_str(bundle_id);
        let path = app_url(bundle_id)?.path()?.to_string();
        let running = NSRunningApplication::runningApplicationsWithBundleIdentifier(&id);
        let name = running
            .iter()
            .find_map(|app| app.localizedName())
            .map(|name| name.to_string())
            .or_else(|| app_file_name(&path))?;
        let icon = NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(&path));
        Some(InstalledApp {
            name,
            icon_png: image_png(&icon, pixels),
        })
    })
}

/// Where the app with `bundle_id` is installed.
pub(super) fn app_url(bundle_id: &str) -> Option<Retained<NSURL>> {
    NSWorkspace::sharedWorkspace()
        .URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle_id))
}

/// `Safari` for `/Applications/Safari.app`.
fn app_file_name(path: &str) -> Option<String> {
    let name = std::path::Path::new(path).file_stem()?.to_str()?;
    (!name.is_empty()).then(|| name.to_string())
}

/// The running regular apps (with a Dock icon) that have a bundle id.
pub(crate) fn running_apps() -> Vec<AppInfo> {
    autoreleasepool(|_| {
        NSWorkspace::sharedWorkspace()
            .runningApplications()
            .iter()
            .filter(|app| app.activationPolicy() == NSApplicationActivationPolicy::Regular)
            .filter_map(|app| {
                let bundle_id = app.bundleIdentifier()?.to_string();
                let name = app
                    .localizedName()
                    .map_or_else(|| bundle_id.clone(), |name| name.to_string());
                Some(AppInfo {
                    pid: Pid::try_from(app.processIdentifier()).ok()?,
                    app_id: Some(AppId::bundle(bundle_id)),
                    name,
                })
            })
            .collect()
    })
}

pub(crate) fn frontmost_app() -> Option<AppId> {
    autoreleasepool(|_| {
        let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
        Some(AppId::bundle(app.bundleIdentifier()?.to_string()))
    })
}

/// `image` as PNG, from the bitmap closest to `pixels` wide (at least that big when there is
/// one).
pub(crate) fn image_png(image: &objc2_app_kit::NSImage, pixels: u32) -> Option<Vec<u8>> {
    autoreleasepool(|_| {
        let tiff = image.TIFFRepresentation()?;
        let reps = NSBitmapImageRep::imageRepsWithData(&tiff);
        let sizes: Vec<i64> = reps.iter().map(|rep| rep.pixelsWide() as i64).collect();
        let index = crate::best_size(&sizes, i64::from(pixels))?;
        let rep = reps
            .objectAtIndex(index)
            .downcast::<NSBitmapImageRep>()
            .ok()?;
        // SAFETY: an empty properties dictionary is valid for every file type.
        let png = unsafe {
            rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
        }?;
        Some(png.to_vec())
    })
}

/// Opens `url` with the system (for example a System Settings pane); an error when `open` cannot
/// start or fails within [`crate::launch::OPEN_WAIT`].
pub(crate) fn open_url(url: &str) -> anyhow::Result<()> {
    use anyhow::Context;

    crate::spawn_detached_and_check(open_command(url), crate::launch::OPEN_WAIT)
        .with_context(|| format!("`open` failed for {url}"))
}

/// Opens `path` in its default app; an error when `open` fails within [`crate::launch::OPEN_WAIT`].
pub(crate) fn open_file(path: &std::path::Path) -> anyhow::Result<()> {
    crate::spawn_detached_and_check(open_command(path), crate::launch::OPEN_WAIT)
}

/// Opens a folder or an app. Returns once `open` started; its failure is only logged.
pub(crate) fn start_open(path: &std::path::Path) -> anyhow::Result<()> {
    crate::spawn_and_reap(open_command(path))
}

/// `open target`. The path or URL is one argument, never parsed by a shell.
fn open_command(target: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    let mut command = std::process::Command::new("/usr/bin/open");
    command.arg(target);
    command
}

/// Shows `paths` selected in Finder. Returns once `open -R` started.
pub(crate) fn reveal_files(paths: &[std::path::PathBuf]) -> anyhow::Result<()> {
    anyhow::ensure!(!paths.is_empty(), "no files to show");
    let mut command = std::process::Command::new("/usr/bin/open");
    command.arg("-R").args(paths);
    crate::spawn_and_reap(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_pid_has_no_icon() {
        assert_eq!(app_icon_png(Pid(i32::MAX as u32), 48), None);
        assert_eq!(app_icon_png(Pid(u32::MAX), 48), None);
    }

    #[test]
    fn an_unknown_bundle_id_is_no_installed_app() {
        assert_eq!(installed_app("org.toolcrab.test.not-installed", 32), None);
        assert_eq!(installed_app("", 32), None);
    }

    #[test]
    fn only_a_bundle_id_names_an_installed_app_here() {
        use crate::AppIdKind::*;
        assert!(crate::installed_app(&AppId::bundle("com.apple.finder"), 32).is_some());
        for kind in [Desktop, Aumid, Exe] {
            let app = AppId::new(kind, "com.apple.finder");
            assert_eq!(crate::installed_app(&app, 32), None, "{kind:?}");
        }
    }

    /// Nothing shows on the screen: `open` finds no app for the file.
    #[test]
    fn a_file_no_app_opens_is_an_error_that_does_not_name_it() {
        let dir = crate::owner_only::testing::test_dir("open-no-app");
        let file = dir.join("Secret plan.toolcrab-test-no-such-type");
        std::fs::write(&file, "x").unwrap();
        let error = format!("{:?}", open_file(&file).unwrap_err());
        assert!(error.contains("`open` ended with"), "{error}");
        assert!(!error.contains("Secret"), "{error}");
        assert!(!error.contains("open-no-app"), "{error}");
    }

    /// Nothing shows on the screen: `open` finds no app for the scheme.
    #[test]
    fn a_url_no_app_opens_is_an_error_with_the_url_and_the_exit() {
        let url = "toolcrab-test-no-such-scheme:x";
        let error = format!("{:#}", open_url(url).unwrap_err());
        assert!(
            error.starts_with(&format!("`open` failed for {url}: ")),
            "{error}"
        );
        assert!(error.contains("`open` ended with"), "{error}");
    }

    #[test]
    fn a_system_app_is_found_by_bundle_id_with_a_name_and_an_icon() {
        let finder = installed_app("com.apple.finder", 32).expect("Finder is always installed");
        assert!(!finder.name.is_empty());
        assert!(
            finder
                .icon_png
                .is_some_and(|png| png.starts_with(b"\x89PNG"))
        );
    }

    #[test]
    fn app_file_names_drop_the_folder_and_the_extension() {
        assert_eq!(
            app_file_name("/Applications/Safari.app").as_deref(),
            Some("Safari")
        );
        assert_eq!(
            app_file_name("/Applications/Visual Studio Code.app").as_deref(),
            Some("Visual Studio Code")
        );
        assert_eq!(app_file_name("/").as_deref(), None);
    }

    #[test]
    fn running_apps_all_have_a_bundle_id_and_a_name() {
        for app in running_apps() {
            let id = app.app_id.expect("an app id");
            assert!(id.as_bundle().is_some_and(|id| !id.is_empty()), "{id:?}");
            assert!(!app.name.is_empty());
        }
    }
}
