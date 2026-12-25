//! Whether a folder is on a network volume.

use std::ffi::{CStr, CString, OsStr};
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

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
    !is_local(&unsafe { volume.assume_init() })
}

fn is_local(volume: &libc::statfs) -> bool {
    volume.f_flags & libc::MNT_LOCAL as u32 != 0
}

/// Every mount in the order of the system's table: where it is, and whether it can go away.
/// Network and FUSE volumes and the triggers of autofs do not carry the local flag. Does not
/// block; empty when the table cannot be read.
pub(crate) fn mounts() -> Vec<(PathBuf, bool)> {
    // SAFETY: without a buffer the call only counts the mounts.
    let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
    let Ok(count) = usize::try_from(count) else {
        return Vec::new();
    };
    // Room for what is mounted between the two calls.
    let mut volumes = Vec::<libc::statfs>::with_capacity(count + 16);
    let Ok(bytes) = libc::c_int::try_from(volumes.capacity() * size_of::<libc::statfs>()) else {
        return Vec::new();
    };
    // SAFETY: the buffer is writable for `bytes` bytes. `MNT_NOWAIT` asks no disk.
    let filled = unsafe { libc::getfsstat(volumes.as_mut_ptr(), bytes, libc::MNT_NOWAIT) };
    // SAFETY: the call has filled that many entries, never more than the buffer holds.
    unsafe { volumes.set_len(usize::try_from(filled).unwrap_or(0)) };
    volumes
        .iter()
        .map(|volume| {
            // SAFETY: the system ends the mount point with NUL.
            let point = unsafe { CStr::from_ptr(volume.f_mntonname.as_ptr()) };
            let point = PathBuf::from(OsStr::from_bytes(point.to_bytes()));
            (point, !is_local(volume))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_volume_is_local() {
        assert!(!is_network_folder(Path::new("/")));
    }
}
