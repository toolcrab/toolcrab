//! Decides whether a copy is stored and as which `EntryKind`: size limits, link detection and
//! image metadata. A copy that looks secret is stored too; the service marks it.

use sha2::{Digest, Sha256};
use toolcrab_platform::PasteboardContent;

use super::history::EntryKind;

/// Longer texts are skipped. Counted in characters, not bytes.
pub const MAX_TEXT_CHARS: usize = 1_000_000;
/// Larger PNGs are skipped.
pub const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
/// Copies of more files are skipped.
pub const MAX_FILES: usize = 100;

/// The entry kind for a copy, or `None` when the copy is not stored: empty or over a limit.
/// `id` names the image file (`<id>.png`).
pub fn kind_for(content: &PasteboardContent, id: &str) -> Option<EntryKind> {
    match content {
        PasteboardContent::Text(text) => {
            let too_long = text.chars().nth(MAX_TEXT_CHARS).is_some();
            if text.trim().is_empty() || too_long {
                return None;
            }
            let trimmed = text.trim();
            Some(if is_link(trimmed) {
                EntryKind::Link {
                    url: trimmed.to_string(),
                }
            } else {
                EntryKind::Text { text: text.clone() }
            })
        }
        PasteboardContent::Image(png) => {
            if png.is_empty() || png.len() > MAX_IMAGE_BYTES {
                return None;
            }
            let size = png_size(png);
            Some(EntryKind::Image {
                file: format!("{id}.png"),
                sha256: sha256_hex(png),
                width: size.map(|(width, _)| width),
                height: size.map(|(_, height)| height),
            })
        }
        PasteboardContent::Files(paths) => {
            if paths.is_empty() || paths.len() > MAX_FILES {
                return None;
            }
            Some(EntryKind::Files {
                paths: paths.clone(),
            })
        }
    }
}

