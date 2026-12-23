//! What macOS makes of an item beyond its name: a Finder alias, an application without the
//! `.app` name, a file with its own "open with".

use std::ffi::{CStr, CString};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2_foundation::{NSNumber, NSURL, NSURLIsApplicationKey};

use crate::file_runs::extension;

const FINDER_INFO: &CStr = c"com.apple.FinderInfo";
const OPEN_WITH: &CStr = c"com.apple.LaunchServices.OpenWith";

/// Folder types macOS itself declares as documents: a cloud-only one, which cannot be looked into,
/// does not count as running.
const DOCUMENT_PACKAGES: &[&str] = &["band", "key", "numbers", "pages", "rtfd"];

/// Whether opening the item at `path`, not a link, could run something although its name does not
/// say so. `cloud_only` items are judged by their own metadata, never by what is inside. What
/// macOS does not tell counts as running.
pub(crate) fn item_runs(path: &Path, folder: bool, execute_bit: bool, cloud_only: bool) -> bool {
    let extension = extension(path.file_name().unwrap_or_default());
    let Ok(finder) = finder_info(path) else {
        return true;
    };
    if folder {
        // Only a folder with an extension or the bundle flag can be an application.
        if cloud_only {
            return !DOCUMENT_PACKAGES.contains(&extension.as_str())
                && (!extension.is_empty() || finder.bundle);
        }
        return may_hold_application(path) || is_application(path);
    }
    if finder.alias || finder.application {
        return true;
    }
    if execute_bit && attribute(path, OPEN_WITH, &mut []).map_or(true, |size| size.is_some()) {
        return true;
    }
    !cloud_only && is_application(path)
}

/// Whether the folder has a `Contents/PkgInfo`, by which macOS tells an application, or hides
/// whether it has one: a link, or `Contents` still in the cloud.
fn may_hold_application(folder: &Path) -> bool {
    let contents = folder.join("Contents");
    match contents.symlink_metadata() {
        Ok(metadata) if metadata.is_symlink() || crate::is_cloud_only_by_path(&metadata) => true,
        Ok(_) => !is_absent(contents.join("PkgInfo").symlink_metadata()),
        missing => !is_absent(missing),
    }
}

fn is_absent(found: io::Result<std::fs::Metadata>) -> bool {
    found.is_err_and(|error| {
        matches!(
            error.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
        )
    })
}

/// Whether macOS takes the item for an application. A yes also registers the item with
/// LaunchServices, and for a folder macOS reads `Contents/PkgInfo`: rule both out first.
fn is_application(path: &Path) -> bool {
    autoreleasepool(|_| {
        let Some(url) = NSURL::from_file_path(path) else {
            return true;
        };
        let mut value: Option<Retained<AnyObject>> = None;
        // SAFETY: the key's value is an NSNumber, which `value` can hold as an object.
        let asked = unsafe { url.getResourceValue_forKey_error(&mut value, NSURLIsApplicationKey) };
        asked.is_err()
            || value
                .and_then(|value| value.downcast::<NSNumber>().ok())
                .is_none_or(|number| number.as_bool())
    })
}

#[derive(Default)]
struct FinderInfo {
    alias: bool,
    bundle: bool,
    /// The file has the old type code of an application.
    application: bool,
}

fn finder_info(path: &Path) -> io::Result<FinderInfo> {
    // `FileInfo` of `Finder.h`: the type code, the creator code, then the big-endian flags.
    const ALIAS: u16 = 0x8000;
    const BUNDLE: u16 = 0x2000;
    let mut info = [0; 32];
    attribute(path, FINDER_INFO, &mut info)?;
    let flags = u16::from_be_bytes([info[8], info[9]]);
    Ok(FinderInfo {
        alias: flags & ALIAS != 0,
        bundle: flags & BUNDLE != 0,
        application: info.starts_with(b"APPL"),
    })
}

