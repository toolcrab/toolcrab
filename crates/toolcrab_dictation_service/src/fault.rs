//! Why the system refused a file or another thing the dictation asked it for.

use std::fmt;
use std::io::{self, ErrorKind};

/// What a person can do about a [`Fault`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// A file or folder may not be read or changed.
    NoPermission,
    DiskFull,
    /// A file is not there.
    FileGone,
    /// Nothing but trying again.
    Other,
}

impl Cause {
    pub const ALL: [Self; 4] = [
        Self::NoPermission,
        Self::DiskFull,
        Self::FileGone,
        Self::Other,
    ];

    /// The key of its UI text.
    pub fn text(self) -> &'static str {
        match self {
            Self::NoPermission => "dictation.refusal.no_permission",
            Self::DiskFull => "dictation.refusal.disk_full",
            Self::FileGone => "dictation.refusal.file_gone",
            Self::Other => "dictation.refusal.failed",
        }
    }
}

impl From<ErrorKind> for Cause {
    fn from(kind: ErrorKind) -> Self {
        match kind {
            ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => Self::NoPermission,
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => Self::DiskFull,
            ErrorKind::NotFound => Self::FileGone,
            _ => Self::Other,
        }
    }
}

/// A person is told its cause; the CLI, agents and the log get the reason.
///
/// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fault {
    pub cause: Cause,
    /// In English, with the system's own words.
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

    /// `error` of a file, its cause from the first [`io::Error`] in its chain.
    pub fn of(error: impl Into<anyhow::Error>) -> Self {
        let error = error.into();
        let kind = error
            .chain()
            .find_map(|cause| cause.downcast_ref::<io::Error>())
            .map(io::Error::kind);
        Self {
            cause: kind.map_or(Cause::Other, Cause::from),
            reason: format!("{error:#}"),
        }
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fault_takes_its_cause_from_the_file_error_under_its_context() {
        for (kind, cause) in [
            (ErrorKind::PermissionDenied, Cause::NoPermission),
            (ErrorKind::ReadOnlyFilesystem, Cause::NoPermission),
            (ErrorKind::StorageFull, Cause::DiskFull),
            (ErrorKind::QuotaExceeded, Cause::DiskFull),
            (ErrorKind::NotFound, Cause::FileGone),
            (ErrorKind::InvalidData, Cause::Other),
        ] {
            let bare = Fault::of(io::Error::new(kind, "why"));
            assert_eq!((bare.cause, bare.reason.as_str()), (cause, "why"));
            let error = anyhow::Error::from(io::Error::new(kind, "why"));
            let deep = Fault::of(error.context("cannot write").context("not saved"));
            assert_eq!(deep.cause, cause, "{kind:?}");
            assert_eq!(deep.reason, "not saved: cannot write: why");
        }
    }

    #[test]
    fn a_fault_without_a_file_error_has_no_cause_to_act_on() {
        assert_eq!(Fault::of(anyhow::anyhow!("no")), Fault::other("no"));
    }
}
