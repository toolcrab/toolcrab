//! The speech detector and recognizer interfaces the pipeline runs on.

use std::sync::atomic::AtomicBool;

pub use crate::language::Detection;
use crate::{LangCode, Span};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Finds speech in audio.
pub trait Vad: Send {
    /// The speech ranges in `audio` (mono, `SAMPLE_RATE`), as sample offsets into `audio`.
    fn speech(&mut self, audio: &[f32]) -> Result<Vec<Span>>;
}

/// Detects the language of speech and decodes it to text.
pub trait Recognizer: Send {
    /// The most likely of `among` for `audio` (mono, `SAMPLE_RATE`); `None` when it cannot tell.
    fn detect(&mut self, audio: &[f32], among: &[LangCode]) -> Result<Option<Detection>>;

    /// The text segments of `audio` (mono, `SAMPLE_RATE`) in `lang`. Returns early once `abort`
    /// is set.
    fn decode(&mut self, audio: &[f32], lang: LangCode, abort: &AtomicBool) -> Result<Vec<String>>;
}
