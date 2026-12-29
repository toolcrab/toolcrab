//! Why the system refused something, for the person who asked for it and for the log.

use std::io::ErrorKind;

use toolcrab_platform::error_kind::error_kind;

/// What a person can do about a [`Fault`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// It may not be read, changed or controlled; a read-only disk counts too.
    NoPermission,
    /// The disk or the person's share of it is full.
    DiskFull,
    /// A file, a folder or a program is not there.
    FileGone,
    /// Another program uses it now.
    Busy,
    /// No answer came in time.
    TimedOut,
    /// Nothing but trying again.
    Other,
}

impl Cause {
    pub const ALL: [Self; 6] = [
        Self::NoPermission,
        Self::DiskFull,
        Self::FileGone,
        Self::Busy,
        Self::TimedOut,
        Self::Other,
    ];
}

impl From<ErrorKind> for Cause {
    fn from(kind: ErrorKind) -> Self {
        match kind {
            ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => Self::NoPermission,
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => Self::DiskFull,
            ErrorKind::NotFound => Self::FileGone,
            ErrorKind::ResourceBusy | ErrorKind::ExecutableFileBusy => Self::Busy,
            ErrorKind::TimedOut => Self::TimedOut,
            _ => Self::Other,
        }
    }
}

/// A failure: a person is told its cause in the app's language, the log gets the reason.
///
/// It has no `Display`, so it cannot be put into a text as a whole.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fault {
    pub cause: Cause,
    /// The raw detail FOR THE LOG, never for the screen: in English, with the system's own words.
    pub reason: String,
}

impl Fault {
    /// A fault with no cause a person can act on.
    pub fn other(reason: impl Into<String>) -> Self {
        Self {
            cause: Cause::Other,
            reason: reason.into(),
        }
    }

    /// The first cause a person can act on in the chain of `error`, and the whole chain as the
    /// reason.
    pub fn of(error: &anyhow::Error) -> Self {
        let cause = error
            .chain()
            .filter_map(error_kind)
            .map(Cause::from)
            .find(|cause| *cause != Cause::Other);
        Self {
            cause: cause.unwrap_or(Cause::Other),
            reason: format!("{error:#}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    use anyhow::anyhow;

    #[test]
    fn a_fault_takes_its_cause_from_the_os_error_under_its_context() {
        for (kind, cause) in [
            (ErrorKind::PermissionDenied, Cause::NoPermission),
            (ErrorKind::ReadOnlyFilesystem, Cause::NoPermission),
            (ErrorKind::StorageFull, Cause::DiskFull),
            (ErrorKind::QuotaExceeded, Cause::DiskFull),
            (ErrorKind::NotFound, Cause::FileGone),
            (ErrorKind::ResourceBusy, Cause::Busy),
            (ErrorKind::ExecutableFileBusy, Cause::Busy),
            (ErrorKind::TimedOut, Cause::TimedOut),
            (ErrorKind::WouldBlock, Cause::Other),
            (ErrorKind::InvalidData, Cause::Other),
        ] {
            let error = anyhow::Error::from(io::Error::new(kind, "why"));
            let bare = Fault::of(&error);
            assert_eq!((bare.cause, bare.reason.as_str()), (cause, "why"));
            let deep = Fault::of(&error.context("cannot write").context("not saved"));
            assert_eq!(deep.cause, cause, "{kind:?}");
            assert_eq!(deep.reason, "not saved: cannot write: why");
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn each_errno_has_its_cause() {
        const EPERM: i32 = 1;
        const ENOENT: i32 = 2;
        const EIO: i32 = 5;
        const EACCES: i32 = 13;
        const EBUSY: i32 = 16;
        const ETXTBSY: i32 = 26;
        const ENOSPC: i32 = 28;
        const EROFS: i32 = 30;
        const EDQUOT: i32 = if cfg!(target_os = "macos") { 69 } else { 122 };
        const ETIMEDOUT: i32 = if cfg!(target_os = "macos") { 60 } else { 110 };
        assert_codes(&[
            (EPERM, Cause::NoPermission),
            (EACCES, Cause::NoPermission),
            (EROFS, Cause::NoPermission),
            (ENOSPC, Cause::DiskFull),
            (EDQUOT, Cause::DiskFull),
            (ENOENT, Cause::FileGone),
            (EBUSY, Cause::Busy),
            (ETXTBSY, Cause::Busy),
            (ETIMEDOUT, Cause::TimedOut),
            (EIO, Cause::Other),
        ]);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn each_win32_code_has_its_cause() {
        const ERROR_FILE_NOT_FOUND: i32 = 2;
        const ERROR_PATH_NOT_FOUND: i32 = 3;
        const ERROR_ACCESS_DENIED: i32 = 5;
        const ERROR_WRITE_PROTECT: i32 = 19;
        const ERROR_GEN_FAILURE: i32 = 31;
        const ERROR_SHARING_VIOLATION: i32 = 32;
        const ERROR_LOCK_VIOLATION: i32 = 33;
        const ERROR_HANDLE_DISK_FULL: i32 = 39;
        const ERROR_DISK_FULL: i32 = 112;
        const ERROR_TIMEOUT: i32 = 1460;
        assert_codes(&[
            (ERROR_ACCESS_DENIED, Cause::NoPermission),
            (ERROR_WRITE_PROTECT, Cause::NoPermission),
            (ERROR_HANDLE_DISK_FULL, Cause::DiskFull),
            (ERROR_DISK_FULL, Cause::DiskFull),
            (ERROR_FILE_NOT_FOUND, Cause::FileGone),
            (ERROR_PATH_NOT_FOUND, Cause::FileGone),
            (ERROR_SHARING_VIOLATION, Cause::Busy),
            (ERROR_LOCK_VIOLATION, Cause::Busy),
            (ERROR_TIMEOUT, Cause::TimedOut),
            (ERROR_GEN_FAILURE, Cause::Other),
        ]);
    }

    fn assert_codes(codes: &[(i32, Cause)]) {
        for &(code, cause) in codes {
            let error = anyhow::Error::from(io::Error::from_raw_os_error(code));
            let fault = Fault::of(&error.context("cannot write").context("not saved"));
            assert_eq!(fault.cause, cause, "{code}: {}", fault.reason);
        }
    }

    #[test]
    fn a_cause_to_act_on_is_found_under_an_os_error_that_has_none() {
        #[derive(Debug)]
        struct Outer(io::Error);
        impl std::fmt::Display for Outer {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("outer")
            }
        }
        impl std::error::Error for Outer {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }
        let inner = io::Error::new(ErrorKind::PermissionDenied, "inner");
        let error = anyhow::Error::from(io::Error::other(Outer(inner)));
        assert_eq!(Fault::of(&error).cause, Cause::NoPermission);
    }

    #[test]
    fn a_fault_without_an_os_error_has_no_cause_to_act_on() {
        let fault = Fault::of(&anyhow!("no").context("not saved"));
        assert_eq!(fault, Fault::other("not saved: no"));
        assert_eq!(fault.cause, Cause::Other);
        assert_eq!(Fault::other("").reason, "");
    }

    /// Does not compile once [`Fault`] has a `Display`: the two impls are then ambiguous.
    #[test]
    fn a_fault_cannot_be_put_into_a_text() {
        trait NoDisplay<Marker> {
            fn holds() {}
        }
        struct HasDisplay;
        impl<T> NoDisplay<()> for T {}
        impl<T: std::fmt::Display> NoDisplay<HasDisplay> for T {}
        <Fault as NoDisplay<_>>::holds();
    }
}
