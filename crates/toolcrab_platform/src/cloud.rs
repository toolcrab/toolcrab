//! Files and folders whose content is still in the cloud (iCloud Drive, OneDrive, Dropbox).
//! Reading such a file, or listing such a folder, downloads it, so the flag is taken from
//! metadata the caller already has.

use std::fs::Metadata;

use anyhow::Result;

/// Whether the item of `metadata` is not downloaded: do not read such a file, do not list such a
/// folder. Never touches the item. Always false on Linux, which has no such flag.
///
/// On Windows `metadata` must come from the folder's listing (`DirEntry::metadata`): one of the
/// two flags is told only there, and elsewhere its bit can mean something else.
pub fn is_cloud_only(metadata: &Metadata) -> bool {
    #[cfg(target_os = "macos")]
    return macos_cloud_only(std::os::macos::fs::MetadataExt::st_flags(metadata));

    #[cfg(target_os = "windows")]
    return windows_cloud_only(std::os::windows::fs::MetadataExt::file_attributes(metadata));

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = metadata;
        false
    }
}

/// [`is_cloud_only`] for metadata read by path (`std::fs::metadata`), not from a listing. On
/// Windows it can miss a folder that only a listing marks.
pub fn is_cloud_only_by_path(metadata: &Metadata) -> bool {
    #[cfg(target_os = "windows")]
    return windows_cloud_only_by_path(std::os::windows::fs::MetadataExt::file_attributes(
        metadata,
    ));

    #[cfg(not(target_os = "windows"))]
    is_cloud_only(metadata)
}

/// [`is_cloud_only`] for the `st_flags` of a macOS `stat`.
pub fn macos_cloud_only(st_flags: u32) -> bool {
    const SF_DATALESS: u32 = 0x4000_0000;
    st_flags & SF_DATALESS != 0
}

/// [`is_cloud_only`] for the file attributes of a Windows folder listing.
pub fn windows_cloud_only(attributes: u32) -> bool {
    const RECALL_ON_OPEN: u32 = 0x0004_0000;
    attributes & RECALL_ON_OPEN != 0 || windows_cloud_only_by_path(attributes)
}

/// [`is_cloud_only_by_path`] for Windows file attributes: outside a listing the bit of
/// `RECALL_ON_OPEN` means "has extended attributes".
pub fn windows_cloud_only_by_path(attributes: u32) -> bool {
    const RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
    attributes & RECALL_ON_DATA_ACCESS != 0
}

/// Forbids macOS to download cloud-only items for the calling thread, until the thread ends:
/// reading or listing one then fails with `EDEADLK`. Threads it starts do not inherit this, so each
/// must call it itself. Other systems have no such switch: [`crate::Unsupported`].
pub fn forbid_downloads_on_this_thread() -> Result<()> {
    #[cfg(target_os = "macos")]
    return crate::macos::forbid_downloads_on_this_thread();

    #[cfg(not(target_os = "macos"))]
    Err(crate::Unsupported("forbidding cloud downloads").into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_tells_a_dataless_item_by_one_flag() {
        for (flags, cloud) in [
            (0, false),
            (0x4000_0000, true),
            // With `UF_COMPRESSED` and `UF_TRACKED`.
            (0x4000_0060, true),
            (0x0000_0060, false),
            // `UF_HIDDEN`, `SF_RESTRICTED`, `SF_FIRMLINK`.
            (0x8000, false),
            (0x0008_0000, false),
            (0x0080_0000, false),
        ] {
            assert_eq!(macos_cloud_only(flags), cloud, "{flags:#x}");
        }
    }

    #[test]
    fn windows_tells_a_cloud_item_by_either_recall_flag() {
        for (attributes, cloud) in [
            (0x20, false),
            (0x10, false),
            // Online-only OneDrive file: archive, sparse, reparse point, offline, recall on data.
            (0x0040_1620, true),
            // A folder not listed yet.
            (0x0004_0010, true),
            (0x0040_0010, true),
            // Downloaded: reparse point; pinned; unpinned.
            (0x0420, false),
            (0x0008_0020, false),
            (0x0010_0020, false),
            // Offline alone is an old backup flag.
            (0x1020, false),
        ] {
            assert_eq!(windows_cloud_only(attributes), cloud, "{attributes:#x}");
        }
    }

    #[test]
    fn windows_by_path_trusts_only_recall_on_data_access() {
        for (attributes, cloud) in [
            (0x0040_0010, true),
            (0x0044_0010, true),
            (0x0004_0010, false),
            (0x10, false),
        ] {
            assert_eq!(
                windows_cloud_only_by_path(attributes),
                cloud,
                "{attributes:#x}"
            );
        }
    }

    #[test]
    fn a_local_file_and_folder_are_not_cloud_only() {
        let folder = env!("CARGO_MANIFEST_DIR");
        for path in [folder.to_owned(), format!("{folder}/Cargo.toml")] {
            let metadata = std::fs::metadata(&path).unwrap();
            assert!(!is_cloud_only(&metadata), "{path}");
            assert!(!is_cloud_only_by_path(&metadata), "{path}");
        }
    }
}
