//! The Windows clipboard: the change count is the clipboard sequence number; a read lists the
//! offered formats and fetches through `read_offer`, a write empties the clipboard and sets each
//! format of `formats::offer`. The rules and byte layouts live in `formats`.

use std::cell::RefCell;
use std::path::PathBuf;
use std::time::Duration;

use ::windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use ::windows::Win32::System::DataExchange::{
    CloseClipboard, CountClipboardFormats, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardFormatNameW, GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW,
    SetClipboardData,
};
use ::windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use ::windows::core::HSTRING;
use anyhow::{Context, Result};

use super::formats::{self, Format};
use super::imaging;
use crate::pasteboard_kind::{
    MAX_IMAGE_BYTES, MAX_RICH_BYTES, MAX_TEXT_BYTES, RawPasteboard, read_offer,
};
use crate::{
    AppId, Pasteboard, PasteboardBusy, PasteboardContent, PasteboardRead, RichText, Unsupported,
};

/// Another process often holds the clipboard for a moment; this many tries, this far apart.
const OPEN_ATTEMPTS: u32 = 10;
const OPEN_RETRY: Duration = Duration::from_millis(15);
/// A block may be this much larger than its content: the allocation's rounding and a NUL.
const SLACK: usize = 64;

/// The clipboard; refused in test builds, which must never touch the user's clipboard.
pub(crate) fn system_pasteboard() -> Result<Box<dyn Pasteboard>> {
    if !crate::capabilities().pasteboard_watch.usable() {
        return Err(Unsupported("the pasteboard").into());
    }
    Ok(Box::new(WindowsClipboard))
}

struct WindowsClipboard;

impl Pasteboard for WindowsClipboard {
    fn change_count(&self) -> i64 {
        // SAFETY: takes and returns plain values.
        i64::from(unsafe { GetClipboardSequenceNumber() })
    }

    fn read(&self) -> Result<PasteboardRead> {
        let raw = Raw {
            open: RefCell::new(Some(Open::new()?)),
        };
        let offered = raw.offered();
        let types =
            formats::offered_types(offered.iter().map(|(name, value)| (name.as_str(), *value)));
        read_offer(&types, &formats::KINDS, &raw)
    }

    fn is_empty(&self) -> bool {
        // SAFETY: takes no arguments; needs no open clipboard.
        unsafe { CountClipboardFormats() == 0 }
    }

    fn frontmost_app(&self) -> Option<AppId> {
        super::apps::frontmost_app()
    }

    fn write(&self, content: &PasteboardContent, rich: &RichText, concealed: bool) -> Result<()> {
        let pixels = match content {
            PasteboardContent::Image(png) => imaging::bgra(png)
                .inspect_err(|error| log::warn!("the image is written as PNG only: {error:#}"))
                .ok(),
            _ => None,
        };
        let entries = formats::offer(content, rich, concealed, pixels.as_ref());
        let _open = Open::new()?;
        // SAFETY: the clipboard is open on this thread.
        unsafe { EmptyClipboard() }.context("emptying the clipboard")?;
        for (format, data) in entries {
            if let Err(error) = set(&format, &data) {
                if concealed {
                    // SAFETY: the clipboard is still open on this thread.
                    let _ = unsafe { EmptyClipboard() };
                }
                return Err(error);
            }
        }
        Ok(())
    }

    fn clear(&self) -> Result<()> {
        let _open = Open::new()?;
        // SAFETY: the clipboard is open on this thread.
        unsafe { EmptyClipboard() }.context("emptying the clipboard")
    }
}

/// The clipboard, open on this thread until dropped.
struct Open;

impl Open {
    fn new() -> Result<Self> {
        let mut attempt = 1;
        loop {
            // SAFETY: no owner window; a success is paired with `CloseClipboard` in `drop`.
            match unsafe { OpenClipboard(None) } {
                Ok(()) => return Ok(Open),
                Err(_) if attempt < OPEN_ATTEMPTS => {
                    attempt += 1;
                    std::thread::sleep(OPEN_RETRY);
                }
                Err(error) => {
                    return Err(anyhow::Error::from(PasteboardBusy)
                        .context(format!("opening the clipboard: {error}")));
                }
            }
        }
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: this thread opened the clipboard in `Open::new`.
        let _ = unsafe { CloseClipboard() };
    }
}

/// The fetches of one read, while `open` holds the clipboard.
struct Raw {
    open: RefCell<Option<Open>>,
}

impl Raw {
    /// Every offered format's name, with the value of one that decides by it.
    fn offered(&self) -> Vec<(String, Option<u32>)> {
        let mut offered = Vec::new();
        let mut id = 0;
        loop {
            // SAFETY: the clipboard is open; 0 asks for the first format.
            id = unsafe { EnumClipboardFormats(id) };
            if id == 0 {
                break;
            }
            let Some(name) = format_name(id) else {
                continue;
            };
            let value = formats::decides_by_value(&name)
                .then(|| {
                    self.fetch(id, 4)
                        .and_then(|bytes| formats::first_dword(&bytes))
                })
                .flatten();
            offered.push((name, value));
        }
        offered
    }

