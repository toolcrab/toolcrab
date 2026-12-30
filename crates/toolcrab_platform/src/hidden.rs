//! The flag that hides an item in the Finder or the Explorer. A name that starts with a dot is
//! another rule and not looked at here.

use std::fs::Metadata;

/// Whether the item of `metadata` carries the system's hidden flag. Always false on Linux, which
/// has no such flag.
pub fn is_marked_hidden(metadata: &Metadata) -> bool {
    #[cfg(target_os = "macos")]
    return macos_marked_hidden(std::os::macos::fs::MetadataExt::st_flags(metadata));

    #[cfg(target_os = "windows")]
    return windows_marked_hidden(std::os::windows::fs::MetadataExt::file_attributes(metadata));

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = metadata;
        false
    }
}

/// [`is_marked_hidden`] for the `st_flags` of a macOS `stat`.
pub fn macos_marked_hidden(st_flags: u32) -> bool {
    const UF_HIDDEN: u32 = 0x8000;
    st_flags & UF_HIDDEN != 0
}

/// [`is_marked_hidden`] for Windows file attributes.
pub fn windows_marked_hidden(attributes: u32) -> bool {
    const HIDDEN: u32 = 0x2;
    attributes & HIDDEN != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_system_has_its_own_flag() {
        for (flags, macos, windows) in [
            (0, false, false),
            (0x8000, true, false),
            (0x2, false, true),
            // macOS `UF_COMPRESSED`, `UF_TRACKED`; Windows folder, system.
            (0x60, false, false),
            (0x14, false, false),
        ] {
            assert_eq!(macos_marked_hidden(flags), macos, "{flags:#x}");
            assert_eq!(windows_marked_hidden(flags), windows, "{flags:#x}");
        }
    }

    #[test]
    fn a_plain_folder_is_not_marked() {
        let metadata = std::fs::metadata(env!("CARGO_MANIFEST_DIR")).unwrap();
        assert!(!is_marked_hidden(&metadata));
    }
}
