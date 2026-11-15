//! Which part of a pasteboard change Toolcrab records. Pure: the caller lists the types the
//! pasteboard holds. A copy that refers to files (file URLs, the old file-name list, or a
//! file promise) is never recorded as an image: apps put the file's icon next to such
//! references, and that icon is not what the user copied.

/// Type identifiers that mean "this copy is about files".
pub const FILE_URL: &str = "public.file-url";
pub const LEGACY_FILE_NAMES: &str = "NSFilenamesPboardType";
pub const FILE_PROMISES: [&str; 3] = [
    "com.apple.pasteboard.promised-file-url",
    "com.apple.NSFilePromiseItemMetaData",
    "com.apple.pasteboard.promised-file-content-type",
];
pub const PNG: &str = "public.png";
pub const TIFF: &str = "public.tiff";
pub const TEXT: &str = "public.utf8-plain-text";
/// The formatting flavours kept next to text. RTFD and web archives are not kept.
pub const RTF: &str = "public.rtf";
pub const HTML: &str = "public.html";
/// A larger formatting flavour is dropped (the entry stays plain).
pub const MAX_RICH_BYTES: usize = 1024 * 1024;

/// Whether a formatting flavour of `len` bytes is kept.
pub fn keeps_rich(len: usize) -> bool {
    len > 0 && len <= MAX_RICH_BYTES
}

/// What to read from a pasteboard change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadAs {
    Files,
    Image,
    Text,
    /// Nothing to record (empty, or files that cannot be read as paths, such as a promise).
    Nothing,
}

/// The decision for a change whose items and pasteboard carry `types` (all of them, from
/// every item). A file URL makes it a files entry; other file references (the old list, a
/// promise) make it nothing rather than the icon image beside them; then an image; then text.
pub fn read_as<'a>(types: impl IntoIterator<Item = &'a str>) -> ReadAs {
    let (mut file_url, mut other_files, mut image, mut text) = (false, false, false, false);
    for kind in types {
        match kind {
            FILE_URL => file_url = true,
            LEGACY_FILE_NAMES => other_files = true,
            kind if FILE_PROMISES.contains(&kind) => other_files = true,
            PNG | TIFF => image = true,
            TEXT => text = true,
            _ => {}
        }
    }
    if file_url {
        ReadAs::Files
    } else if other_files {
        ReadAs::Nothing
    } else if image {
        ReadAs::Image
    } else if text {
        ReadAs::Text
    } else {
        ReadAs::Nothing
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_with_their_icon_image_are_files_only() {
        assert_eq!(
            read_as([FILE_URL, TIFF]),
            ReadAs::Files,
            "Finder: URL and icon"
        );
        assert_eq!(
            read_as([TIFF, PNG, FILE_URL]),
            ReadAs::Files,
            "order does not matter"
        );
        assert_eq!(read_as([FILE_URL]), ReadAs::Files);
        assert_eq!(
            read_as([TEXT, FILE_URL]),
            ReadAs::Files,
            "file names as text too"
        );
    }

    #[test]
    fn other_file_references_never_turn_into_the_icon_image() {
        assert_eq!(read_as([LEGACY_FILE_NAMES, TIFF]), ReadAs::Nothing);
        for promise in FILE_PROMISES {
            assert_eq!(read_as([promise, PNG]), ReadAs::Nothing, "{promise}");
        }
        assert_eq!(
            read_as([LEGACY_FILE_NAMES, FILE_URL, TIFF]),
            ReadAs::Files,
            "a URL still wins"
        );
    }

    #[test]
    fn real_image_copies_stay_images() {
        assert_eq!(read_as([PNG]), ReadAs::Image, "a screenshot");
        assert_eq!(read_as([TIFF]), ReadAs::Image);
        // "Copy Image" in a browser: the image plus the page's URL as text and as a web URL
        // (public.url), never a file URL.
        assert_eq!(
            read_as([TIFF, TEXT, "public.url", "public.html"]),
            ReadAs::Image
        );
    }

    #[test]
    fn rich_flavours_are_kept_up_to_the_limit() {
        assert!(!keeps_rich(0), "empty");
        assert!(keeps_rich(1));
        assert!(keeps_rich(MAX_RICH_BYTES), "at the limit");
        assert!(!keeps_rich(MAX_RICH_BYTES + 1), "one byte over");
        assert_eq!(MAX_RICH_BYTES, 1_048_576);
    }

    #[test]
    fn text_with_formatting_is_still_text() {
        assert_eq!(read_as([TEXT, RTF, HTML]), ReadAs::Text);
        assert_eq!(read_as([HTML, TEXT]), ReadAs::Text);
        assert_eq!(
            read_as([RTF]),
            ReadAs::Nothing,
            "formatting without plain text"
        );
    }

    #[test]
    fn text_and_nothing() {
        assert_eq!(read_as([TEXT]), ReadAs::Text);
        assert_eq!(
            read_as(["public.html"]),
            ReadAs::Nothing,
            "a type we do not store"
        );
        assert_eq!(read_as(Vec::<&str>::new()), ReadAs::Nothing);
    }
}
