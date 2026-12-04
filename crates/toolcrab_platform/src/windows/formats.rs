//! The portable rules of the Windows clipboard: which formats decide a read (the `Kinds` table
//! and the markers of a secret copy), what a write puts on the clipboard, and the byte layouts of
//! `CF_UNICODETEXT`, `CF_HDROP` (`DROPFILES`), "HTML Format" (CF_HTML) and `CF_DIB` / `CF_DIBV5`.
//! Pure, so it builds and is tested on every OS; `clipboard` and `imaging` do the Win32 calls.

use std::path::{Path, PathBuf};

use crate::pasteboard_kind::Kinds;
use crate::{PasteboardContent, RichText};

/// Standard clipboard format ids.
pub const CF_DIB: u32 = 8;
pub const CF_UNICODETEXT: u32 = 13;
pub const CF_HDROP: u32 = 15;
pub const CF_DIBV5: u32 = 17;
/// Ids from here on are registered formats, which have names.
pub const FIRST_REGISTERED: u32 = 0xC000;

/// The names the standard formats go by in the type list; registered formats keep their own.
pub const UNICODE_TEXT: &str = "CF_UNICODETEXT";
pub const HDROP: &str = "CF_HDROP";
pub const DIB: &str = "CF_DIB";
pub const DIBV5: &str = "CF_DIBV5";
/// Registered formats.
pub const PNG: &str = "PNG";
pub const PNG_MIME: &str = "image/png";
pub const RTF: &str = "Rich Text Format";
pub const HTML: &str = "HTML Format";
/// Virtual files (an attachment, a file inside an archive): not readable as paths.
pub const FILE_DESCRIPTORS: [&str; 2] = ["FileGroupDescriptorW", "FileGroupDescriptor"];
/// The markers Windows' own clipboard history and cloud clipboard honour.
pub const EXCLUDE_FROM_MONITOR: &str = "ExcludeClipboardContentFromMonitorProcessing";
pub const CAN_INCLUDE_IN_HISTORY: &str = "CanIncludeInClipboardHistory";
pub const CAN_UPLOAD_TO_CLOUD: &str = "CanUploadToCloudClipboard";
/// The marker older clipboard viewers honour.
pub const VIEWER_IGNORE: &str = "Clipboard Viewer Ignore";
/// What the type list holds for `CanIncludeInClipboardHistory` with the value 0.
pub const HISTORY_REFUSED: &str = "CanIncludeInClipboardHistory=0";

/// The image formats read, best first: PNG keeps transparency, `CF_DIBV5` may, `CF_DIB` does not.
pub const IMAGES: [&str; 4] = [PNG, PNG_MIME, DIBV5, DIB];

/// The clipboard format names for each decision of `read_offer`.
pub const KINDS: Kinds = Kinds {
    file_url: &[HDROP],
    other_files: &FILE_DESCRIPTORS,
    image: &IMAGES,
    text: &[UNICODE_TEXT],
    concealed: &[EXCLUDE_FROM_MONITOR, HISTORY_REFUSED, VIEWER_IGNORE],
    transient: &[],
};

/// The most pixel bytes a DIB is read or built with: an 8K screen at 32 bits per pixel.
pub const MAX_PIXEL_BYTES: usize = 128 * 1024 * 1024;
/// The bytes of a 32-bit pixel buffer for a `width` by `height` image; `None` when empty or
/// over `MAX_PIXEL_BYTES`. Checked before such a buffer is filled or built.
pub fn pixel_bytes(width: u32, height: u32) -> Option<usize> {
    usize::try_from(width)
        .ok()?
        .checked_mul(4)?
        .checked_mul(usize::try_from(height).ok()?)
        .filter(|&len| len > 0 && len <= MAX_PIXEL_BYTES)
}
/// The largest `CF_DIB` / `CF_DIBV5` block read: the pixels, a header, masks and colour table.
pub const MAX_DIB_BYTES: usize = MAX_PIXEL_BYTES + 2048;
/// The most pixels a clipboard image is converted to PNG with: as many as a 24-bit DIB within
/// `MAX_DIB_BYTES` holds (about 44.7 million: a 42 MP photo, an 8K screen). WIC converts in
/// strips, so the cost grows with the pixels, not with a 32-bit buffer of them.
pub const MAX_CONVERTED_PIXELS: u64 = MAX_DIB_BYTES as u64 / 3;

/// Whether a `width` by `height` image is converted: not empty and within
/// `MAX_CONVERTED_PIXELS`. Checked before any conversion, as a few header bytes can claim a size
/// that takes minutes to convert.
pub fn convertible(width: u32, height: u32) -> bool {
    let pixels = u64::from(width) * u64::from(height);
    pixels > 0 && pixels <= MAX_CONVERTED_PIXELS
}
/// The largest `CF_HDROP` block read.
pub const MAX_DROPFILES_BYTES: usize = 4 * 1024 * 1024;

/// The type-list name of the standard format `id`; `None` for one `read_offer` never decides on.
pub fn standard_name(id: u32) -> Option<&'static str> {
    match id {
        CF_UNICODETEXT => Some(UNICODE_TEXT),
        CF_HDROP => Some(HDROP),
        CF_DIB => Some(DIB),
        CF_DIBV5 => Some(DIBV5),
        _ => None,
    }
}

/// Whether the format named `name` decides by its value (its first DWORD), not by its presence.
pub fn decides_by_value(name: &str) -> bool {
    name == CAN_INCLUDE_IN_HISTORY
}

/// The type list `read_offer` gets for the offered formats: each name, with the value of a
/// format that `decides_by_value` (`None` when it could not be read). Next to text and without a
/// PNG, the DIBs are left out, so the offer reads as text.
pub fn offered_types<'a>(formats: impl IntoIterator<Item = (&'a str, Option<u32>)>) -> Vec<String> {
    let mut types: Vec<String> = formats
        .into_iter()
        .map(|(name, value)| {
            if decides_by_value(name) && value == Some(0) {
                HISTORY_REFUSED.to_owned()
            } else {
                name.to_owned()
            }
        })
        .collect();
    let offers = |name: &str| types.iter().any(|offered| offered == name);
    // Windows synthesizes DIBs from any CF_BITMAP, such as the one a spreadsheet adds to cells.
    if offers(UNICODE_TEXT) && !offers(PNG) && !offers(PNG_MIME) {
        types.retain(|name| name != DIB && name != DIBV5);
    }
    types
}

/// The first DWORD of a format's data (little-endian); `None` when shorter.
pub fn first_dword(bytes: &[u8]) -> Option<u32> {
    u32_at(bytes, 0)
}

/// `bytes` without the NUL bytes after the end: a clipboard block is often NUL-terminated, and
/// its allocation may be larger than its content. A PNG always ends in IEND's CRC (`...60 82`).
pub fn trim_nul(bytes: &[u8]) -> &[u8] {
    let end = bytes
        .iter()
        .rposition(|&byte| byte != 0)
        .map_or(0, |last| last + 1);
    &bytes[..end]
}

