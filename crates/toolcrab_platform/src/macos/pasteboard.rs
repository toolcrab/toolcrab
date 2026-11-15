//! Reads the general `NSPasteboard`. Called from a background thread: objc2 does not mark
//! `NSPasteboard`, `NSPasteboardItem` or `NSBitmapImageRep` as main-thread-only.

use anyhow::{Context, Result, bail};
use objc2::rc::autoreleasepool;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardWriting};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSString, NSURL, ns_string};

use crate::pasteboard_kind::{ReadAs, read_as};
use crate::{Pasteboard, PasteboardContent, PasteboardRead};

/// Stateless handle: every call asks for the general pasteboard again, so no Objective-C
/// object is kept between threads.
pub(crate) struct MacPasteboard;

impl Pasteboard for MacPasteboard {
    fn change_count(&self) -> i64 {
        // A thread without its own pool would leak the autoreleased objects AppKit creates.
        autoreleasepool(|_| NSPasteboard::generalPasteboard().changeCount() as i64)
    }

    fn read(&self) -> Result<PasteboardRead> {
        autoreleasepool(|_| read_general())
    }

    fn write(&self, content: &PasteboardContent) -> Result<()> {
        autoreleasepool(|_| write_general(content))
    }
}

fn write_general(content: &PasteboardContent) -> Result<()> {
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    let written = match content {
        PasteboardContent::Text(text) => pasteboard.setString_forType(
            &NSString::from_str(text),
            ns_string!("public.utf8-plain-text"),
        ),
        PasteboardContent::Image(png) => {
            pasteboard.setData_forType(Some(&NSData::with_bytes(png)), ns_string!("public.png"))
        }
        PasteboardContent::Files(paths) => {
            let urls: Vec<_> = paths.iter().filter_map(NSURL::from_file_path).collect();
            if urls.len() != paths.len() {
                bail!("a file path cannot be turned into a URL");
            }
            let objects: Vec<&ProtocolObject<dyn NSPasteboardWriting>> = urls
                .iter()
                .map(|url| ProtocolObject::from_ref(&**url))
                .collect();
            pasteboard.writeObjects(&NSArray::from_slice(&objects))
        }
    };
    if !written {
        bail!("the pasteboard refused the content");
    }
    Ok(())
}

// Uniform type identifiers, written out instead of AppKit's `NSPasteboardType*` statics,
// which need `unsafe` to read.
fn concealed_type() -> &'static NSString {
    ns_string!("org.nspasteboard.ConcealedType")
}

fn source_type() -> &'static NSString {
    ns_string!("org.nspasteboard.source")
}

fn read_general() -> Result<PasteboardRead> {
    let pasteboard = NSPasteboard::generalPasteboard();
    let Some(types) = pasteboard.types() else {
        return Ok(PasteboardRead::Empty);
    };
    if types.containsObject(concealed_type()) {
        return Ok(PasteboardRead::Concealed);
    }

    // Every type of every item: a file URL may sit on any item, the icon on another.
    let mut all: Vec<String> = types.iter().map(|kind| kind.to_string()).collect();
    if let Some(items) = pasteboard.pasteboardItems() {
        for item in items.iter() {
            all.extend(item.types().iter().map(|kind| kind.to_string()));
        }
    }
    let content = match read_as(all.iter().map(String::as_str)) {
        ReadAs::Files => match read_files(&pasteboard) {
            Some(files) => PasteboardContent::Files(files),
            // File references we cannot turn into paths: nothing, never their icon.
            None => return Ok(PasteboardRead::Empty),
        },
        ReadAs::Image => match read_png(&pasteboard)? {
            Some(png) => PasteboardContent::Image(png),
            None => return Ok(PasteboardRead::Empty),
        },
        ReadAs::Text => match pasteboard.stringForType(ns_string!("public.utf8-plain-text")) {
            Some(text) => PasteboardContent::Text(text.to_string()),
            None => return Ok(PasteboardRead::Empty),
        },
        ReadAs::Nothing => return Ok(PasteboardRead::Empty),
    };
    let source_app = pasteboard
        .stringForType(source_type())
        .map(|bundle_id| bundle_id.to_string());
    Ok(PasteboardRead::Content {
        content,
        source_app,
    })
}

/// File paths of all items that carry a file URL, or `None` when there are none.
fn read_files(pasteboard: &NSPasteboard) -> Option<Vec<std::path::PathBuf>> {
    let items = pasteboard.pasteboardItems()?;
    let files: Vec<_> = items
        .iter()
        .filter_map(|item| item.stringForType(ns_string!("public.file-url")))
        .filter_map(|url| NSURL::URLWithString(&url))
        .filter_map(|url| url.to_file_path())
        .collect();
    (!files.is_empty()).then_some(files)
}

/// The image as PNG bytes: taken as is when the pasteboard has PNG, converted from TIFF
/// (what most macOS apps put there) otherwise.
fn read_png(pasteboard: &NSPasteboard) -> Result<Option<Vec<u8>>> {
    if let Some(png) = pasteboard.dataForType(ns_string!("public.png")) {
        return Ok(Some(png.to_vec()));
    }
    let Some(tiff) = pasteboard.dataForType(ns_string!("public.tiff")) else {
        return Ok(None);
    };
    let bitmap = NSBitmapImageRep::imageRepWithData(&tiff).context("unreadable TIFF image")?;
    let no_properties = NSDictionary::new();
    // SAFETY: an empty properties dictionary is valid for every file type.
    let png = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &no_properties)
    }
    .context("TIFF to PNG conversion failed")?;
    Ok(Some(png.to_vec()))
}
