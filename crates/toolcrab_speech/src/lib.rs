//! Speech to text for dictation: cutting audio at pauses, language choice, Whisper decoding,
//! microphone capture into a wav file, its playback and the model catalog; and the player of
//! synthesized speech. Portable: no UI and no per-OS code.

pub mod capture;
pub mod capture_cpal;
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

/// Threads for a model that decodes on the CPU, speech or text: half of `cores` (the logical
/// ones), 1 to 8. Decoding is bound by memory bandwidth, and more threads than performance cores
/// slow it down and the whole machine with it.
pub fn cpu_threads(cores: usize) -> usize {
    cores.div_ceil(2).clamp(1, 8)
}

/// `cpu_threads` of this machine, taken as 4 cores when it cannot tell.
pub fn cpu_threads_here() -> usize {
    cpu_threads(std::thread::available_parallelism().map_or(4, usize::from))
}

/// A Whisper language code such as "uk".
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LangCode(pub String);

#[cfg(test)]
mod tests;
