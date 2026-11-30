//! The running app bundle's place on disk: App Translocation through the Security framework's
//! `SecTranslocate*` calls (loaded at run time, as the LetsMove project does: they are only in
//! `SecTranslocate.h`, not in the SDK's public headers), read-only volumes, the Trash, and
//! which bundles run.

use std::ffi::{CStr, CString, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::OnceLock;

use anyhow::{Result, anyhow};
use objc2::rc::Retained;
use objc2_app_kit::NSRunningApplication;
use objc2_foundation::{NSFileManager, NSString, NSURL};

use crate::RunningBundle;

type IsTranslocated = unsafe extern "C" fn(*const c_void, *mut bool, *mut *mut c_void) -> bool;
type OriginalPath = unsafe extern "C" fn(*const c_void, *mut *mut c_void) -> *const c_void;

pub(crate) fn running_bundle() -> Option<RunningBundle> {
    let path = crate::bundle_of(&std::env::current_exe().ok()?)?;
    let (translocated, original) = match translocation(&path) {
        Some(original) => (true, original),
        None => (false, None),
    };
    let read_only_volume = read_only_volume(&path);
    Some(RunningBundle {
        path,
        translocated,
        original,
        read_only_volume,
    })
}

pub(crate) fn read_only_volume(path: &Path) -> bool {
    let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: an all-zero `statfs` is a valid value to be overwritten.
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: a NUL-terminated path and a writable struct of the right type.
    if unsafe { libc::statfs(path.as_ptr(), &mut stat) } != 0 {
        return false;
    }
    stat.f_flags & libc::MNT_RDONLY as u32 != 0
}

/// A function of the Security framework, `None` when this macOS has none by that name.
fn security(name: &CStr) -> Option<*mut c_void> {
    static HANDLE: OnceLock<usize> = OnceLock::new();
    let handle = *HANDLE.get_or_init(|| {
        let path = c"/System/Library/Frameworks/Security.framework/Security";
        // SAFETY: a NUL-terminated path; the handle is kept for the rest of the run.
        unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_LAZY) as usize }
    });
    if handle == 0 {
        return None;
    }
    // SAFETY: a live handle and a NUL-terminated name.
    let function = unsafe { libc::dlsym(handle as *mut c_void, name.as_ptr()) };
    (!function.is_null()).then_some(function)
}

/// `Some` when `bundle` runs translocated, with the original path when macOS tells it.
fn translocation(bundle: &Path) -> Option<Option<PathBuf>> {
    let url = NSURL::fileURLWithPath(&NSString::from_str(bundle.to_str()?));
    let url_ref = Retained::as_ptr(&url).cast::<c_void>();
    let Some(is_translocated) = security(c"SecTranslocateIsTranslocatedURL") else {
        let hidden = bundle
            .to_str()
            .is_some_and(|p| p.contains("/AppTranslocation/"));
        return hidden.then_some(None);
    };
    // SAFETY: the symbol has this signature in `SecTranslocate.h`.
    let is_translocated: IsTranslocated = unsafe { std::mem::transmute(is_translocated) };
    let mut translocated = false;
    // SAFETY: a live CFURL (NSURL is toll-free bridged), a writable flag, no error wanted.
    let asked = unsafe { is_translocated(url_ref, &mut translocated, null_mut()) };
    if !asked || !translocated {
        return None;
    }
    let original = security(c"SecTranslocateCreateOriginalPathForURL").and_then(|create| {
        // SAFETY: the symbol has this signature in `SecTranslocate.h`.
        let create: OriginalPath = unsafe { std::mem::transmute(create) };
        // SAFETY: a live CFURL, no error wanted.
        let original = unsafe { create(url_ref, null_mut()) };
        // SAFETY: a Create function returns an owned CFURL, which is an NSURL.
        let original = unsafe { Retained::from_raw(original as *mut NSURL) }?;
        Some(PathBuf::from(original.path()?.to_string()))
    });
    Some(original)
}

pub(crate) fn move_to_trash(path: &Path) -> Result<()> {
    let text = path.to_str().ok_or_else(|| anyhow!("not a UTF-8 path"))?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(text));
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|error| anyhow!("{}", error.localizedDescription()))
}

pub(crate) fn bundle_running_at(bundle_id: &str, bundle: &Path) -> bool {
    let wanted = bundle
        .canonicalize()
        .unwrap_or_else(|_| bundle.to_path_buf());
    let own = std::process::id() as libc::pid_t;
    let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(
        bundle_id,
    ));
    apps.iter().any(|app| {
        let path = app
            .bundleURL()
            .and_then(|url| url.path())
            .map(|path| PathBuf::from(path.to_string()));
        app.processIdentifier() != own
            && path.is_some_and(|path| path.canonicalize().unwrap_or(path) == wanted)
    })
}
