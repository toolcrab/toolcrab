//! What a file is, told by its name alone.

use std::path::Path;

/// The rough type of an entry, for its icon and for filters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FileKind {
    Folder,
    /// A text, with or without layout.
    Document,
    Pdf,
    Spreadsheet,
    Presentation,
    Image,
    Audio,
    Video,
    Archive,
    Code,
    Other,
}

const EXTENSIONS: &[(FileKind, &[&str])] = &[
    (
        FileKind::Document,
        &[
            "doc", "docm", "docx", "dot", "dotx", "epub", "fb2", "log", "markdown", "md", "mobi",
            "odt", "pages", "rtf", "rtfd", "tex", "txt", "wps",
        ],
    ),
    (FileKind::Pdf, &["pdf"]),
    (
        FileKind::Spreadsheet,
        &[
            "csv", "numbers", "ods", "tsv", "xls", "xlsb", "xlsm", "xlsx",
        ],
    ),
    (
        FileKind::Presentation,
        &["key", "odp", "pps", "ppsx", "ppt", "pptm", "pptx"],
    ),
    (
        FileKind::Image,
        &[
            "arw", "avif", "bmp", "cr2", "cr3", "dng", "gif", "heic", "heif", "ico", "jpeg", "jpg",
            "jxl", "nef", "png", "psd", "raw", "svg", "tif", "tiff", "webp",
        ],
    ),
    (
        FileKind::Audio,
        &[
            "aac", "aif", "aiff", "flac", "m4a", "m4b", "mid", "midi", "mp3", "oga", "ogg", "opus",
            "wav", "wma",
        ],
    ),
    (
        FileKind::Video,
        &[
            "3gp", "avi", "flv", "m2ts", "m4v", "mkv", "mov", "mp4", "mpeg", "mpg", "ogv", "webm",
            "wmv",
        ],
    ),
    (
        FileKind::Archive,
        &[
            "7z", "bz2", "dmg", "gz", "iso", "rar", "tar", "tbz", "tgz", "txz", "xz", "zip", "zst",
        ],
    ),
    // `.ts` is also a video container, but far more often TypeScript.
    (
        FileKind::Code,
        &[
            "bash", "bat", "c", "cc", "cpp", "cs", "css", "dart", "go", "h", "hpp", "htm", "html",
            "ini", "java", "js", "json", "jsx", "kt", "lua", "m", "mm", "php", "pl", "ps1", "py",
            "r", "rb", "rs", "scala", "scss", "sh", "sql", "swift", "toml", "ts", "tsx", "vue",
            "xml", "yaml", "yml", "zsh",
        ],
    ),
];

impl FileKind {
    /// The kind of a file, or of a package, by the extension of `name` in any letter case; never
    /// `Folder`.
    pub fn of_file(name: &Path) -> Self {
        extension(name)
            .and_then(|extension| {
                EXTENSIONS
                    .iter()
                    .find(|(_, known)| known.contains(&extension.as_str()))
            })
            .map_or(Self::Other, |(kind, _)| *kind)
    }
}

/// The extension of `name` in lowercase; `None` also when it is not valid Unicode.
pub(super) fn extension(name: &Path) -> Option<String> {
    Some(name.extension()?.to_str()?.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_extension_tells_the_kind() {
        for (name, kind) in [
            ("Invoice.PDF", FileKind::Pdf),
            ("a.b.docx", FileKind::Document),
            ("Notes.rtfd", FileKind::Document),
            ("Budget.numbers", FileKind::Spreadsheet),
            ("talk.key", FileKind::Presentation),
            ("photo.HEIC", FileKind::Image),
            ("song.mp3", FileKind::Audio),
            ("film.mkv", FileKind::Video),
            ("backup.tar.gz", FileKind::Archive),
            ("main.rs", FileKind::Code),
            ("Photos.photoslibrary", FileKind::Other),
            ("Makefile", FileKind::Other),
            (".pdf", FileKind::Other),
            ("отчёт.жж", FileKind::Other),
            ("", FileKind::Other),
        ] {
            assert_eq!(FileKind::of_file(Path::new(name)), kind, "{name}");
        }
    }

    #[test]
    fn no_extension_has_two_kinds() {
        let mut all: Vec<_> = EXTENSIONS.iter().flat_map(|(_, known)| *known).collect();
        let count = all.len();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), count);
    }
}
