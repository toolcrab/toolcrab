//! The [`io::ErrorKind`] of an OS error, in whatever type this OS's calls return it.

use std::error::Error;
use std::io;

/// The kind of `error` itself, not of its sources; `None` when it is no error of the OS.
///
/// A file that another program holds open or locked is [`io::ErrorKind::ResourceBusy`] on Windows
/// too. There an error of the `windows` crate counts as well as an [`io::Error`].
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
pub fn error_kind(error: &(dyn Error + 'static)) -> Option<io::ErrorKind> {
    #[cfg(target_os = "windows")]
    if let Some(error) = error.downcast_ref::<::windows::core::Error>() {
        let code = crate::windows::keys::win32_code(error.code().0);
        let error = io::Error::from_raw_os_error(code as i32);
        return Some(kind_on(true, &error));
    }
    error
        .downcast_ref::<io::Error>()
        .map(|error| kind_on(cfg!(target_os = "windows"), error))
}

fn kind_on(windows: bool, error: &io::Error) -> io::ErrorKind {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    match error.raw_os_error() {
        Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION) if windows => {
            io::ErrorKind::ResourceBusy
        }
        _ => error.kind(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;

    #[test]
    fn a_file_held_by_another_program_is_busy_on_windows_only() {
        for code in [32, 33] {
            let error = io::Error::from_raw_os_error(code);
            assert_eq!(kind_on(true, &error), ErrorKind::ResourceBusy, "{code}");
            assert_eq!(kind_on(false, &error), error.kind(), "{code}");
        }
        for code in [31, 34] {
            let error = io::Error::from_raw_os_error(code);
            assert_eq!(kind_on(true, &error), error.kind(), "{code}");
        }
    }

    #[test]
    fn an_error_without_a_code_keeps_its_kind() {
        let error = io::Error::new(ErrorKind::TimedOut, "why");
        assert_eq!(error_kind(&error), Some(ErrorKind::TimedOut));
        assert_eq!(kind_on(true, &error), ErrorKind::TimedOut);
    }

    #[test]
    fn an_error_that_is_not_of_the_os_has_no_kind() {
        assert_eq!(error_kind(&std::fmt::Error), None);
    }

    #[cfg(windows)]
    mod on_windows {
        use super::*;
        use ::windows::Win32::Foundation::{
            ERROR_ACCESS_DENIED, ERROR_DISK_FULL, ERROR_FILE_NOT_FOUND, ERROR_HANDLE_DISK_FULL,
            ERROR_LOCK_VIOLATION, ERROR_PATH_NOT_FOUND, ERROR_SHARING_VIOLATION, WIN32_ERROR,
        };
        use ::windows::core::{Error, HRESULT};

        const KINDS: [(WIN32_ERROR, ErrorKind); 7] = [
            (ERROR_FILE_NOT_FOUND, ErrorKind::NotFound),
            (ERROR_PATH_NOT_FOUND, ErrorKind::NotFound),
            (ERROR_ACCESS_DENIED, ErrorKind::PermissionDenied),
            (ERROR_SHARING_VIOLATION, ErrorKind::ResourceBusy),
            (ERROR_LOCK_VIOLATION, ErrorKind::ResourceBusy),
            (ERROR_HANDLE_DISK_FULL, ErrorKind::StorageFull),
            (ERROR_DISK_FULL, ErrorKind::StorageFull),
        ];

        #[test]
        fn both_error_types_give_the_same_kind() {
            for (code, kind) in KINDS {
                let std_error = io::Error::from_raw_os_error(code.0 as i32);
                assert_eq!(error_kind(&std_error), Some(kind), "{code:?}");
                let win_error = Error::from_hresult(HRESULT::from_win32(code.0));
                assert_eq!(error_kind(&win_error), Some(kind), "{code:?}");
            }
        }

        #[test]
        fn rust_has_no_kind_for_a_file_that_another_program_holds() {
            for (code, kind) in KINDS {
                let held = [ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION].contains(&code);
                let of_rust = io::Error::from_raw_os_error(code.0 as i32).kind();
                assert_eq!(of_rust == kind, !held, "{code:?}: {of_rust:?}");
            }
        }

        #[test]
        fn an_hresult_without_a_win32_code_is_nothing_known() {
            let unspecified = Error::from_hresult(HRESULT(0x8000_4005_u32 as i32));
            let unknown = io::Error::from_raw_os_error(0x8000_4005_u32 as i32).kind();
            assert_eq!(error_kind(&unspecified), Some(unknown));
        }
    }
}
