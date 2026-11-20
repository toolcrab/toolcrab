//! Which app a process belongs to. A browser plays audio from a helper process; the user wants
//! to see the browser. Steps: ask macOS which process is "responsible" for the helper, then
//! walk up the parent processes (at most `MAX_DEPTH` steps) until one is a regular app.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::OnceLock;

use objc2::rc::autoreleasepool;
use objc2_app_kit::{NSApplicationActivationPolicy, NSRunningApplication};

use crate::Pid;
use crate::audio::AppInfo;

const MAX_DEPTH: usize = 6;

/// The regular app that owns `pid`, if one can be found.
pub(crate) fn owning_app(pid: Pid) -> Option<AppInfo> {
    let pid = i32::try_from(pid).ok()?;
    autoreleasepool(|_| {
        let start = responsible_pid(pid)
            .filter(|&responsible| responsible > 0)
            .unwrap_or(pid);
        let mut current = start;
        for _ in 0..MAX_DEPTH {
            if let Some(app) = regular_app(current) {
                return Some(app);
            }
            current = parent_pid(current).filter(|&parent| parent > 1)?;
        }
        None
    })
}

/// The running app with this pid, when it is a regular app (has a Dock icon).
fn regular_app(pid: i32) -> Option<AppInfo> {
    let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?;
    if app.activationPolicy() != NSApplicationActivationPolicy::Regular {
        return None;
    }
    let bundle_id = app.bundleIdentifier().map(|id| id.to_string());
    let name = app
        .localizedName()
        .map(|name| name.to_string())
        .or_else(|| process_name(pid))
        .or_else(|| bundle_id.clone())
        .unwrap_or_else(|| format!("Process {pid}"));
    Some(AppInfo {
        pid: Pid::try_from(pid).ok()?,
        app_id: bundle_id.map(crate::AppId::bundle),
        name,
    })
}

/// The kernel's short name of a process.
pub(crate) fn process_name(pid: i32) -> Option<String> {
    let mut buffer = [0u8; 256];
    // SAFETY: the buffer is writable and its length is passed.
    let length = unsafe { libc::proc_name(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    if length <= 0 {
        return None;
    }
    Some(String::from_utf8_lossy(&buffer[..length as usize]).into_owned())
}

fn parent_pid(pid: i32) -> Option<i32> {
    // SAFETY: `proc_bsdinfo` is plain data; zero is a valid value for every field.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = size_of::<libc::proc_bsdinfo>() as c_int;
    // SAFETY: `info` is a writable buffer of `size` bytes, the size the call expects.
    let written =
        unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    (written == size).then_some(info.pbi_ppid as i32)
}

type ResponsibleFn = unsafe extern "C" fn(c_int) -> c_int;

/// The "responsible" process macOS tracks for `pid` (for example the browser for its audio
/// helper). This is a PRIVATE libSystem function, `responsibility_get_pid_responsible_for_pid`,
/// looked up at run time; if a macOS version drops it, this returns `None` and the parent walk
/// alone is used.
fn responsible_pid(pid: i32) -> Option<i32> {
    static FUNCTION: OnceLock<Option<ResponsibleFn>> = OnceLock::new();
    let function = FUNCTION.get_or_init(|| {
        let name: &CStr = c"responsibility_get_pid_responsible_for_pid";
        // SAFETY: `dlsym` with RTLD_DEFAULT only looks a name up; a null result means absent.
        let symbol: *mut c_void =
            unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr() as *const c_char) };
        // SAFETY: when present, the symbol has this C signature (pid in, pid out).
        (!symbol.is_null())
            .then(|| unsafe { std::mem::transmute::<*mut c_void, ResponsibleFn>(symbol) })
    });
    // SAFETY: a plain function taking and returning a pid.
    function.map(|function| unsafe { function(pid) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_process_has_a_name_and_a_parent() {
        let pid = std::process::id() as i32;
        assert!(process_name(pid).is_some_and(|name| !name.is_empty()));
        assert!(parent_pid(pid).is_some_and(|parent| parent > 0));
    }

    #[test]
    fn unknown_pid_has_no_name_parent_or_owner() {
        let pid = i32::MAX;
        assert_eq!(process_name(pid), None);
        assert_eq!(parent_pid(pid), None);
        assert_eq!(owning_app(Pid(i32::MAX as u32)), None);
        assert_eq!(owning_app(Pid(i32::MAX as u32 + 1)), None);
        assert_eq!(owning_app(Pid(u32::MAX)), None);
    }

    #[test]
    fn launchd_has_no_owning_app() {
        assert_eq!(owning_app(Pid(1)), None);
    }
}