/// `CF_UNICODETEXT` bytes as text: UTF-16LE up to the first NUL (or the end when there is none);
/// an odd last byte is dropped and an unpaired surrogate becomes U+FFFD.
pub fn decode_utf16(bytes: &[u8]) -> String {
    let units: Vec<u16> = units(bytes).take_while(|&unit| unit != 0).collect();
    String::from_utf16_lossy(&units)
}

/// `text` as `CF_UNICODETEXT` bytes, NUL-terminated. Readers stop at an embedded NUL.
pub fn encode_utf16(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

/// The size of `DROPFILES`: `pFiles`, `pt` (two LONGs), `fNC`, `fWide`.
pub const DROPFILES_SIZE: usize = 20;

/// A `CF_HDROP` block for `paths`: wide names, each NUL-terminated, then one more NUL.
pub fn dropfiles(paths: &[PathBuf]) -> Vec<u8> {
    let mut block = Vec::with_capacity(DROPFILES_SIZE + 2);
    block.extend_from_slice(&(DROPFILES_SIZE as u32).to_le_bytes());
    block.extend_from_slice(&[0; 12]);
    block.extend_from_slice(&1u32.to_le_bytes());
    let mut units: Vec<u16> = Vec::new();
    for path in paths {
        units.extend(wide(path));
        units.push(0);
    }
    if paths.is_empty() {
        units.push(0);
    }
    units.push(0);
    block.extend(units.into_iter().flat_map(u16::to_le_bytes));
    block
}

/// The paths of a `CF_HDROP` block; `None` when it is malformed or names none. The ANSI form is
/// read only while it is ASCII: its code page is the writer's, which a reader cannot know.
pub fn parse_dropfiles(bytes: &[u8]) -> Option<Vec<PathBuf>> {
    let offset = usize::try_from(u32_at(bytes, 0)?).ok()?;
    let is_wide = u32_at(bytes, 16)? != 0;
    if !(DROPFILES_SIZE..=bytes.len()).contains(&offset) {
        return None;
    }
    let list = &bytes[offset..];
    let paths: Vec<PathBuf> = if is_wide {
        let units: Vec<u16> = units(list).collect();
        units
            .split(|&unit| unit == 0)
            .take_while(|name| !name.is_empty())
            .map(path_from_wide)
            .collect()
    } else {
        list.split(|&byte| byte == 0)
            .take_while(|name| !name.is_empty())
            .map(|name| {
                name.is_ascii()
                    .then(|| PathBuf::from(String::from_utf8_lossy(name).into_owned()))
            })
            .collect::<Option<_>>()?
    };
    (!paths.is_empty()).then_some(paths)
}

/// The text a files write puts next to `CF_HDROP`: one path per line, as other OSes write it.
pub fn file_names(paths: &[PathBuf]) -> String {
    let names: Vec<_> = paths.iter().map(|path| path.to_string_lossy()).collect();
    names.join("\r\n")
}

const START_FRAGMENT: &str = "<!--StartFragment-->";
const END_FRAGMENT: &str = "<!--EndFragment-->";
/// Ten digits keep the header's length fixed, so its offsets can be written before they are known.
const CF_HTML_HEADER: &str =
    "Version:0.9\r\nStartHTML:{sh}\r\nEndHTML:{eh}\r\nStartFragment:{sf}\r\nEndFragment:{ef}\r\n";

/// `html` as a CF_HTML block (NUL-terminated). Markers already in `html` stay the fragment, so a
/// read then a write keeps it as it was; otherwise all of `html` is the fragment.
pub fn encode_cf_html(html: &[u8]) -> Vec<u8> {
    let body: Vec<u8>;
    let (fragment_start, fragment_end) = match fragment_markers(html) {
        Some(range) => {
            body = html.to_vec();
            range
        }
        None => {
            let prefix = format!("<html><body>\r\n{START_FRAGMENT}");
            let mut wrapped = prefix.clone().into_bytes();
            wrapped.extend_from_slice(html);
            wrapped.extend_from_slice(format!("{END_FRAGMENT}\r\n</body></html>").as_bytes());
            body = wrapped;
            (prefix.len(), prefix.len() + html.len())
        }
    };
    let header_len = header(0, 0, 0, 0).len();
    let mut block = header(
        header_len,
        header_len + body.len(),
        header_len + fragment_start,
        header_len + fragment_end,
    )
    .into_bytes();
    block.extend_from_slice(&body);
    block.push(0);
    block
}

fn header(
    start_html: usize,
    end_html: usize,
    start_fragment: usize,
    end_fragment: usize,
) -> String {
    CF_HTML_HEADER
        .replace("{sh}", &format!("{start_html:010}"))
        .replace("{eh}", &format!("{end_html:010}"))
        .replace("{sf}", &format!("{start_fragment:010}"))
        .replace("{ef}", &format!("{end_fragment:010}"))
}

/// Where the fragment between the markers starts and ends in `html`.
fn fragment_markers(html: &[u8]) -> Option<(usize, usize)> {
    let start = find(html, START_FRAGMENT.as_bytes())? + START_FRAGMENT.len();
    let end = start + find(&html[start..], END_FRAGMENT.as_bytes())?;
    Some((start, end))
}

/// The HTML document of a CF_HTML block: `StartHTML..EndHTML`, else the fragment, else all after
/// the header. Tolerates any key order, extra keys, `\n` line ends, padding, `-1` for "absent",
/// an end past the block (clamped) and trailing NULs; `None` when nothing is left.
pub fn decode_cf_html(block: &[u8]) -> Option<Vec<u8>> {
    let block = trim_nul(block);
    let markup = find(block, b"<").unwrap_or(block.len());
    let head = String::from_utf8_lossy(&block[..markup]);
    let value = |key: &str| -> Option<usize> {
        head.lines().find_map(|line| {
            let (name, number) = line.split_once(':')?;
            if !name.trim().eq_ignore_ascii_case(key) {
                return None;
            }
            usize::try_from(number.trim().parse::<i64>().ok()?).ok()
        })
    };
    let range = |start: Option<usize>, end: Option<usize>| -> Option<(usize, usize)> {
        let (start, end) = (start?, end?.min(block.len()));
        (start < end).then_some((start, end))
    };
    let (start, end) = range(value("StartHTML"), value("EndHTML"))
        .or_else(|| range(value("StartFragment"), value("EndFragment")))
        .or_else(|| range(Some(markup), Some(block.len())))?;
    Some(block[start..end].to_vec())
}

/// Decoded pixels: rows top to bottom, 4 bytes per pixel in B, G, R, A order, alpha not
/// premultiplied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bgra {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

const BITMAPFILEHEADER_SIZE: usize = 14;
const BITMAPINFOHEADER_SIZE: u32 = 40;
const BITMAPV5HEADER_SIZE: u32 = 124;
const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;
const BI_ALPHABITFIELDS: u32 = 6;
/// `LCS_sRGB` ('sRGB') and `LCS_GM_IMAGES`.
const LCS_SRGB: u32 = 0x7352_4742;
const LCS_GM_IMAGES: u32 = 4;

/// A bottom-up 32-bit DIB of `image`: `CF_DIBV5` (with an alpha mask) when `v5`, else `CF_DIB`
/// (`BI_RGB`, whose fourth byte readers ignore). `None` when the sizes do not match or are too
/// large.
pub fn encode_dib(image: &Bgra, v5: bool) -> Option<Vec<u8>> {
    let stride = usize::try_from(image.width).ok()?.checked_mul(4)?;
    let size = pixel_bytes(image.width, image.height)?;
    let width = i32::try_from(image.width).ok()?;
    let height = i32::try_from(image.height).ok()?;
    if size != image.pixels.len() {
        return None;
    }
    let header_size = if v5 {
        BITMAPV5HEADER_SIZE
    } else {
        BITMAPINFOHEADER_SIZE
    };
    let mut dib = Vec::with_capacity(header_size as usize + size);
    dib.extend_from_slice(&header_size.to_le_bytes());
    dib.extend_from_slice(&width.to_le_bytes());
    dib.extend_from_slice(&height.to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes());
    dib.extend_from_slice(&32u16.to_le_bytes());
    dib.extend_from_slice(&(if v5 { BI_BITFIELDS } else { BI_RGB }).to_le_bytes());
    dib.extend_from_slice(&u32::try_from(size).ok()?.to_le_bytes());
    dib.extend_from_slice(&[0; 16]);
    if v5 {
        for mask in [0x00FF_0000u32, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000] {
            dib.extend_from_slice(&mask.to_le_bytes());
        }
        dib.extend_from_slice(&LCS_SRGB.to_le_bytes());
        dib.extend_from_slice(&[0; 48]);
        dib.extend_from_slice(&LCS_GM_IMAGES.to_le_bytes());
        dib.extend_from_slice(&[0; 12]);
    }
    for row in image.pixels.chunks_exact(stride).rev() {
        dib.extend_from_slice(row);
    }
    Some(dib)
}

/// A BMP file of a `CF_DIB` / `CF_DIBV5` block, for an image decoder: the block behind a file
/// header whose pixel offset skips the info header, the colour masks that follow a 40-byte
/// header, and the colour table. 32-bit pixels whose alpha bytes are all 0 become opaque. `None`
/// for an OS/2 header, a block or a claimed size too large, or one whose pixels would start at or
/// past its end.
pub fn bmp_file(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() > MAX_DIB_BYTES {
        return None;
    }
    let header_size = u32_at(dib, 0)?;
    // A negative height is a top-down image.
    let height = i32::from_le_bytes(u32_at(dib, 8)?.to_le_bytes()).unsigned_abs();
    if !convertible(u32_at(dib, 4)?, height) {
        return None;
    }
    let bit_count = u16_at(dib, 14)?;
    let compression = u32_at(dib, 16)?;
    let colours_used = u32_at(dib, 32)?;
    if header_size < BITMAPINFOHEADER_SIZE || header_size as usize > dib.len() {
        return None;
    }
    let masks = match (header_size, compression) {
        (BITMAPINFOHEADER_SIZE, BI_BITFIELDS) => 12,
        (BITMAPINFOHEADER_SIZE, BI_ALPHABITFIELDS) => 16,
        _ => 0,
    };
    let colours = match (colours_used, bit_count) {
        (0, 1..=8) => 1u64 << bit_count,
        (used, _) => u64::from(used),
    };
    let offset = BITMAPFILEHEADER_SIZE as u64 + u64::from(header_size) + masks + colours * 4;
    let file_size = (BITMAPFILEHEADER_SIZE + dib.len()) as u64;
    if offset >= file_size {
        return None;
    }
    let mut file = Vec::with_capacity(file_size as usize);
    file.extend_from_slice(b"BM");
    file.extend_from_slice(&u32::try_from(file_size).ok()?.to_le_bytes());
    file.extend_from_slice(&[0; 4]);
    file.extend_from_slice(&u32::try_from(offset).ok()?.to_le_bytes());
    file.extend_from_slice(dib);
    if bit_count == 32 {
        opaque_if_alpha_unset(&mut file[offset as usize..]);
    }
    Some(file)
}

/// Sets every alpha byte of the 32-bit `pixels` to 0xFF when all are 0.
fn opaque_if_alpha_unset(pixels: &mut [u8]) {
    // GDI captures and system-made CF_DIBV5 blocks carry alpha 0 on opaque pixels.
    if pixels.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 0) {
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel[3] = 0xFF;
        }
    }
}