/// The size of the extended attribute `name`, `None` without one. Its value goes to `value`; an
/// empty `value` asks for the size alone.
fn attribute(path: &Path, name: &CStr, value: &mut [u8]) -> io::Result<Option<usize>> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    let buffer = if value.is_empty() {
        std::ptr::null_mut()
    } else {
        value.as_mut_ptr().cast()
    };
    // SAFETY: two NUL-terminated strings, and a null buffer or one of the length given, all alive
    // for the call.
    let size = unsafe {
        libc::getxattr(
            path.as_ptr(),
            name.as_ptr(),
            buffer,
            value.len(),
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    usize::try_from(size).map(Some).or_else(|_| {
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::ENOATTR | libc::ENOTSUP) => Ok(None),
            _ => Err(error),
        }
    })
}

#[cfg(test)]
pub(crate) fn set_attribute(path: &Path, name: &CStr, value: &[u8]) {
    let path = CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: two NUL-terminated strings and a buffer of the length given, alive for the call.
    let set = unsafe {
        libc::setxattr(
            path.as_ptr(),
            name.as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
            0,
        )
    };
    assert_eq!(set, 0, "{}", std::io::Error::last_os_error());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owner_only::testing::test_dir;

    #[test]
    fn a_cloud_only_folder_is_judged_without_a_look_inside() {
        let dir = test_dir("item-runs-cloud-folder");
        let runs = |name: &str| {
            let folder = dir.join(name);
            std::fs::create_dir(&folder).unwrap();
            item_runs(&folder, true, true, true)
        };
        for name in ["Documents", "a.pages", "a.rtfd"] {
            assert!(!runs(name), "{name}");
        }
        assert!(runs("v1.2"));

        // The same folder on the disk, with a sign inside that only a look inside finds.
        std::fs::create_dir(dir.join("Documents/Contents")).unwrap();
        std::fs::write(dir.join("Documents/Contents/PkgInfo"), "").unwrap();
        let folder = dir.join("Documents");
        assert!(item_runs(&folder, true, true, false));
        assert!(!item_runs(&folder, true, true, true));

        let mut info = [0; 32];
        info[8] = 0x20;
        set_attribute(&folder, FINDER_INFO, &info);
        assert!(item_runs(&folder, true, true, true));
    }

    #[test]
    fn a_cloud_only_file_is_judged_by_its_own_attributes() {
        let dir = test_dir("item-runs-cloud-file");
        let file = dir.join("a.pdf");
        std::fs::write(&file, "x").unwrap();
        assert!(!item_runs(&file, false, true, true));
        set_attribute(&file, OPEN_WITH, b"x");
        assert!(item_runs(&file, false, true, true));
        assert!(!item_runs(&file, false, false, true));
        let mut info = [0; 32];
        info[8] = 0x80;
        set_attribute(&file, FINDER_INFO, &info);
        assert!(item_runs(&file, false, false, true));
    }

    #[test]
    fn macos_takes_no_document_package_for_an_application() {
        let dir = test_dir("item-runs-packages");
        for extension in DOCUMENT_PACKAGES {
            let package = dir.join(format!("a.{extension}"));
            std::fs::create_dir_all(package.join("Contents")).unwrap();
            std::fs::write(package.join("Contents/PkgInfo"), "APPL????").unwrap();
            assert!(!is_application(&package), "{extension}");
            let mut info = [0; 32];
            info[8] = 0x20;
            set_attribute(&package, FINDER_INFO, &info);
            assert!(!is_application(&package), "{extension}");
        }
    }

    #[test]
    fn what_macos_does_not_tell_counts_as_running() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = test_dir("item-runs-unknown");
        assert!(item_runs(&dir.join("gone.pdf"), false, false, false));
        assert!(is_application(&dir.join("gone.pdf")));

        let folder = dir.join("v1.2");
        std::fs::create_dir(&folder).unwrap();
        symlink("elsewhere", folder.join("Contents")).unwrap();
        assert!(item_runs(&folder, true, true, false));

        let locked = dir.join("v1.3");
        std::fs::create_dir_all(locked.join("Contents")).unwrap();
        let mode = |mode| {
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        assert!(!item_runs(&locked, true, true, false));
        mode(0o000);
        let runs = item_runs(&locked, true, true, false);
        mode(0o755);
        assert!(runs);
    }
}