    /// The data of format `id` when the clipboard is still open and it is at most `limit` bytes.
    fn fetch(&self, id: u32, limit: usize) -> Option<Vec<u8>> {
        self.open.borrow().as_ref()?;
        // SAFETY: the clipboard is open, so the handle stays valid until it is closed.
        let handle = unsafe { GetClipboardData(id) }.ok()?;
        let global = HGLOBAL(handle.0);
        // SAFETY: every format fetched here is a global memory block.
        let size = unsafe { GlobalSize(global) };
        if size == 0 || size > limit.saturating_add(SLACK) {
            return None;
        }
        let locked = Locked::new(global)?;
        // SAFETY: the locked block is `size` bytes long and stays locked while it is copied.
        Some(unsafe { std::slice::from_raw_parts(locked.0, size) }.to_vec())
    }

    fn fetch_named(&self, name: &str, limit: usize) -> Option<Vec<u8>> {
        self.fetch(register(name)?, limit)
    }

    fn close(&self) {
        self.open.borrow_mut().take();
    }
}

impl RawPasteboard for Raw {
    fn files(&self) -> Option<Vec<PathBuf>> {
        let block = self.fetch(formats::CF_HDROP, formats::MAX_DROPFILES_BYTES)?;
        formats::parse_dropfiles(&block)
    }

    fn image_png(&self) -> Result<Option<Vec<u8>>> {
        for name in formats::IMAGES {
            let dib = match name {
                formats::DIBV5 => formats::CF_DIBV5,
                formats::DIB => formats::CF_DIB,
                png_name => {
                    let png = self.fetch_named(png_name, MAX_IMAGE_BYTES);
                    match png.as_deref().map(formats::trim_nul) {
                        Some(png) if !png.is_empty() => return Ok(Some(png.to_vec())),
                        _ => continue,
                    }
                }
            };
            let block = self.fetch(dib, formats::MAX_DIB_BYTES);
            let Some(bmp) = block.as_deref().and_then(formats::bmp_file) else {
                continue;
            };
            // Converting can take a while; other apps need the clipboard meanwhile.
            self.close();
            return imaging::png(&bmp).map(Some);
        }
        Ok(None)
    }

    fn text(&self) -> Option<String> {
        let block = self.fetch(formats::CF_UNICODETEXT, MAX_TEXT_BYTES)?;
        Some(formats::decode_utf16(&block))
    }

    fn source_app(&self) -> Option<AppId> {
        super::apps::clipboard_owner()
    }

    fn rtf(&self) -> Option<Vec<u8>> {
        let block = self.fetch_named(formats::RTF, MAX_RICH_BYTES)?;
        Some(formats::trim_nul(&block).to_vec())
    }

    fn html(&self) -> Option<Vec<u8>> {
        // The header and the markup around the document come on top of the document's limit.
        let block = self.fetch_named(formats::HTML, 2 * MAX_RICH_BYTES)?;
        formats::decode_cf_html(&block)
    }
}

/// A locked global memory block; unlocked when dropped.
struct Locked(*const u8, HGLOBAL);

impl Locked {
    fn new(global: HGLOBAL) -> Option<Self> {
        // SAFETY: `global` is a live global memory block; `drop` unlocks it once.
        let pointer = unsafe { GlobalLock(global) };
        (!pointer.is_null()).then(|| Locked(pointer.cast(), global))
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        // SAFETY: locked once in `Locked::new`. It reports an error when the count reaches 0.
        let _ = unsafe { GlobalUnlock(self.1) };
    }
}

/// The name of format `id` in the type list; `None` for a standard format nothing decides on.
fn format_name(id: u32) -> Option<String> {
    if id < formats::FIRST_REGISTERED {
        return formats::standard_name(id).map(str::to_owned);
    }
    let mut buffer = [0u16; 256];
    // SAFETY: the buffer outlives the call, which writes at most its length.
    let len = unsafe { GetClipboardFormatNameW(id, &mut buffer) };
    let len = usize::try_from(len).ok().filter(|&len| len > 0)?;
    Some(String::from_utf16_lossy(&buffer[..len]))
}

/// The id of the registered format `name`, registering it when it is new.
fn register(name: &str) -> Option<u32> {
    // SAFETY: the string is NUL-terminated and outlives the call.
    let id = unsafe { RegisterClipboardFormatW(&HSTRING::from(name)) };
    (id != 0).then_some(id)
}

/// Puts `data` on the open clipboard as `format`; the system owns the block once that succeeds.
fn set(format: &Format, data: &[u8]) -> Result<()> {
    let id = match format {
        Format::Standard(id) => *id,
        Format::Registered(name) => {
            register(name).with_context(|| format!("registering the format {name}"))?
        }
    };
    // SAFETY: a plain allocation; zeroed, so its rounding adds only NULs.
    let global = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, data.len().max(1)) }
        .context("allocating clipboard memory")?;
    match Locked::new(global) {
        Some(locked) => {
            // SAFETY: the block holds at least `data.len()` bytes and does not overlap `data`.
            unsafe {
                std::ptr::copy_nonoverlapping(data.as_ptr(), locked.0.cast_mut(), data.len())
            };
        }
        None => {
            // SAFETY: the block is ours and no longer used.
            let _ = unsafe { GlobalFree(Some(global)) };
            anyhow::bail!("could not lock clipboard memory");
        }
    }
    // SAFETY: the clipboard is open and emptied by this thread; the block is unlocked.
    if let Err(error) = unsafe { SetClipboardData(id, Some(HANDLE(global.0))) } {
        // SAFETY: the system took no ownership, so the block is still ours.
        let _ = unsafe { GlobalFree(Some(global)) };
        return Err(error).with_context(|| format!("setting clipboard format {id}"));
    }
    Ok(())
}
