//! Whether a folder is on a network volume.

use std::ffi::CString;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// See [`crate::is_network_folder`].
pub(crate) fn is_network_folder(path: &Path) -> bool {
    let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    let mut volume = MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: `path` ends with NUL and `volume` is a writable `statfs`; both outlive the call.
    if unsafe { libc::statfs(path.as_ptr(), volume.as_mut_ptr()) } != 0 {
        return false;
    }
    // SAFETY: the call succeeded, so it has filled `volume`.
    let flags = unsafe { volume.assume_init() }.f_flags;
    flags & libc::MNT_LOCAL as u32 == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_volume_is_local() {
        assert!(!is_network_folder(Path::new("/")));
    }
}
