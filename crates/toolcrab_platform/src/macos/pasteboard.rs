//! Reads the general `NSPasteboard`. Called from a background thread: objc2 does not mark
//! `NSPasteboard`, `NSPasteboardItem` or `NSBitmapImageRep` as main-thread-only.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardItem, NSPasteboardWriting,
};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSString, NSURL, ns_string};

use crate::pasteboard_kind::{
    CONCEALED, HTML, MACOS, RTF, RawPasteboard, SOURCE, TEXT, keeps_rich, read_offer,
};
use crate::{Pasteboard, PasteboardContent, PasteboardRead, PasteboardSnapshot, RichText};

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

    fn is_empty(&self) -> bool {
        // `types` is nil only on an error, which tells nothing.
        autoreleasepool(|_| {
            NSPasteboard::generalPasteboard()
                .types()
                .is_some_and(|types| types.count() == 0)
        })
    }

    fn frontmost_app(&self) -> Option<crate::AppId> {
        super::frontmost_app()
    }

    fn write(&self, content: &PasteboardContent, rich: &RichText, concealed: bool) -> Result<()> {
        self.write_counted(content, rich, concealed).map(drop)
    }

    fn write_counted(
        &self,
        content: &PasteboardContent,
        rich: &RichText,
        concealed: bool,
    ) -> Result<i64> {
        autoreleasepool(|_| write_general(content, rich, concealed))
    }

    fn clear(&self) -> Result<()> {
        autoreleasepool(|_| NSPasteboard::generalPasteboard().clearContents());
        Ok(())
    }

    fn snapshot(&self, cap: usize) -> Result<Option<PasteboardSnapshot>> {
        Ok(autoreleasepool(|_| snapshot_general(cap)))
    }

    fn write_snapshot(&self, snapshot: &PasteboardSnapshot, concealed: bool) -> Result<()> {
        autoreleasepool(|_| write_snapshot_general(snapshot, concealed))
    }
}

/// Every type of every item with its data, until the bytes pass `cap` (`None`).
fn snapshot_general(cap: usize) -> Option<PasteboardSnapshot> {
    let pasteboard = NSPasteboard::generalPasteboard();
    let mut bytes = 0usize;
    let mut items = Vec::new();
    for item in pasteboard
        .pasteboardItems()
        .iter()
        .flat_map(|items| items.iter())
    {
        let mut kinds = Vec::new();
        for kind in item.types().iter() {
            let Some(data) = item.dataForType(&kind) else {
                continue;
            };
            bytes = bytes.saturating_add(data.length());
            if bytes > cap {
                return None;
            }
            kinds.push((kind.to_string(), data.to_vec()));
        }
        items.push(kinds);
    }
    Some(PasteboardSnapshot { items })
}

fn write_snapshot_general(snapshot: &PasteboardSnapshot, concealed: bool) -> Result<()> {
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    let items: Vec<Retained<NSPasteboardItem>> = snapshot
        .items
        .iter()
        .map(|kinds| {
            let item = NSPasteboardItem::new();
            for (kind, bytes) in kinds {
                item.setData_forType(&NSData::with_bytes(bytes), &NSString::from_str(kind));
            }
            item
        })
        .collect();
    if let (true, Some(first)) = (concealed, items.first()) {
        first.setData_forType(&NSData::new(), &NSString::from_str(CONCEALED));
    }
    let objects: Vec<&ProtocolObject<dyn NSPasteboardWriting>> = items
        .iter()
        .map(|item| ProtocolObject::from_ref(&**item))
        .collect();
    if !objects.is_empty() && !pasteboard.writeObjects(&NSArray::from_slice(&objects)) {
        bail!("the pasteboard refused the content");
    }
    Ok(())
}

/// The change count the write left: the one of its clear, which its own sets keep.
fn write_general(content: &PasteboardContent, rich: &RichText, concealed: bool) -> Result<i64> {
    let pasteboard = NSPasteboard::generalPasteboard();
    let count = pasteboard.clearContents() as i64;
    let mut written = match content {
        PasteboardContent::Text(text) => {
            let mut written =
                pasteboard.setString_forType(&NSString::from_str(text), &NSString::from_str(TEXT));
            for (kind, bytes) in [(RTF, &rich.rtf), (HTML, &rich.html)] {
                if let Some(bytes) = bytes {
                    written &= pasteboard.setData_forType(
                        Some(&NSData::with_bytes(bytes)),
                        &NSString::from_str(kind),
                    );
                }
            }
            written
        }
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
    if concealed {
        // The spec leaves the marker's data open; empty data is what its examples write.
        written &= pasteboard.setData_forType(Some(&NSData::new()), &NSString::from_str(CONCEALED));
    }
    if !written {
        bail!("the pasteboard refused the content");
    }
    Ok(count)
}

fn read_general() -> Result<PasteboardRead> {
    let pasteboard = NSPasteboard::generalPasteboard();
    let Some(types) = pasteboard.types() else {
        return Ok(PasteboardRead::Empty);
    };
    // Every type of every item: a file URL may sit on any item, the icon on another.
    let mut all: Vec<String> = types.iter().map(|kind| kind.to_string()).collect();
    if let Some(items) = pasteboard.pasteboardItems() {
        for item in items.iter() {
            all.extend(item.types().iter().map(|kind| kind.to_string()));
        }
    }
    read_offer(&all, &MACOS, &General(&pasteboard))
}

struct General<'a>(&'a NSPasteboard);

