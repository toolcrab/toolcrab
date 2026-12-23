//! The user's known folders, wherever OneDrive or the user moved them.

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use ::windows::Win32::System::Com::CoTaskMemFree;
use ::windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, KF_FLAG_DONT_VERIFY,
    SHGetKnownFolderPath,
};
use ::windows::core::GUID;

use crate::UserFolders;

/// The folders as the system knows them; it does not check that they exist.
pub(crate) fn known() -> UserFolders {
    UserFolders {
        desktop: path(&FOLDERID_Desktop),
        documents: path(&FOLDERID_Documents),
        downloads: path(&FOLDERID_Downloads),
    }
}

fn path(id: &GUID) -> Option<PathBuf> {
    // SAFETY: the id is a live constant; no token means the current user.
    let text = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None) }
        .inspect_err(|error| log::warn!("a known folder has no path: {error}"))
        .ok()?;
    // SAFETY: on success the text is NUL-terminated; it is copied, then freed once.
    unsafe {
        let path = OsString::from_wide(text.as_wide());
        CoTaskMemFree(Some(text.0.cast_const().cast()));
        Some(PathBuf::from(path))
    }
}
