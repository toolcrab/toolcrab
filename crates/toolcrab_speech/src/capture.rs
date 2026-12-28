//! The audio input source the recorder reads from.

use std::sync::atomic::{AtomicU64, Ordering};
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
    /// Samples lost because the ring was full, counted in ring samples.
    pub dropped: AtomicU64,
    /// Device glitches ([`Severity::Glitch`]) so far; the stream kept running through each.
    pub glitches: AtomicU64,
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

    /// Takes an error from the device's stream by its `severity`.
    pub fn device_error(&self, error: &cpal::Error) {
        match severity(error.kind()) {
            Severity::Fatal => self.fail(error.to_string()),
            Severity::Glitch => {
                self.glitches.fetch_add(1, Ordering::Relaxed);
            }
            Severity::Notice => {}
        }
    }
}

/// What an error from a running audio stream means for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// The stream no longer delivers audio.
    Fatal,
    /// The stream goes on, but some audio around this moment may be lost or broken.
    Glitch,
    /// The stream goes on with no audio lost.
    Notice,
}

/// The same rule on every system. A kind cpal adds later is `Fatal` until it is decided here.
pub fn severity(kind: cpal::ErrorKind) -> Severity {
    use cpal::ErrorKind as K;
    match kind {
        K::Xrun | K::DeviceChanged => Severity::Glitch,
        K::RealtimeDenied => Severity::Notice,
        K::DeviceBusy
        | K::DeviceNotAvailable
        | K::HostUnavailable
        | K::InvalidInput
        | K::PermissionDenied
        | K::ResourceExhausted
        | K::StreamInvalidated
        | K::UnsupportedConfig
        | K::UnsupportedOperation
        | K::BackendError
        | K::Other => Severity::Fatal,
        _ => Severity::Fatal,
    }
}

/// A source of live audio.
pub trait Capture: Send {
    /// The format of the samples [`Capture::start`] pushes.
    fn format(&self) -> Format;
    /// Starts pushing samples into `ring`. A full ring drops samples into `signals.dropped`;
    /// pushing never blocks.
    fn start(&mut self, ring: Producer<f32>, signals: Arc<Signals>) -> Result<()>;
    /// Stops pushing; no sample arrives after it returns.
    fn stop(&mut self);
    /// The input device's unique id as the audio backend names it; `None` when unknown.
    fn device_id(&self) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use cpal::{Error, ErrorKind as K};

    use super::*;

    #[test]
    fn every_error_kind_has_its_severity() {
        let table = [
            (K::Xrun, Severity::Glitch),
            (K::DeviceChanged, Severity::Glitch),
            (K::RealtimeDenied, Severity::Notice),
            (K::DeviceBusy, Severity::Fatal),
            (K::DeviceNotAvailable, Severity::Fatal),
            (K::HostUnavailable, Severity::Fatal),
            (K::InvalidInput, Severity::Fatal),
            (K::PermissionDenied, Severity::Fatal),
            (K::ResourceExhausted, Severity::Fatal),
            (K::StreamInvalidated, Severity::Fatal),
            (K::UnsupportedConfig, Severity::Fatal),
            (K::UnsupportedOperation, Severity::Fatal),
            (K::BackendError, Severity::Fatal),
            (K::Other, Severity::Fatal),
        ];
        for (kind, expected) in table {
            assert_eq!(severity(kind), expected, "{kind:?}");
        }
    }

    #[test]
    fn the_kind_decides_never_the_text() {
        let signals = Signals::default();
        signals.device_error(&Error::with_message(K::Xrun, "device lost"));
        signals.device_error(&Error::new(K::RealtimeDenied));
        assert_eq!(signals.glitches.load(Ordering::Relaxed), 1);
        assert_eq!(*signals.error.lock().unwrap(), None);
        signals.device_error(&Error::with_message(
            K::DeviceNotAvailable,
            "A buffer underrun or overrun occurred.",
        ));
        assert_eq!(
            signals.error.lock().unwrap().as_deref(),
            Some("A buffer underrun or overrun occurred.")
        );
        assert_eq!(signals.glitches.load(Ordering::Relaxed), 1);
    }
}
