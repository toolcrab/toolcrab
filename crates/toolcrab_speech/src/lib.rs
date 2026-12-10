//! Speech to text for dictation: cutting audio at pauses, language choice, Whisper decoding,
//! microphone capture into a wav file, its playback and the model catalog; the player of
//! synthesized speech and the arbiter that lets one voice sound at a time; the app's cue sounds.
//! Portable: no UI and no per-OS code.

pub mod arbiter;
pub mod capture;
pub mod capture_cpal;
pub mod cue;
pub mod cut;
pub mod download;
pub mod engine;
pub mod filter;
pub mod heard;
pub mod language;
pub mod languages;
pub mod models;
pub mod pipeline;
pub mod playback;
pub mod playback_cpal;
pub mod recorder;
pub mod resample;
pub mod speech_player;
pub mod wav;
pub mod whisper;

/// The sample rate of all audio the engines take.
pub const SAMPLE_RATE: u32 = 16_000;

/// A range of samples at `SAMPLE_RATE`, `start` inclusive, `end` exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

/// A Whisper language code such as "uk".
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LangCode(pub String);

#[cfg(test)]
mod tests;
