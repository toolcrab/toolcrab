//! The console of a CLI run on Windows. `toolcrab.exe` is a GUI-subsystem program, so it starts
//! with no console and no std handles; a CLI run joins the console of its parent (the terminal
//! that started it) and fills the std handles that are missing. An `mcp` run uses the pipes it
//! was given. A GUI start never joins, and clears console std handles it inherited: a process
//! attached to a terminal's console is ended when that terminal closes.

/// Whether a std handle (`raw`, its value as an integer; 0 for a failed lookup) cannot be used:
/// null or `INVALID_HANDLE_VALUE`. A usable one (a pipe, a file, an inherited console handle)
/// is left alone, so redirection keeps working.
pub fn unusable(raw: isize) -> bool {
    raw == 0 || raw == -1
}

/// Attaches to the parent's console and gives each unusable std handle the console's input or
/// output. Does nothing without a parent console (a start by Explorer or by a program without a
/// console) or when already attached.
#[cfg(target_os = "windows")]
pub(crate) fn join_parent() {
    use ::windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
    use ::windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use ::windows::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE,
        STD_OUTPUT_HANDLE, SetStdHandle,
    };
    use ::windows::core::w;
    // SAFETY: plain calls; `CreateFileW` gets a NUL-terminated literal and no other pointers.
    unsafe {
        if AttachConsole(ATTACH_PARENT_PROCESS).is_err() {
            return;
        }
        for (std_handle, device) in [
            (STD_INPUT_HANDLE, w!("CONIN$")),
            (STD_OUTPUT_HANDLE, w!("CONOUT$")),
            (STD_ERROR_HANDLE, w!("CONOUT$")),
        ] {
            let current = GetStdHandle(std_handle).map_or(0, |handle| handle.0 as isize);
            if !unusable(current) {
                continue;
            }
            let opened = CreateFileW(
                device,
                (GENERIC_READ | GENERIC_WRITE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                Default::default(),
                None,
            );
            if let Ok(handle) = opened {
                let _ = SetStdHandle(std_handle, handle);
            }
        }
    }
}

/// Clears each std handle that is a console (an inherited one, as from a launcher's terminal),
/// so a later write cannot fail once that terminal closes. Files and pipes stay, so redirection
/// keeps working.
#[cfg(target_os = "windows")]
pub(crate) fn drop_console_handles() {
    use ::windows::Win32::Foundation::HANDLE;
    use ::windows::Win32::Storage::FileSystem::{FILE_TYPE_CHAR, GetFileType};
    use ::windows::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
    };
    // SAFETY: plain calls on handles the process owns; no pointers.
    unsafe {
        for std_handle in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            let Ok(handle) = GetStdHandle(std_handle) else {
                continue;
            };
            if !unusable(handle.0 as isize) && GetFileType(handle) == FILE_TYPE_CHAR {
                let _ = SetStdHandle(std_handle, HANDLE::default());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_null_or_invalid_handle_is_filled() {
        assert!(unusable(0));
        assert!(unusable(-1));
        assert!(!unusable(1));
        assert!(!unusable(0x1a4));
    }
}
