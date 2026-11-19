//! Keeping a folder out of Time Machine backups: the `NSURLIsExcludedFromBackupKey` resource
//! value, which macOS stores in the folder's own metadata.

use std::path::Path;

use objc2::rc::autoreleasepool;
use objc2_foundation::{NSNumber, NSURL, NSURLIsExcludedFromBackupKey};

use crate::BackupExclusionError;

pub(crate) fn exclude_from_backup(dir: &Path) -> Result<(), BackupExclusionError> {
    autoreleasepool(|_| {
        let url = NSURL::from_directory_path(dir).ok_or_else(|| {
            BackupExclusionError::Failed(format!("{} is not a file URL", dir.display()))
        })?;
        let yes = NSNumber::new_bool(true);
        // SAFETY: the key takes a boolean NSNumber.
        unsafe { url.setResourceValue_forKey_error(Some(&yes), NSURLIsExcludedFromBackupKey) }
            .map_err(|error| {
                BackupExclusionError::Failed(format!(
                    "{}: {}",
                    dir.display(),
                    error.localizedDescription()
                ))
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::rc::autoreleasepool;
    use objc2::runtime::AnyObject;
    use objc2_foundation::{NSNumber, NSURL, NSURLIsExcludedFromBackupKey};

    /// The flag as a fresh URL reads it (a URL object caches resource values).
    fn is_excluded(dir: &Path) -> bool {
        autoreleasepool(|_| {
            let url = NSURL::from_directory_path(dir).unwrap();
            let mut value: Option<objc2::rc::Retained<AnyObject>> = None;
            // SAFETY: the key's value is an NSNumber, which `value` can hold as an object.
            unsafe { url.getResourceValue_forKey_error(&mut value, NSURLIsExcludedFromBackupKey) }
                .unwrap();
            value
                .and_then(|value| value.downcast::<NSNumber>().ok())
                .is_some_and(|number| number.as_bool())
        })
    }

    #[test]
    fn a_folder_is_marked_excluded_and_stays_so_when_marked_again() {
        let dir = std::env::temp_dir().join(format!("toolcrab-test-{}-backup", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let outcome = std::panic::catch_unwind(|| {
            assert!(!is_excluded(&dir), "a new folder is backed up");
            assert_eq!(exclude_from_backup(&dir), Ok(()));
            assert!(is_excluded(&dir));
            assert_eq!(exclude_from_backup(&dir), Ok(()), "marking again is fine");
            assert!(is_excluded(&dir));
        });
        let _ = std::fs::remove_dir_all(&dir);
        if let Err(panic) = outcome {
            std::panic::resume_unwind(panic);
        }
    }

    #[test]
    fn a_missing_folder_is_a_failure_with_a_reason() {
        let dir =
            std::env::temp_dir().join(format!("toolcrab-test-{}-backup-gone", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        match exclude_from_backup(&dir) {
            Err(BackupExclusionError::Failed(reason)) => assert!(!reason.is_empty()),
            other => panic!("expected a failure, got {other:?}"),
        }
        assert!(!dir.exists(), "nothing was created");
    }
}
