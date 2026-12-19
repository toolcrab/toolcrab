//! A local language model for text actions (on dictated text and on text selections): load a
//! GGUF model, generate the answer to a system instruction and a user text, stream it, cancel,
//! unload (drop). Portable: no UI, no settings, no per-OS code.

pub mod clean;
pub mod engine;
pub mod fake;
pub mod llama;
pub mod model;

pub use engine::{Engine, Error, Options, Result};
pub use model::ModelKind;
