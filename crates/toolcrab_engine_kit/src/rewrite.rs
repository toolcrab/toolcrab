//! Why a text-model run gave no text, or only part of it.

use std::fmt;

use crate::NoRoom;

/// Why a rewrite gave no text, or only part of it (`Cut`).
///
/// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RewriteError {
    /// The model is not there.
    NoModel,
    /// The text and the instruction do not fit the model's context.
    TooLong,
    /// The cancel flag was set.
    Cancelled,
    /// The model answered nothing but whitespace.
    Empty,
    /// The shared memory budget had no room for the model.
    NoRoom(NoRoom),
    /// The answer reached its length bound before it ended; the answer so far, never blank. It
    /// is the result all the same, shown as cut.
    Cut(String),
    /// There was no memory left to load the model.
    OutOfMemory,
    /// No action has this id.
    UnknownAction(String),
    /// The answer reached its length bound and was dropped; the text is as it was before.
    Dropped,
    /// It failed otherwise; its reason, in English.
    Failed(String),
}

impl fmt::Display for RewriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoModel => f.write_str("the text model is not there"),
            Self::TooLong => f.write_str("the text is too long for the text model"),
            Self::Cancelled => f.write_str("cancelled"),
            Self::Empty => f.write_str("the text model gave no text"),
            Self::NoRoom(refused) => write!(f, "the text model did not load: {refused}"),
            Self::Cut(_) => f.write_str("the answer was cut at its length limit"),
            Self::OutOfMemory => {
                f.write_str("the text model failed: not enough memory for the model")
            }
            Self::UnknownAction(id) => write!(f, "the text model failed: no action {id}"),
            Self::Dropped => write!(f, "the text model failed: {}", Self::Cut(String::new())),
            Self::Failed(why) => write!(f, "the text model failed: {why}"),
        }
    }
}

impl std::error::Error for RewriteError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_with_its_own_kind_reads_as_the_plain_one_did() {
        for (error, why) in [
            (RewriteError::OutOfMemory, "not enough memory for the model"),
            (
                RewriteError::UnknownAction("a7f3a".into()),
                "no action a7f3a",
            ),
            (
                RewriteError::Dropped,
                "the answer was cut at its length limit",
            ),
        ] {
            let plain = RewriteError::Failed(why.into());
            assert_eq!(error.to_string(), plain.to_string());
        }
    }
}
