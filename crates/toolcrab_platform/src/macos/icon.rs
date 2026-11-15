//! App icons as PNG bytes, and opening URLs.

use objc2::rc::autoreleasepool;
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSRunningApplication};
use objc2_foundation::NSDictionary;

/// The icon of the running app `pid`, as PNG, in the size closest to `pixels` (at least that
/// big when available).
pub(crate) fn app_icon_png(pid: i32, pixels: u32) -> Option<Vec<u8>> {
    autoreleasepool(|_| {
        let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?;
        let icon = app.icon()?;
        image_png(&icon, pixels)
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
        assert_eq!(app_icon_png(i32::MAX, 48), None);
    }
}
