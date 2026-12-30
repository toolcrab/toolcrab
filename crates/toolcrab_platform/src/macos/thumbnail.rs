//! File previews from Quick Look (QuickLookThumbnailing): a real thumbnail where Quick Look can
//! render the file (images, PDF, video still, documents), otherwise the file type's icon.

use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use block2::RcBlock;
use objc2::AnyThread;
use objc2::rc::autoreleasepool;
use objc2_app_kit::NSWorkspace;
use objc2_core_foundation::CGSize;
use objc2_foundation::{NSError, NSString, NSURL};
use objc2_quick_look_thumbnailing::{
    QLThumbnailGenerationRequest, QLThumbnailGenerationRequestRepresentationTypes,
    QLThumbnailGenerator, QLThumbnailRepresentation,
};

use super::icon::image_png;

/// How long a thumbnail may take before the type icon is used instead.
const WAIT: Duration = Duration::from_secs(5);

/// A PNG preview of `path` that fits in `width` × `height` points at `scale` pixels per point.
/// Blocks while Quick Look works (it answers on its own queue): never call it on the main
/// thread.
///
/// Decision record: `docs/adr/0004-background-thread-setup.md`.
pub(crate) fn file_thumbnail(path: &Path, width: f64, height: f64, scale: f64) -> Result<Vec<u8>> {
    autoreleasepool(|_| {
        crate::thumbnail_with(
            path,
            width,
            height,
            scale,
            Path::exists,
            |pixels| quick_look(path, width, height, scale, pixels),
            |pixels| type_icon(path, pixels),
        )
    })
}

fn quick_look(path: &Path, width: f64, height: f64, scale: f64, pixels: u32) -> Result<Vec<u8>> {
    let text = path.to_str().context("the path is not UTF-8")?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(text));
    // SAFETY: a freshly allocated request initialised with a file URL, a positive size and
    // scale, and representation flags, as the initialiser requires.
    let request = unsafe {
        QLThumbnailGenerationRequest::initWithFileAtURL_size_scale_representationTypes(
            QLThumbnailGenerationRequest::alloc(),
            &url,
            CGSize::new(width.max(1.0), height.max(1.0)),
            scale.max(1.0),
            QLThumbnailGenerationRequestRepresentationTypes::All,
        )
    };
    let (sender, answer) = mpsc::channel::<Result<Vec<u8>, String>>();
    let block = RcBlock::new(
        move |representation: *mut QLThumbnailRepresentation, error: *mut NSError| {
            let outcome = if representation.is_null() {
                // SAFETY: when not null, Quick Look passes a valid error for the duration of
                // the handler.
                let reason = unsafe { error.as_ref() }.map_or_else(
                    || "no thumbnail".to_string(),
                    |error| error.localizedDescription().to_string(),
                );
                Err(reason)
            } else {
                // SAFETY: not null; Quick Look passes a valid representation for the duration
                // of the handler, and its NSImage is valid as long as the representation.
                let image = unsafe { (*representation).NSImage() };
                image_png(&image, pixels).ok_or_else(|| "the thumbnail has no bitmap".to_string())
            };
            let _ = sender.send(outcome);
        },
    );
    // SAFETY: the shared generator is valid for the whole run.
    let generator = unsafe { QLThumbnailGenerator::sharedGenerator() };
    // SAFETY: the request and the block are retained by Quick Look until the handler ran.
    unsafe {
        generator.generateBestRepresentationForRequest_completionHandler(&request, &block);
    }
    match answer.recv_timeout(WAIT) {
        Ok(Ok(png)) => Ok(png),
        Ok(Err(reason)) => bail!("Quick Look: {reason}"),
        Err(_) => {
            // SAFETY: the request is the valid one given to this generator above.
            unsafe { generator.cancelRequest(&request) };
            bail!("Quick Look did not answer within {WAIT:?}")
        }
    }
}

fn type_icon(path: &Path, pixels: u32) -> Result<Vec<u8>> {
    let text = path.to_str().context("the path is not UTF-8")?;
    let icon = NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(text));
    image_png(&icon, pixels).context("the file icon has no bitmap")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("toolcrab-test-{}-{name}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    fn is_png(bytes: &[u8]) -> bool {
        bytes.starts_with(&[0x89, b'P', b'N', b'G'])
    }

    #[test]
    fn a_missing_file_gets_no_preview_and_no_type_icon() {
        let dir = temp_dir("thumbnail-missing");
        let gone = dir.join("gone.pdf");
        let error = file_thumbnail(&gone, 64.0, 64.0, 2.0).unwrap_err();
        assert!(error.to_string().contains("does not exist"), "{error:#}");
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    #[ignore = "asks the real Quick Look service, which a machine may lack"]
    fn quick_look_itself_previews_a_text_file_and_a_png() {
        let dir = temp_dir("thumbnail");
        let text = dir.join("note.txt");
        std::fs::write(&text, "hello\nworld\n").unwrap();
        let png = dir.join("dot.png");
        std::fs::write(
            &png,
            [
                0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
                0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
                0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08,
                0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D,
                0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
            ],
        )
        .unwrap();
        for file in [&text, &png] {
            let preview = quick_look(file, 64.0, 64.0, 2.0, 128)
                .unwrap_or_else(|error| panic!("{}: {error:#}", file.display()));
            assert!(is_png(&preview), "{}", file.display());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