/// Exactly one http(s) URL with something after the scheme and no whitespace.
fn is_link(text: &str) -> bool {
    let rest = text
        .strip_prefix("https://")
        .or_else(|| text.strip_prefix("http://"));
    rest.is_some_and(|rest| !rest.is_empty() && !text.contains(char::is_whitespace))
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Width and height from the PNG header (signature, then the IHDR chunk), if it is one.
fn png_size(png: &[u8]) -> Option<(u32, u32)> {
    const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
    if png.len() < 24 || !png.starts_with(SIGNATURE) || &png[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(png[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(png[20..24].try_into().ok()?);
    Some((width, height))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::PathBuf;

    /// The smallest valid header of a `width` × `height` PNG (no pixel data).
    pub(crate) fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
        png.extend(width.to_be_bytes());
        png.extend(height.to_be_bytes());
        png.extend([8, 6, 0, 0, 0]);
        png
    }

    fn text_kind(text: &str) -> Option<EntryKind> {
        kind_for(&PasteboardContent::Text(text.to_string()), "id")
    }

    fn files_kind(count: usize) -> Option<EntryKind> {
        let paths = (0..count)
            .map(|i| PathBuf::from(format!("/f{i}")))
            .collect();
        kind_for(&PasteboardContent::Files(paths), "id")
    }

    #[test]
    fn plain_text_is_stored_unchanged() {
        assert_eq!(
            text_kind("  hello\n"),
            Some(EntryKind::Text {
                text: "  hello\n".into()
            })
        );
    }

    #[test]
    fn unicode_text_is_stored() {
        let text = "Привет 👋 日本語";
        assert_eq!(text_kind(text), Some(EntryKind::Text { text: text.into() }));
    }

    #[test]
    fn empty_and_whitespace_only_text_is_skipped() {
        for text in ["", " ", "\n\t \r\n", "\u{00a0}\u{2003}"] {
            assert_eq!(text_kind(text), None, "{text:?}");
        }
    }

    #[test]
    fn text_limit_counts_chars_at_the_boundary() {
        assert!(
            text_kind(&"a".repeat(MAX_TEXT_CHARS - 1)).is_some(),
            "one below"
        );
        assert!(
            text_kind(&"a".repeat(MAX_TEXT_CHARS)).is_some(),
            "at the limit"
        );
        assert!(
            text_kind(&"a".repeat(MAX_TEXT_CHARS + 1)).is_none(),
            "one above"
        );
    }

    #[test]
    fn text_limit_is_chars_not_bytes() {
        // 1,000,000 chars but 3,000,000 bytes.
        assert!(text_kind(&"日".repeat(MAX_TEXT_CHARS)).is_some());
        assert!(text_kind(&"日".repeat(MAX_TEXT_CHARS + 1)).is_none());
    }

    #[test]
    fn secret_looking_text_is_stored_as_text() {
        let token = format!("gh{}", "p_aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789");
        assert_eq!(text_kind(&token), Some(EntryKind::Text { text: token }));
    }

    #[test]
    fn single_url_becomes_a_trimmed_link() {
        for (text, url) in [
            ("https://example.com", "https://example.com"),
            (
                "  http://example.com/a?b=c#d \n",
                "http://example.com/a?b=c#d",
            ),
            ("https://пример.рф/путь", "https://пример.рф/путь"),
        ] {
            assert_eq!(
                text_kind(text),
                Some(EntryKind::Link { url: url.into() }),
                "{text:?}"
            );
        }
    }

    #[test]
    fn text_that_is_not_exactly_one_url_stays_text() {
        for text in [
            "https://",
            "http://",
            "see https://example.com",
            "https://a.com https://b.com",
            "https://a.com\nhttps://b.com",
            "ftp://example.com",
            "HTTPS://EXAMPLE.COM",
            "example.com",
        ] {
            assert!(
                matches!(text_kind(text), Some(EntryKind::Text { .. })),
                "{text:?}"
            );
        }
    }

    #[test]
    fn image_gets_file_name_hash_and_size() {
        let png = png_header(640, 480);
        let kind = kind_for(&PasteboardContent::Image(png.clone()), "abc").unwrap();
        assert_eq!(
            kind,
            EntryKind::Image {
                file: "abc.png".into(),
                sha256: sha256_hex(&png),
                width: Some(640),
                height: Some(480),
            }
        );
    }

    #[test]
    fn sha256_matches_known_value() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn image_without_png_header_is_stored_without_size() {
        for bytes in [
            b"not a png at all, but long enough".to_vec(),
            png_header(1, 1)[..23].to_vec(),
            {
                let mut png = png_header(1, 1);
                png[12..16].copy_from_slice(b"IDAT");
                png
            },
        ] {
            let Some(EntryKind::Image { width, height, .. }) =
                kind_for(&PasteboardContent::Image(bytes.clone()), "id")
            else {
                panic!("not stored: {bytes:?}");
            };
            assert_eq!((width, height), (None, None), "{bytes:?}");
        }
    }

    #[test]
    fn empty_image_is_skipped() {
        assert_eq!(kind_for(&PasteboardContent::Image(Vec::new()), "id"), None);
    }

    #[test]
    fn image_limit_at_the_boundary() {
        let image = |len: usize| kind_for(&PasteboardContent::Image(vec![0; len]), "id");
        assert!(image(MAX_IMAGE_BYTES - 1).is_some(), "one below");
        assert!(image(MAX_IMAGE_BYTES).is_some(), "at the limit");
        assert!(image(MAX_IMAGE_BYTES + 1).is_none(), "one above");
    }

    #[test]
    fn a_large_screenshot_is_stored_up_to_16_mib() {
        const MIB: usize = 1024 * 1024;
        let stored = |len: usize| kind_for(&PasteboardContent::Image(vec![0; len]), "id").is_some();
        for mib in [1, 2, 8, 16] {
            assert!(stored(mib * MIB), "{mib} MiB");
        }
        assert!(!stored(17 * MIB), "17 MiB");
    }

    #[test]
    fn the_size_is_read_from_the_first_24_bytes() {
        let png = png_header(640, 480);
        assert_eq!(png_size(&png[..23]), None, "the height is cut off");
        assert_eq!(
            png_size(&png[..24]),
            Some((640, 480)),
            "nothing after the size"
        );
        assert_eq!(png_size(&png[..25]), Some((640, 480)));
    }

    #[test]
    fn files_are_stored_in_order() {
        let paths = vec![PathBuf::from("/b"), PathBuf::from("/a b/ü.txt")];
        assert_eq!(
            kind_for(&PasteboardContent::Files(paths.clone()), "id"),
            Some(EntryKind::Files { paths })
        );
    }

    #[test]
    fn file_count_limit_at_the_boundary() {
        assert!(files_kind(0).is_none(), "zero files");
        assert!(files_kind(1).is_some(), "one file");
        assert!(files_kind(MAX_FILES - 1).is_some(), "one below");
        assert!(files_kind(MAX_FILES).is_some(), "at the limit");
        assert!(files_kind(MAX_FILES + 1).is_none(), "one above");
    }
}
