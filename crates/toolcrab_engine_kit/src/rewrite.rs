//! Why a text-model run gave no text, or only part of it.

use std::fmt;

use crate::NoRoom;

/// Why a rewrite gave no text, or only part of it (`Cut`).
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
    /// The engine failed; its reason.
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
            Self::Failed(why) => write!(f, "the text model failed: {why}"),
        }
    }
}

impl std::error::Error for RewriteError {}
