//! Text to speech without UI: the engine interface, the engine that drives the `toolcrab-tts`
//! helper process ([`process`]), and a scripted engine for tests ([`fake`]). One call speaks one
//! unit of text in a pre-encoded reference voice and streams PCM s16 mono at [`SAMPLE_RATE`]. Text
//! preparation ([`mod@prepare`]) turns input text into pieces with their time budgets; [`models`]
//! describes a voice model, a set of two files, and the two sets offered; [`voices`] is the fixed
//! set of reference voices, embedded. [`mod@tier`] picks the quality a machine gets; [`hold`]
//! keeps the model in memory between units and unloads it when idle. No audio output. Portable:
//! the helper itself runs on macOS only for now.

pub mod engine;
pub mod fake;
pub mod hold;
pub mod models;
pub mod prepare;
pub mod process;
mod protocol;
pub mod tier;
pub mod voices;

pub use engine::{Engine, Error, LoadOptions, Result, SAMPLE_RATE, Unit, Voice};
pub use hold::{Loads, ModelFiles, SpeechHolder, speak, speak_with_start};
pub use prepare::{Language, Piece, Portuguese, PrepareOptions, prepare, text_language};
pub use process::{ProcessEngine, ProcessLoaded, helper_path};
pub use tier::{Quant, Tier, tier};