/// One format a write puts on the clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Format {
    Standard(u32),
    Registered(&'static str),
}

/// What a write puts on the clipboard, in order, as the other OSes write it: text with its
/// formatting; an image as PNG and, when its `pixels` are known, as `CF_DIBV5` and `CF_DIB` for
/// apps that read no PNG; files as `CF_HDROP` and their paths as text. `concealed` puts first the
/// markers that keep it out of Windows' clipboard history, its cloud clipboard, other monitors and
/// older clipboard viewers.
pub fn offer(
    content: &PasteboardContent,
    rich: &RichText,
    concealed: bool,
    pixels: Option<&Bgra>,
) -> Vec<(Format, Vec<u8>)> {
    let mut entries = Vec::new();
    if concealed {
        // First, so a write that fails part-way never leaves the secret unmarked.
        for marker in [
            EXCLUDE_FROM_MONITOR,
            CAN_INCLUDE_IN_HISTORY,
            CAN_UPLOAD_TO_CLOUD,
            VIEWER_IGNORE,
        ] {
            entries.push((Format::Registered(marker), 0u32.to_le_bytes().to_vec()));
        }
    }
    match content {
        PasteboardContent::Text(text) => {
            entries.push((Format::Standard(CF_UNICODETEXT), encode_utf16(text)));
            if let Some(html) = rich.html.as_ref().filter(|html| !html.is_empty()) {
                entries.push((Format::Registered(HTML), encode_cf_html(html)));
            }
            if let Some(rtf) = rich.rtf.as_ref().filter(|rtf| !rtf.is_empty()) {
                let mut block = rtf.clone();
                block.push(0);
                entries.push((Format::Registered(RTF), block));
            }
        }
        PasteboardContent::Image(png) => {
            entries.push((Format::Registered(PNG), png.clone()));
            for (id, v5) in [(CF_DIBV5, true), (CF_DIB, false)] {
                if let Some(dib) = pixels.and_then(|pixels| encode_dib(pixels, v5)) {
                    entries.push((Format::Standard(id), dib));
                }
            }
        }
        PasteboardContent::Files(paths) => {
            entries.push((Format::Standard(CF_HDROP), dropfiles(paths)));
            entries.push((
                Format::Standard(CF_UNICODETEXT),
                encode_utf16(&file_names(paths)),
            ));
        }
    }
    entries
}

fn units(bytes: &[u8]) -> impl Iterator<Item = u16> + '_ {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// A path's UTF-16 units: exact on Windows, from its UTF-8 form elsewhere (tests only).
fn wide(path: &Path) -> Vec<u16> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str().encode_wide().collect()
    }
    #[cfg(not(windows))]
    {
        path.to_string_lossy().encode_utf16().collect()
    }
}

