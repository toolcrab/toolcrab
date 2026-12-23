//! Keeping a thread from downloading cloud-only ("dataless") files: the I/O policy of
//! `setiopolicy_np`, which `libc` does not declare.

use std::ffi::c_int;

use anyhow::{Result, bail};

// From `sys/resource.h`.
const IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES: c_int = 3;
const IOPOL_SCOPE_THREAD: c_int = 1;
const IOPOL_MATERIALIZE_DATALESS_FILES_OFF: c_int = 1;

unsafe extern "C" {
    fn setiopolicy_np(iotype: c_int, scope: c_int, policy: c_int) -> c_int;
}

pub(crate) fn forbid_downloads_on_this_thread() -> Result<()> {
    // SAFETY: plain integers; the call changes only the calling thread's policy.
    let set = unsafe {
        setiopolicy_np(
            IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES,
            IOPOL_SCOPE_THREAD,
            IOPOL_MATERIALIZE_DATALESS_FILES_OFF,
        )
    };
    if set != 0 {
        bail!(
            "cannot forbid downloads: {}",
            std::io::Error::last_os_error()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" {
        fn getiopolicy_np(iotype: c_int, scope: c_int) -> c_int;
    }

    fn policy() -> c_int {
        // SAFETY: plain integers; the call only reads the calling thread's policy.
        unsafe {
            getiopolicy_np(
                IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES,
                IOPOL_SCOPE_THREAD,
            )
        }
    }

    #[test]
    fn the_policy_holds_for_the_calling_thread_and_is_not_inherited() {
        std::thread::spawn(|| {
            assert_ne!(policy(), IOPOL_MATERIALIZE_DATALESS_FILES_OFF);
            forbid_downloads_on_this_thread().unwrap();
            assert_eq!(policy(), IOPOL_MATERIALIZE_DATALESS_FILES_OFF);
            let child = std::thread::spawn(policy).join().unwrap();
            assert_ne!(child, IOPOL_MATERIALIZE_DATALESS_FILES_OFF);
        })
        .join()
        .unwrap();
    }
}