impl General<'_> {
    fn string(&self, kind: &str) -> Option<String> {
        self.0
            .stringForType(&NSString::from_str(kind))
            .map(|text| text.to_string())
    }

    fn data(&self, kind: &str) -> Option<Vec<u8>> {
        self.0
            .dataForType(&NSString::from_str(kind))
            .filter(|data| keeps_rich(data.length()))
            .map(|data| data.to_vec())
    }
}

impl RawPasteboard for General<'_> {
    fn files(&self) -> Option<Vec<PathBuf>> {
        let items = self.0.pasteboardItems()?;
        let files: Vec<_> = items
            .iter()
            .filter_map(|item| item.stringForType(ns_string!("public.file-url")))
            .filter_map(|url| NSURL::URLWithString(&url))
            .filter_map(|url| url.to_file_path())
            .collect();
        (!files.is_empty()).then_some(files)
    }

    fn image_png(&self) -> Result<Option<Vec<u8>>> {
        read_png(self.0)
    }

    fn text(&self) -> Option<String> {
        self.string(TEXT)
    }

    fn source_app(&self) -> Option<crate::AppId> {
        self.string(SOURCE).map(crate::AppId::bundle)
    }

    fn rtf(&self) -> Option<Vec<u8>> {
        self.data(RTF)
    }

    fn html(&self) -> Option<Vec<u8>> {
        self.data(HTML)
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn save_all() -> PasteboardSnapshot {
        MacPasteboard.snapshot(usize::MAX).unwrap().unwrap()
    }

    fn restore_all(saved: &PasteboardSnapshot) {
        MacPasteboard.write_snapshot(saved, false).unwrap();
    }

    fn raw(kind: &str) -> Option<Vec<u8>> {
        NSPasteboard::generalPasteboard()
            .dataForType(&NSString::from_str(kind))
            .map(|data| data.to_vec())
    }

    /// Uses the real general pasteboard, so it is not run by default; puts the user's clipboard
    /// back afterwards. `cargo test -p toolcrab_platform -- --ignored every_type`.
    #[test]
    #[ignore = "writes the real pasteboard"]
    fn every_type_of_every_item_comes_back_exactly_and_the_cap_holds() {
        autoreleasepool(|_| {
            let saved = save_all();
            let outcome = std::panic::catch_unwind(|| {
                let odd = PasteboardSnapshot {
                    items: vec![
                        vec![
                            (TEXT.into(), b"two items".to_vec()),
                            ("com.microsoft.excel.xls".into(), vec![0, 1, 2, 255]),
                        ],
                        vec![("com.adobe.pdf".into(), b"%PDF-1.4".to_vec())],
                    ],
                };
                MacPasteboard.write_snapshot(&odd, false).unwrap();
                assert_eq!(save_all(), odd);
                assert_eq!(
                    MacPasteboard.snapshot(odd.bytes()).unwrap(),
                    Some(odd.clone())
                );
                assert_eq!(MacPasteboard.snapshot(odd.bytes() - 1).unwrap(), None);
                MacPasteboard.write_snapshot(&odd, true).unwrap();
                assert_eq!(MacPasteboard.read().unwrap(), PasteboardRead::Concealed);
            });
            restore_all(&saved);
            assert_eq!(save_all(), saved, "the user's clipboard is back");
            if let Err(panic) = outcome {
                std::panic::resume_unwind(panic);
            }
        });
    }

    /// Uses the real general pasteboard, so it is not run by default. It puts the user's
    /// clipboard back with every flavour of every item afterwards. Run it with
    /// `cargo test -p toolcrab_platform -- --ignored rich_flavours`.
    #[test]
    #[ignore = "writes the real pasteboard"]
    fn rich_flavours_survive_a_read_and_write_round_trip() {
        autoreleasepool(|_| {
            let saved = save_all();
            let rtf = b"{\\rtf1\\ansi {\\b bold} plain}".to_vec();
            let html = b"<b>bold</b> plain".to_vec();
            let outcome = std::panic::catch_unwind(|| {
                let pasteboard = NSPasteboard::generalPasteboard();
                pasteboard.clearContents();
                pasteboard.setString_forType(ns_string!("bold plain"), &NSString::from_str(TEXT));
                pasteboard
                    .setData_forType(Some(&NSData::with_bytes(&rtf)), &NSString::from_str(RTF));
                pasteboard
                    .setData_forType(Some(&NSData::with_bytes(&html)), &NSString::from_str(HTML));
                let PasteboardRead::Content { content, rich, .. } = MacPasteboard.read().unwrap()
                else {
                    panic!("nothing read");
                };
                assert_eq!(content, PasteboardContent::Text("bold plain".into()));
                assert_eq!(rich.rtf.as_deref(), Some(rtf.as_slice()));
                assert_eq!(rich.html.as_deref(), Some(html.as_slice()));
                MacPasteboard.write(&content, &rich, false).unwrap();
                assert_eq!(raw(TEXT).as_deref(), Some(b"bold plain".as_slice()));
                assert_eq!(raw(RTF), Some(rtf.clone()));
                assert_eq!(raw(HTML), Some(html.clone()));
                MacPasteboard
                    .write(&content, &RichText::default(), false)
                    .unwrap();
                assert_eq!(raw(TEXT).as_deref(), Some(b"bold plain".as_slice()));
                assert_eq!((raw(RTF), raw(HTML)), (None, None), "plain only");
            });
            restore_all(&saved);
            assert_eq!(save_all(), saved, "the user's clipboard is back");
            if let Err(panic) = outcome {
                std::panic::resume_unwind(panic);
            }
        });
    }
}
