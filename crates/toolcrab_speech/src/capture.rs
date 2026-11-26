//! The audio input source the recorder reads from.

use std::sync::atomic::{AtomicU32, AtomicU64};
use std::sync::{Arc, Mutex};

use rtrb::Producer;

use crate::engine::Result;

/// The samples a capture pushes: interleaved `f32` in -1..1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    /// Hz.
    pub rate: u32,
    pub channels: u16,
}

/// State a capture shares with the recorder. The audio callback only touches the atomics.
#[derive(Debug, Default)]
pub struct Signals {
    /// The highest absolute sample since the recorder last took it, as `f32` bits.
    pub peak: AtomicU32,
    /// Samples lost because the ring was full, counted in ring samples.
    pub dropped: AtomicU64,
    /// The last device error not yet reported.
    pub error: Mutex<Option<String>>,
}

impl Signals {
    /// Keeps `message` for the recorder; a newer error replaces an unread one.
    pub fn fail(&self, message: String) {
        if let Ok(mut slot) = self.error.lock() {
            *slot = Some(message);
        }
    }
}

/// A source of live audio.
pub trait Capture: Send {
    /// The format of the samples `start` pushes.
    fn format(&self) -> Format;
    /// Starts pushing samples into `ring`. A full ring drops samples into `signals.dropped`;
    /// pushing never blocks.
    fn start(&mut self, ring: Producer<f32>, signals: Arc<Signals>) -> Result<()>;
    /// Stops pushing; no sample arrives after it returns.
    fn stop(&mut self);
}
