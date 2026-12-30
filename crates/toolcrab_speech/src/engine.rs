//! The speech detector and recognizer interfaces the pipeline runs on.

use std::sync::atomic::AtomicBool;

pub use crate::language::{Detected, Detection};
use crate::{LangCode, Span};

/// One piece of decoded text.
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub text: String,
    /// The samples of the decoded audio it was read from, as the recognizer timed it.
    pub span: Span,
    /// The lowest and the mean probability of its text tokens, in 0..=1; 1 without tokens.
    pub p_min: f32,
    pub p_mean: f32,
}

impl Segment {
    /// `text` read from `span` with full confidence.
    pub fn sure(text: impl Into<String>, span: Span) -> Self {
        Self {
            text: text.into(),
            span,
            p_min: 1.0,
            p_mean: 1.0,
        }
    }
}

impl AsRef<str> for Segment {
    fn as_ref(&self) -> &str {
        &self.text
    }
}

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Finds speech in audio.
pub trait Vad: Send {
    /// The speech ranges in `audio` (mono, [`crate::SAMPLE_RATE`]), as sample offsets into `audio`.
    fn speech(&mut self, audio: &[f32]) -> Result<Vec<Span>>;
}

/// Detects the language of speech and decodes it to text.
pub trait Recognizer: Send {
    /// The language of `audio` (mono, [`crate::SAMPLE_RATE`]) among `among` and among all offered
    /// languages, from one pass.
    fn detect(&mut self, audio: &[f32], among: &[LangCode]) -> Result<Detected>;

    /// The text segments of `audio` (mono, [`crate::SAMPLE_RATE`]) in `lang`. Returns early once
    /// `abort` is set.
    fn decode(&mut self, audio: &[f32], lang: LangCode, abort: &AtomicBool)
    -> Result<Vec<Segment>>;

    /// A cheaper [`Recognizer::decode`] for a draft that a later [`Recognizer::decode`] replaces:
    /// its text may differ. In `lang`, or else the language detected among `among`, `otherwise`
    /// when it cannot tell. It must not change what later calls give.
    fn preview(
        &mut self,
        audio: &[f32],
        lang: Option<LangCode>,
        among: &[LangCode],
        otherwise: LangCode,
        abort: &AtomicBool,
    ) -> Result<Vec<Segment>> {
        let lang = match lang {
            Some(lang) => lang,
            None => self
                .detect(audio, among)?
                .among
                .map_or(otherwise, |d| d.lang),
        };
        if abort.load(std::sync::atomic::Ordering::Relaxed) {
            return Ok(Vec::new());
        }
        self.decode(audio, lang, abort)
    }
}
