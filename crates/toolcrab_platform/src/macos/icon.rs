//! App icons as PNG bytes, apps by bundle id, and opening URLs.

use objc2::rc::autoreleasepool;
use objc2_app_kit::{
    NSApplicationActivationPolicy, NSBitmapImageFileType, NSBitmapImageRep, NSRunningApplication,
    NSWorkspace,
};
use objc2_foundation::{NSDictionary, NSString};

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
        let path = NSWorkspace::sharedWorkspace()
            .URLForApplicationWithBundleIdentifier(&id)?
            .path()?
            .to_string();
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

/// The active app.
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
        // The TIFF holds one bitmap per icon size; pick the best fit instead of scaling.
        let reps = NSBitmapImageRep::imageRepsWithData(&tiff);
        let sizes: Vec<i64> = reps.iter().map(|rep| rep.pixelsWide() as i64).collect();
        let index = best_size(&sizes, i64::from(pixels))?;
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

/// The index of the smallest size that is at least `wanted`, else of the largest size.
pub(crate) fn best_size(sizes: &[i64], wanted: i64) -> Option<usize> {
    let big_enough = sizes
        .iter()
        .enumerate()
        .filter(|(_, size)| **size >= wanted)
        .min_by_key(|(_, size)| **size)
        .map(|(index, _)| index);
    big_enough.or_else(|| {
        sizes
            .iter()
            .enumerate()
            .max_by_key(|(_, size)| **size)
            .map(|(index, _)| index)
    })
}

/// Opens `url` with the system (for example a System Settings pane).
pub(crate) fn open_url(url: &str) -> anyhow::Result<()> {
    let status = std::process::Command::new("/usr/bin/open")
        .arg(url)
        .status()?;
    anyhow::ensure!(status.success(), "`open` failed for {url}");
    Ok(())
}

/// Opens `path` in its default app. The path is one argument, never parsed by a shell.
/// Returns once `open` started; it finishes in the background.
pub(crate) fn open_file(path: &std::path::Path) -> anyhow::Result<()> {
    let mut command = std::process::Command::new("/usr/bin/open");
    command.arg(path);
    spawn_and_reap(command)
}

/// Shows `paths` selected in Finder. Returns once `open -R` started.
pub(crate) fn reveal_files(paths: &[std::path::PathBuf]) -> anyhow::Result<()> {
    anyhow::ensure!(!paths.is_empty(), "no files to show");
    let mut command = std::process::Command::new("/usr/bin/open");
    command.arg("-R").args(paths);
    spawn_and_reap(command)
}

/// Starts `command` without waiting; a small thread waits for it so no zombie process stays,
/// and reports a failure on stderr.
fn spawn_and_reap(mut command: std::process::Command) -> anyhow::Result<()> {
    let mut child = command.spawn()?;
    std::thread::Builder::new()
        .name("toolcrab-open".into())
        .spawn(move || match child.wait() {
            Ok(status) if status.success() => {}
            Ok(status) => eprintln!("toolcrab: `open` ended with {status}"),
            Err(error) => eprintln!("toolcrab: cannot wait for `open`: {error}"),
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn best_size_picks_the_smallest_big_enough_one() {
        let sizes = [16, 32, 64, 128, 256];
        assert_eq!(best_size(&sizes, 48), Some(2));
        assert_eq!(best_size(&sizes, 64), Some(2), "exact size");
        assert_eq!(best_size(&sizes, 65), Some(3), "one above");
        assert_eq!(best_size(&sizes, 1), Some(0));
    }

    #[test]
    fn best_size_falls_back_to_the_largest() {
        assert_eq!(best_size(&[16, 32], 64), Some(1));
        assert_eq!(best_size(&[32, 16], 64), Some(0), "order does not matter");
    }

    #[test]
    fn best_size_of_no_sizes() {
        assert_eq!(best_size(&[], 64), None);
    }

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