fn path_from_wide(units: &[u16]) -> PathBuf {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(units).into()
    }
    #[cfg(not(windows))]
    {
        String::from_utf16_lossy(units).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PasteboardRead;
    use crate::pasteboard_kind::{RawPasteboard, read_offer};

    fn types(names: &[(&str, Option<u32>)]) -> Vec<String> {
        offered_types(names.iter().copied())
    }

    /// A clipboard that holds every form; `read_offer` takes what the types decide.
    struct Everything;

    impl RawPasteboard for Everything {
        fn files(&self) -> Option<Vec<PathBuf>> {
            Some(vec![PathBuf::from("C:\\a.txt")])
        }
        fn image_png(&self) -> anyhow::Result<Option<Vec<u8>>> {
            Ok(Some(vec![0x89]))
        }
        fn text(&self) -> Option<String> {
            Some("text".into())
        }
        fn source_app(&self) -> Option<crate::AppId> {
            None
        }
        fn rtf(&self) -> Option<Vec<u8>> {
            Some(b"{\\rtf1}".to_vec())
        }
        fn html(&self) -> Option<Vec<u8>> {
            Some(b"<b>x</b>".to_vec())
        }
    }

    fn read(names: &[(&str, Option<u32>)]) -> PasteboardRead {
        read_offer(&types(names), &KINDS, &Everything).unwrap()
    }

    fn content(read: PasteboardRead) -> Option<PasteboardContent> {
        match read {
            PasteboardRead::Content { content, .. } => Some(content),
            _ => None,
        }
    }

    #[test]
    fn every_exclusion_marker_conceals_whatever_comes_with_it() {
        for marker in [EXCLUDE_FROM_MONITOR, VIEWER_IGNORE] {
            assert_eq!(
                read(&[(UNICODE_TEXT, None), (marker, None)]),
                PasteboardRead::Concealed
            );
            assert_eq!(
                read(&[(marker, Some(1)), (HDROP, None)]),
                PasteboardRead::Concealed,
                "any value"
            );
            assert_eq!(read(&[(marker, None)]), PasteboardRead::Concealed, "alone");
        }
        assert_eq!(
            read(&[(PNG, None), (CAN_INCLUDE_IN_HISTORY, Some(0))]),
            PasteboardRead::Concealed
        );
        assert_eq!(
            read(&[
                (CAN_INCLUDE_IN_HISTORY, Some(0)),
                (EXCLUDE_FROM_MONITOR, None),
                (UNICODE_TEXT, None)
            ]),
            PasteboardRead::Concealed,
            "both markers"
        );
    }

    #[test]
    fn the_history_format_conceals_only_with_the_value_zero() {
        for value in [Some(1), Some(u32::MAX), None] {
            assert_eq!(
                content(read(&[
                    (UNICODE_TEXT, None),
                    (CAN_INCLUDE_IN_HISTORY, value)
                ])),
                Some(PasteboardContent::Text("text".into())),
                "{value:?}"
            );
        }
        assert_eq!(
            content(read(&[
                (UNICODE_TEXT, None),
                (CAN_UPLOAD_TO_CLOUD, Some(0))
            ])),
            Some(PasteboardContent::Text("text".into())),
            "the cloud marker alone keeps it in the history"
        );
        assert_eq!(
            types(&[(CAN_INCLUDE_IN_HISTORY, Some(0))]),
            [HISTORY_REFUSED]
        );
        assert_eq!(
            types(&[(CAN_INCLUDE_IN_HISTORY, Some(1))]),
            [CAN_INCLUDE_IN_HISTORY]
        );
        assert_eq!(
            types(&[(UNICODE_TEXT, Some(0))]),
            [UNICODE_TEXT],
            "only that format decides by value"
        );
    }

    #[test]
    fn files_win_and_virtual_files_never_become_their_icon() {
        let files = read(&[(UNICODE_TEXT, None), (DIB, None), (HDROP, None)]);
        assert_eq!(
            content(files),
            Some(PasteboardContent::Files(vec![PathBuf::from("C:\\a.txt")]))
        );
        for descriptor in FILE_DESCRIPTORS {
            assert_eq!(
                read(&[(descriptor, None), (DIB, None)]),
                PasteboardRead::Empty,
                "{descriptor}"
            );
        }
        assert_eq!(
            content(read(&[(DIBV5, None), (UNICODE_TEXT, None)])),
            Some(PasteboardContent::Text("text".into()))
        );
        assert!(matches!(
            content(read(&[(PNG_MIME, None)])),
            Some(PasteboardContent::Image(_))
        ));
        assert_eq!(read(&[]), PasteboardRead::Empty);
        assert_eq!(read(&[("Ole Private Data", None)]), PasteboardRead::Empty);
    }

    #[test]
    fn text_keeps_its_formatting_and_an_image_none() {
        let PasteboardRead::Content { rich, .. } =
            read(&[(UNICODE_TEXT, None), (HTML, None), (RTF, None)])
        else {
            panic!("text");
        };
        assert!(rich.rtf.is_some() && rich.html.is_some());
        let PasteboardRead::Content { rich, .. } = read(&[(PNG, None), (HTML, None)]) else {
            panic!("image");
        };
        assert!(rich.is_empty());
    }

    #[test]
    fn standard_names_cover_the_formats_read() {
        assert_eq!(standard_name(CF_UNICODETEXT), Some(UNICODE_TEXT));
        assert_eq!(standard_name(CF_HDROP), Some(HDROP));
        assert_eq!(standard_name(CF_DIB), Some(DIB));
        assert_eq!(standard_name(CF_DIBV5), Some(DIBV5));
        assert_eq!(
            standard_name(1),
            None,
            "CF_TEXT comes as CF_UNICODETEXT too"
        );
        assert_eq!(standard_name(0), None);
        assert_eq!(standard_name(FIRST_REGISTERED), None);
    }

    #[test]
    fn the_first_dword_needs_four_bytes() {
        assert_eq!(first_dword(&[]), None);
        assert_eq!(first_dword(&[0, 0, 0]), None);
        assert_eq!(first_dword(&[0, 0, 0, 0]), Some(0));
        assert_eq!(
            first_dword(&[1, 0, 0, 0, 9, 9]),
            Some(1),
            "the rest is ignored"
        );
        assert_eq!(first_dword(&[0xFF; 4]), Some(u32::MAX));
    }

    #[test]
    fn trailing_nuls_are_trimmed_and_nothing_else() {
        assert_eq!(trim_nul(b""), b"");
        assert_eq!(trim_nul(b"\0\0"), b"");
        assert_eq!(trim_nul(b"a\0b\0\0"), b"a\0b");
        assert_eq!(trim_nul(b"ab"), b"ab");
        let png_end = [0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82];
        let mut padded = png_end.to_vec();
        padded.extend([0; 7]);
        assert_eq!(trim_nul(&padded), png_end, "a PNG keeps its last byte");
    }

    #[test]
    fn utf16_text_ends_at_the_first_nul() {
        assert_eq!(decode_utf16(&encode_utf16("")), "");
        let mixed = "Grüße 🦀\r\nline";
        assert_eq!(decode_utf16(&encode_utf16(mixed)), mixed);
        assert_eq!(encode_utf16("a"), [b'a', 0, 0, 0], "NUL-terminated");
        assert_eq!(
            decode_utf16(&[b'a', 0, 0, 0, b'b', 0]),
            "a",
            "an embedded NUL ends it"
        );
        assert_eq!(decode_utf16(&[b'a', 0, b'b', 0]), "ab", "no terminator");
        assert_eq!(decode_utf16(&[b'a', 0, b'b']), "a", "an odd last byte");
        assert_eq!(decode_utf16(b"a"), "");
        assert_eq!(decode_utf16(&[]), "");
        assert_eq!(
            decode_utf16(&[0x00, 0xD8, b'a', 0]),
            "\u{FFFD}a",
            "an unpaired surrogate"
        );
        let long = "x".repeat(10_000);
        assert_eq!(decode_utf16(&encode_utf16(&long)), long);
    }

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn dropfiles_round_trip() {
        for names in [
            &["C:\\one.txt"][..],
            &[
                "C:\\Users\\Public\\a b.png",
                "D:\\ü\\🦀.txt",
                "\\\\server\\share\\f",
            ],
        ] {
            let block = dropfiles(&paths(names));
            assert_eq!(u32_at(&block, 0), Some(DROPFILES_SIZE as u32));
            assert_eq!(u32_at(&block, 16), Some(1), "wide");
            assert_eq!(&block[block.len() - 4..], [0; 4], "double NUL");
            assert_eq!(parse_dropfiles(&block), Some(paths(names)));
        }
        let empty = dropfiles(&[]);
        assert_eq!(empty.len(), DROPFILES_SIZE + 4);
        assert_eq!(parse_dropfiles(&empty), None, "no files");
    }

    fn header(offset: u32, wide: bool) -> Vec<u8> {
        let mut block = offset.to_le_bytes().to_vec();
        block.extend([0; 12]);
        block.extend(u32::from(wide).to_le_bytes());
        block
    }

    #[test]
    fn malformed_dropfiles_are_refused() {
        assert_eq!(parse_dropfiles(&[]), None);
        assert_eq!(
            parse_dropfiles(&header(20, true)[..19]),
            None,
            "short header"
        );
        assert_eq!(parse_dropfiles(&header(20, true)), None, "no list");
        let mut block = header(19, true);
        block.extend(encode_utf16("C:\\a"));
        assert_eq!(
            parse_dropfiles(&block),
            None,
            "the list overlaps the header"
        );
        let mut block = header(30, true);
        block.extend(encode_utf16("C:"));
        assert_eq!(
            parse_dropfiles(&block),
            None,
            "the list starts past the end"
        );
        let mut block = header(20, true);
        block.extend([0, 0, b'C', 0]);
        assert_eq!(parse_dropfiles(&block), None, "an empty first name ends it");
    }

    #[test]
    fn dropfiles_from_lenient_writers_are_read() {
        let mut block = header(24, true);
        block.extend([0xEE; 4]);
        block.extend(encode_utf16("C:\\a"));
        assert_eq!(parse_dropfiles(&block), Some(paths(&["C:\\a"])), "a gap");
        let mut block = header(20, true);
        block.extend("C:\\a".encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(
            parse_dropfiles(&block),
            Some(paths(&["C:\\a"])),
            "no terminator"
        );
        block.push(b'x');
        assert_eq!(
            parse_dropfiles(&block),
            Some(paths(&["C:\\a"])),
            "an odd byte"
        );
    }

    #[test]
    fn ansi_dropfiles_are_read_only_while_ascii() {
        let mut block = header(20, false);
        block.extend(b"C:\\a.txt\0D:\\b\0\0");
        assert_eq!(
            parse_dropfiles(&block),
            Some(paths(&["C:\\a.txt", "D:\\b"]))
        );
        let mut block = header(20, false);
        block.extend(b"C:\\a\0C:\\\xFC\0\0");
        assert_eq!(parse_dropfiles(&block), None, "the code page is unknown");
    }

    #[test]
    fn file_names_are_one_per_line() {
        assert_eq!(file_names(&[]), "");
        assert_eq!(file_names(&paths(&["C:\\a"])), "C:\\a");
        assert_eq!(file_names(&paths(&["C:\\a", "C:\\b"])), "C:\\a\r\nC:\\b");
    }

    /// The offsets of a CF_HTML header, as written.
    fn offsets(block: &[u8]) -> [usize; 4] {
        let head = String::from_utf8_lossy(block);
        ["StartHTML:", "EndHTML:", "StartFragment:", "EndFragment:"].map(|key| {
            let at = head.find(key).unwrap() + key.len();
            head[at..at + 10].parse().unwrap()
        })
    }

    #[test]
    fn cf_html_offsets_point_at_the_document_and_the_fragment() {
        for html in [&b"<b>bold</b>"[..], "<p>Grüße 🦀</p>".as_bytes(), b""] {
            let block = encode_cf_html(html);
            let [start, end, fragment_start, fragment_end] = offsets(&block);
            assert_eq!(&block[fragment_start..fragment_end], html, "in bytes");
            assert!(block[start..].starts_with(b"<html>"));
            assert!(block[..end].ends_with(b"</html>"));
            assert_eq!(end + 1, block.len(), "then one NUL");
            assert!(block[..fragment_start].ends_with(START_FRAGMENT.as_bytes()));
            assert!(block[fragment_end..].starts_with(END_FRAGMENT.as_bytes()));
        }
    }

    #[test]
    fn cf_html_keeps_the_markers_it_finds_so_a_read_and_a_write_change_nothing() {
        let document = b"<html><body><!--StartFragment--><i>x</i><!--EndFragment--></body></html>";
        let block = encode_cf_html(document);
        let [start, end, fragment_start, fragment_end] = offsets(&block);
        assert_eq!(&block[start..end], document);
        assert_eq!(&block[fragment_start..fragment_end], b"<i>x</i>");
        let read = decode_cf_html(&block).unwrap();
        assert_eq!(read, document);
        assert_eq!(encode_cf_html(&read), block);
        let only_start = encode_cf_html(b"<!--StartFragment--><i>x</i>");
        let [start, ..] = offsets(&only_start);
        assert!(
            only_start[start..].starts_with(b"<html><body>"),
            "one marker is none"
        );
    }

    #[test]
    fn cf_html_from_real_writers_is_read() {
        let body = "<html><body><!--StartFragment-->hi<!--EndFragment--></body></html>";
        let head = "Version:1.0\nStartHTML:0000000105\nEndHTML:0000000171\n\
                    StartFragment:0000000137\nEndFragment:0000000139\n";
        let head = format!("{head:<105}");
        let block = format!("{head}{body}").into_bytes();
        assert_eq!(block.len(), 171);
        assert_eq!(
            decode_cf_html(&block).unwrap(),
            body.as_bytes(),
            "\\n line ends"
        );

        let head = "Version:0.9\r\nSourceURL:https://example.org/\r\n\
                    StartFragment:113\r\nEndFragment:115\r\n";
        let block = format!("{head:<81}{body}").into_bytes();
        assert_eq!(&block[113..115], b"hi");
        assert_eq!(
            decode_cf_html(&block).unwrap(),
            b"hi",
            "no StartHTML: the fragment"
        );

        let head = "Version:1.0\r\nStartHTML:-1\r\nEndHTML:-1\r\n\
                    StartFragment:000000090\r\nEndFragment:000000092\r\n";
        let block = format!("{head:<90}hi").into_bytes();
        assert_eq!(decode_cf_html(&block).unwrap(), b"hi", "-1 means absent");

        let head = "version:0.9\r\nendhtml: 0000000062\r\nstarthtml: 0000000060\r\n";
        let block = format!("{head:<60}<p>").into_bytes();
        assert_eq!(
            decode_cf_html(&block).unwrap(),
            b"<p",
            "any order, case, spaces"
        );
    }

    #[test]
    fn broken_cf_html_offsets_fall_back() {
        let body = "<p>x</p>";
        let block = format!("Version:0.9\r\nStartHTML:10\r\nEndHTML:99999\r\n{body}");
        assert_eq!(
            decode_cf_html(block.as_bytes()).unwrap(),
            &block.as_bytes()[10..],
            "an end past the block is clamped"
        );
        let block = format!("Version:0.9\r\nStartHTML:50\r\nEndHTML:40\r\n{body}");
        assert_eq!(
            decode_cf_html(block.as_bytes()).unwrap(),
            body.as_bytes(),
            "a reversed range: all after the header"
        );
        let block = format!("Version:0.9\r\nStartHTML:abc\r\n{body}");
        assert_eq!(decode_cf_html(block.as_bytes()).unwrap(), body.as_bytes());
        let mut block = body.as_bytes().to_vec();
        block.extend([0; 5]);
        assert_eq!(
            decode_cf_html(&block).unwrap(),
            body.as_bytes(),
            "no header, trailing NULs"
        );
        assert_eq!(decode_cf_html(b""), None);
        assert_eq!(decode_cf_html(b"\0\0"), None);
        assert_eq!(
            decode_cf_html(b"Version:0.9\r\nStartHTML:5\r\nEndHTML:5\r\n"),
            None,
            "nothing left"
        );
        let block = encode_cf_html(b"<b>x</b>");
        let [start, end, ..] = offsets(&block);
        let read = decode_cf_html(&block).unwrap();
        assert_eq!(read, &block[start..end]);
        assert!(
            read.starts_with(b"<") && read.ends_with(b">"),
            "not off by one"
        );
    }

    fn image(width: u32, height: u32) -> Bgra {
        let pixels = (0..width * height * 4).map(|index| index as u8).collect();
        Bgra {
            width,
            height,
            pixels,
        }
    }

    #[test]
    fn dibs_are_bottom_up_32_bit_with_the_header_each_format_wants() {
        let picture = image(2, 3);
        let v5 = encode_dib(&picture, true).unwrap();
        assert_eq!(u32_at(&v5, 0), Some(124));
        assert_eq!(u32_at(&v5, 4), Some(2));
        assert_eq!(u32_at(&v5, 8), Some(3), "a positive height: bottom-up");
        assert_eq!(u16_at(&v5, 12), Some(1));
        assert_eq!(u16_at(&v5, 14), Some(32));
        assert_eq!(u32_at(&v5, 16), Some(BI_BITFIELDS));
        assert_eq!(u32_at(&v5, 20), Some(24), "the image size");
        assert_eq!(u32_at(&v5, 40), Some(0x00FF_0000), "the red mask");
        assert_eq!(u32_at(&v5, 52), Some(0xFF00_0000), "the alpha mask");
        assert_eq!(u32_at(&v5, 56), Some(LCS_SRGB));
        assert_eq!(u32_at(&v5, 108), Some(LCS_GM_IMAGES));
        assert_eq!(v5.len(), 124 + 24);
        assert_eq!(&v5[124..132], &picture.pixels[16..24], "the last row first");
        assert_eq!(&v5[140..], &picture.pixels[..8]);
        let dib = encode_dib(&picture, false).unwrap();
        assert_eq!(u32_at(&dib, 0), Some(40));
        assert_eq!(u32_at(&dib, 16), Some(BI_RGB));
        assert_eq!(&dib[40..], &v5[124..], "the same pixels");
        assert_eq!(
            encode_dib(&image(1, 1), false).unwrap().len(),
            44,
            "the smallest"
        );
    }

    #[test]
    fn dibs_with_mismatched_or_impossible_sizes_are_refused() {
        assert_eq!(encode_dib(&image(0, 3), true), None);
        assert_eq!(encode_dib(&image(3, 0), true), None);
        let mut short = image(2, 2);
        short.pixels.pop();
        assert_eq!(encode_dib(&short, true), None);
        let mut long = image(2, 2);
        long.pixels.push(0);
        assert_eq!(encode_dib(&long, false), None);
        let huge = Bgra {
            width: u32::MAX,
            height: 2,
            pixels: Vec::new(),
        };
        assert_eq!(encode_dib(&huge, true), None);
    }

    fn info_header(size: u32, bit_count: u16, compression: u32, colours_used: u32) -> Vec<u8> {
        let mut header = size.to_le_bytes().to_vec();
        header.extend(1i32.to_le_bytes());
        header.extend(1i32.to_le_bytes());
        header.extend(1u16.to_le_bytes());
        header.extend(bit_count.to_le_bytes());
        header.extend(compression.to_le_bytes());
        header.extend([0; 12]);
        header.extend(colours_used.to_le_bytes());
        header.extend([0; 4]);
        header.resize(size.max(40) as usize, 0);
        header
    }

    fn with_pixels(mut header: Vec<u8>, extra: usize) -> Vec<u8> {
        header.extend(vec![0x7F; extra]);
        header
    }

    fn pixel_offset(dib: &[u8]) -> Option<u32> {
        let file = bmp_file(dib)?;
        assert_eq!(&file[..2], b"BM");
        assert_eq!(u32_at(&file, 2), Some(file.len() as u32));
        assert_eq!(u32_at(&file, 6), Some(0), "reserved");
        assert_eq!(&file[14..], dib);
        u32_at(&file, 10)
    }

    #[test]
    fn the_bmp_pixel_offset_skips_masks_and_the_colour_table() {
        let ours = encode_dib(&image(1, 1), false).unwrap();
        assert_eq!(pixel_offset(&ours), Some(14 + 40));
        let ours = encode_dib(&image(1, 1), true).unwrap();
        assert_eq!(pixel_offset(&ours), Some(14 + 124));
        let cases = [
            (info_header(40, 24, BI_RGB, 0), 4, 54, "true colour"),
            (info_header(40, 32, BI_BITFIELDS, 0), 16, 54 + 12, "masks"),
            (
                info_header(40, 32, BI_ALPHABITFIELDS, 0),
                20,
                54 + 16,
                "4 masks",
            ),
            (
                info_header(124, 32, BI_BITFIELDS, 0),
                4,
                14 + 124,
                "masks in V5",
            ),
            (
                info_header(108, 32, BI_BITFIELDS, 0),
                4,
                14 + 108,
                "masks in V4",
            ),
            (
                info_header(40, 8, BI_RGB, 0),
                1024 + 4,
                54 + 1024,
                "a full table",
            ),
            (info_header(40, 1, BI_RGB, 0), 8 + 4, 54 + 8, "two colours"),
            (
                info_header(40, 8, BI_RGB, 16),
                64 + 1,
                54 + 64,
                "a short table",
            ),
            (
                info_header(40, 24, BI_RGB, 2),
                8 + 3,
                54 + 8,
                "beside true colour",
            ),
        ];
        for (header, extra, offset, case) in cases {
            assert_eq!(
                pixel_offset(&with_pixels(header, extra)),
                Some(offset),
                "{case}"
            );
        }
    }

    #[test]
    fn dibs_without_pixels_or_with_odd_headers_make_no_bmp() {
        let header = info_header(40, 24, BI_RGB, 0);
        assert_eq!(bmp_file(&[]), None);
        assert_eq!(bmp_file(&header[..39]), None, "a truncated header");
        assert_eq!(bmp_file(&header), None, "no pixels");
        let table = info_header(40, 8, BI_RGB, 0);
        assert_eq!(
            bmp_file(&with_pixels(table.clone(), 1024)),
            None,
            "only the table"
        );
        assert!(
            bmp_file(&with_pixels(table, 1025)).is_some(),
            "one pixel byte"
        );
        let mut os2 = with_pixels(header.clone(), 8);
        os2[..4].copy_from_slice(&12u32.to_le_bytes());
        assert_eq!(bmp_file(&os2), None, "an OS/2 header");
        let mut lying = with_pixels(header, 8);
        lying[..4].copy_from_slice(&500u32.to_le_bytes());
        assert_eq!(bmp_file(&lying), None, "a header longer than the block");
        let huge_table = info_header(40, 24, BI_RGB, u32::MAX);
        assert_eq!(bmp_file(&with_pixels(huge_table, 8)), None, "a huge table");
        assert_eq!(bmp_file(&vec![0; MAX_DIB_BYTES + 1]), None, "too large");
    }

    fn sized(width: i32, height: i32, bits: u16) -> Vec<u8> {
        let mut dib = with_pixels(info_header(40, bits, BI_RGB, 0), 16);
        dib[4..8].copy_from_slice(&width.to_le_bytes());
        dib[8..12].copy_from_slice(&height.to_le_bytes());
        dib
    }

    #[test]
    fn pixel_bytes_stop_at_the_cap() {
        let side = 4096u32;
        let at_cap = (MAX_PIXEL_BYTES / 4) as u32 / side;
        assert_eq!(pixel_bytes(1, 1), Some(4), "one pixel");
        assert_eq!(
            pixel_bytes(side, at_cap),
            Some(MAX_PIXEL_BYTES),
            "at the cap"
        );
        assert_eq!(pixel_bytes(side, at_cap + 1), None, "one row over");
        assert_eq!(pixel_bytes(side + 1, at_cap), None, "one column over");
        assert_eq!(pixel_bytes(0, 10), None, "no columns");
        assert_eq!(pixel_bytes(10, 0), None, "no rows");
        assert_eq!(pixel_bytes(u32::MAX, u32::MAX), None, "overflow");
        assert!(pixel_bytes(7680, 4320).is_some(), "an 8K screen's buffer");
    }

    #[test]
    fn every_24_bit_dib_the_block_cap_lets_in_is_converted() {
        // The most pixels a 24-bit DIB fits in `MAX_DIB_BYTES`: rows of 4 pixels need no padding.
        let (width, stride) = (4u32, 12usize);
        let rows = (MAX_DIB_BYTES - 40) / stride;
        assert!(convertible(width, u32::try_from(rows).unwrap()));
        let at_cap = u32::try_from(MAX_CONVERTED_PIXELS).unwrap();
        assert!(convertible(1, at_cap), "at the cap");
        assert!(!convertible(1, at_cap + 1), "one pixel over");
        assert!(!convertible(0, 10), "no columns");
        assert!(!convertible(10, 0), "no rows");
        assert!(!convertible(u32::MAX, u32::MAX), "no overflow");
    }

    #[test]
    fn a_42_mp_photo_and_an_8k_screen_make_a_bmp() {
        let (width, height) = (7952, 5304);
        let stride = (width * 3usize).div_ceil(4) * 4;
        assert!(
            40 + stride * height <= MAX_DIB_BYTES,
            "the 24-bit block is read"
        );
        assert!(
            pixel_bytes(7952, 5304).is_none(),
            "its 32-bit buffer would be over"
        );
        assert!(bmp_file(&sized(7952, 5304, 24)).is_some(), "24-bit photo");
        assert!(
            bmp_file(&sized(7952, -5304, 24)).is_some(),
            "top-down photo"
        );
        assert!(bmp_file(&sized(7680, 4320, 32)).is_some(), "8K screen");
    }

    #[test]
    fn a_small_dib_claiming_a_huge_image_makes_no_bmp() {
        // A 1-bit block of a few bytes may claim far more pixels than it holds.
        let at_cap = i32::try_from(MAX_CONVERTED_PIXELS).unwrap();
        assert!(bmp_file(&sized(1, at_cap, 1)).is_some(), "at the cap");
        assert!(
            bmp_file(&sized(1, -at_cap, 1)).is_some(),
            "top-down at the cap"
        );
        assert_eq!(bmp_file(&sized(1, at_cap + 1, 1)), None, "one pixel over");
        assert_eq!(
            bmp_file(&sized(1, -(at_cap + 1), 1)),
            None,
            "top-down, one pixel over"
        );
        assert_eq!(
            bmp_file(&sized(32_000, 32_000, 1)),
            None,
            "a thousand million pixels"
        );
        assert_eq!(
            bmp_file(&sized(4096, i32::MIN, 1)),
            None,
            "the lowest height"
        );
        assert_eq!(bmp_file(&sized(0, 1, 1)), None, "no columns");
    }

    fn bmp_pixels(header: Vec<u8>, pixels: &[u8]) -> Vec<u8> {
        let len = header.len();
        let mut dib = header;
        dib.extend_from_slice(pixels);
        bmp_file(&dib).unwrap()[14 + len..].to_vec()
    }

    #[test]
    fn dibs_whose_alpha_is_all_zero_are_opaque() {
        let v5 = || info_header(124, 32, BI_BITFIELDS, 0);
        let unset = [1, 2, 3, 0, 4, 5, 6, 0];
        assert_eq!(bmp_pixels(v5(), &unset), [1, 2, 3, 0xFF, 4, 5, 6, 0xFF]);
        assert_eq!(
            bmp_pixels(info_header(40, 32, BI_RGB, 0), &unset),
            [1, 2, 3, 0xFF, 4, 5, 6, 0xFF],
            "CF_DIB"
        );
        assert_eq!(
            bmp_pixels(v5(), &[0, 0, 0, 0]),
            [0, 0, 0, 0xFF],
            "one black pixel"
        );
        let mixed = [1, 2, 3, 0, 4, 5, 6, 0x80, 7, 8, 9, 0xFF];
        assert_eq!(bmp_pixels(v5(), &mixed), mixed, "mixed alpha");
        let one_set = [1, 2, 3, 0, 4, 5, 6, 1, 7, 8, 9, 0];
        assert_eq!(bmp_pixels(v5(), &one_set), one_set, "one pixel with alpha");
        let rgb = [1, 2, 3, 0, 4, 5, 6, 0];
        assert_eq!(
            bmp_pixels(info_header(40, 24, BI_RGB, 0), &rgb),
            rgb,
            "24-bit"
        );
        assert_eq!(bmp_pixels(v5(), &[0, 0, 0]), [0, 0, 0], "no whole pixel");
    }

    fn formats_of(entries: &[(Format, Vec<u8>)]) -> Vec<Format> {
        entries.iter().map(|(format, _)| format.clone()).collect()
    }

    #[test]
    fn a_text_write_offers_text_then_its_formatting() {
        let rich = RichText {
            rtf: Some(b"{\\rtf1 x}".to_vec()),
            html: Some(b"<b>x</b>".to_vec()),
        };
        let entries = offer(&PasteboardContent::Text("x".into()), &rich, false, None);
        assert_eq!(
            formats_of(&entries),
            [
                Format::Standard(CF_UNICODETEXT),
                Format::Registered(HTML),
                Format::Registered(RTF)
            ]
        );
        assert_eq!(entries[0].1, encode_utf16("x"));
        assert_eq!(entries[1].1, encode_cf_html(b"<b>x</b>"));
        assert_eq!(entries[2].1, b"{\\rtf1 x}\0");
        let empty = RichText {
            rtf: Some(Vec::new()),
            html: Some(Vec::new()),
        };
        let entries = offer(&PasteboardContent::Text(String::new()), &empty, false, None);
        assert_eq!(entries, [(Format::Standard(CF_UNICODETEXT), vec![0, 0])]);
    }

    #[test]
    fn an_image_write_adds_dibs_only_with_its_pixels() {
        let png = PasteboardContent::Image(vec![0x89, b'P']);
        let alone = offer(&png, &RichText::default(), false, None);
        assert_eq!(alone, [(Format::Registered(PNG), vec![0x89, b'P'])]);
        let picture = image(1, 2);
        let rich = RichText {
            rtf: Some(b"x".to_vec()),
            html: None,
        };
        let all = offer(&png, &rich, false, Some(&picture));
        assert_eq!(
            formats_of(&all),
            [
                Format::Registered(PNG),
                Format::Standard(CF_DIBV5),
                Format::Standard(CF_DIB)
            ],
            "rich is ignored"
        );
        assert_eq!(all[1].1, encode_dib(&picture, true).unwrap());
        assert_eq!(all[2].1, encode_dib(&picture, false).unwrap());
        let mut wrong = image(1, 2);
        wrong.pixels.pop();
        assert_eq!(offer(&png, &rich, false, Some(&wrong)), alone);
    }

    #[test]
    fn a_files_write_offers_the_drop_list_and_the_names() {
        let files = paths(&["C:\\a", "C:\\b"]);
        let content = PasteboardContent::Files(files.clone());
        let entries = offer(&content, &RichText::default(), false, None);
        assert_eq!(
            entries,
            [
                (Format::Standard(CF_HDROP), dropfiles(&files)),
                (
                    Format::Standard(CF_UNICODETEXT),
                    encode_utf16("C:\\a\r\nC:\\b")
                ),
            ]
        );
    }

    #[test]
    fn a_concealed_write_adds_every_marker_and_reads_back_as_concealed() {
        for content in [
            PasteboardContent::Text("pw".into()),
            PasteboardContent::Image(vec![1]),
            PasteboardContent::Files(paths(&["C:\\a"])),
        ] {
            let plain = offer(&content, &RichText::default(), false, None);
            let concealed = offer(&content, &RichText::default(), true, None);
            let markers = [
                EXCLUDE_FROM_MONITOR,
                CAN_INCLUDE_IN_HISTORY,
                CAN_UPLOAD_TO_CLOUD,
                VIEWER_IGNORE,
            ]
            .map(|name| (Format::Registered(name), vec![0; 4]));
            assert_eq!(&concealed[..markers.len()], markers, "markers first");
            assert_eq!(&concealed[markers.len()..], plain.as_slice());
            let offered: Vec<(&str, Option<u32>)> = concealed
                .iter()
                .filter_map(|(format, data)| match format {
                    Format::Registered(name) => Some((*name, first_dword(data))),
                    Format::Standard(id) => standard_name(*id).map(|name| (name, None)),
                })
                .collect();
            for len in 1..=offered.len() {
                assert_eq!(
                    read(&offered[..len]),
                    PasteboardRead::Concealed,
                    "a write stopped after {len} formats"
                );
            }
        }
    }

    #[test]
    fn dibs_beside_text_without_a_png_are_not_offered() {
        let text_only = [UNICODE_TEXT, HTML, RTF];
        assert_eq!(
            types(&[
                (UNICODE_TEXT, None),
                (HTML, None),
                (RTF, None),
                (DIB, None),
                (DIBV5, None)
            ]),
            text_only,
            "spreadsheet cells"
        );
        let PasteboardRead::Content { content, rich, .. } = read(&[
            (UNICODE_TEXT, None),
            (HTML, None),
            (RTF, None),
            (DIB, None),
            (DIBV5, None),
        ]) else {
            panic!("cells");
        };
        assert_eq!(content, PasteboardContent::Text("text".into()));
        assert!(rich.rtf.is_some() && rich.html.is_some());
        assert_eq!(
            types(&[(DIBV5, None), (UNICODE_TEXT, None)]),
            [UNICODE_TEXT],
            "order does not matter"
        );
        for image_only in [vec![(DIB, None)], vec![(DIBV5, None), (DIB, None)]] {
            assert_eq!(types(&image_only).len(), image_only.len());
            assert!(matches!(
                content_of(&image_only),
                Some(PasteboardContent::Image(_))
            ));
        }
        for png in [PNG, PNG_MIME] {
            let offered = [(UNICODE_TEXT, None), (png, None), (DIB, None)];
            assert_eq!(types(&offered), [UNICODE_TEXT, png, DIB], "{png}");
            assert!(matches!(
                content_of(&offered),
                Some(PasteboardContent::Image(_))
            ));
        }
        assert!(matches!(
            content_of(&[(HDROP, None), (DIB, None)]),
            Some(PasteboardContent::Files(_))
        ));
        assert!(matches!(
            content_of(&[(HDROP, None), (UNICODE_TEXT, None), (DIB, None)]),
            Some(PasteboardContent::Files(_))
        ));
        assert_eq!(
            read(&[
                (FILE_DESCRIPTORS[0], None),
                (UNICODE_TEXT, None),
                (DIB, None)
            ]),
            PasteboardRead::Empty
        );
    }

    fn content_of(names: &[(&str, Option<u32>)]) -> Option<PasteboardContent> {
        content(read(names))
    }
}
