//! The [`Capture`] implementation over cpal: the default input device in its default config,
//! downmixed to mono in the audio callback.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, I24, Sample, SampleFormat, SizedSample, U24};
use rtrb::Producer;

use crate::capture::{Capture, Format, Signals};
use crate::engine::Result;

/// Why the microphone cannot be opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureError {
    /// The system has no default input device.
    NoDevice,
    /// The device exists but gives no usable config.
    Device(String),
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoDevice => f.write_str("no microphone"),
            Self::Device(e) => write!(f, "microphone: {e}"),
        }
    }
}

impl std::error::Error for CaptureError {}

/// The default input device; pushes mono samples at the device rate.
pub struct CpalCapture {
    device: cpal::Device,
    config: cpal::StreamConfig,
    sample_format: SampleFormat,
    stream: Option<cpal::Stream>,
}

impl CpalCapture {
    /// Opens the default input device and reads its default config.
    pub fn open() -> std::result::Result<Self, CaptureError> {
        let device = cpal::default_host()
            .default_input_device()
            .ok_or(CaptureError::NoDevice)?;
        let supported = device
            .default_input_config()
            .map_err(|e| CaptureError::Device(e.to_string()))?;
        if supported.channels() == 0 {
            return Err(CaptureError::Device("zero channels".into()));
        }
        Ok(Self {
            device,
            sample_format: supported.sample_format(),
            config: supported.config(),
            stream: None,
        })
    }

    /// Channels the device delivers before the downmix.
    pub fn device_channels(&self) -> u16 {
        self.config.channels
    }

    fn build<T>(&self, ring: Producer<f32>, signals: Arc<Signals>) -> Result<cpal::Stream>
    where
        T: SizedSample,
        f32: FromSample<T>,
    {
        let channels = usize::from(self.config.channels);
        let mut ring = ring;
        let errors = signals.clone();
        let stream = self.device.build_input_stream(
            self.config,
            move |data: &[T], _: &_| {
                let mut dropped = 0u64;
                for frame in data.chunks_exact(channels) {
                    let sum: f32 = frame.iter().map(|s| f32::from_sample(*s)).sum();
                    let v = sum / channels as f32;
                    if ring.push(v).is_err() {
                        dropped += 1;
                    }
                }
                if dropped > 0 {
                    signals.dropped.fetch_add(dropped, Ordering::Relaxed);
                }
            },
            move |e| errors.device_error(&e),
            None,
        )?;
        Ok(stream)
    }
}

impl Capture for CpalCapture {
    fn format(&self) -> Format {
        Format {
            rate: self.config.sample_rate,
            channels: 1,
        }
    }

    fn start(&mut self, ring: Producer<f32>, signals: Arc<Signals>) -> Result<()> {
        let stream = match self.sample_format {
            SampleFormat::I8 => self.build::<i8>(ring, signals)?,
            SampleFormat::I16 => self.build::<i16>(ring, signals)?,
            SampleFormat::I24 => self.build::<I24>(ring, signals)?,
            SampleFormat::I32 => self.build::<i32>(ring, signals)?,
            SampleFormat::I64 => self.build::<i64>(ring, signals)?,
            SampleFormat::U8 => self.build::<u8>(ring, signals)?,
            SampleFormat::U16 => self.build::<u16>(ring, signals)?,
            SampleFormat::U24 => self.build::<U24>(ring, signals)?,
            SampleFormat::U32 => self.build::<u32>(ring, signals)?,
            SampleFormat::U64 => self.build::<u64>(ring, signals)?,
            SampleFormat::F32 => self.build::<f32>(ring, signals)?,
            SampleFormat::F64 => self.build::<f64>(ring, signals)?,
            other => return Err(format!("unsupported sample format {other}").into()),
        };
        stream.play()?;
        self.stream = Some(stream);
        Ok(())
    }

    fn stop(&mut self) {
        self.stream = None;
    }

    fn device_id(&self) -> Option<String> {
        self.device.id().ok().map(|id| id.id().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::recorder::Recorder;
    use crate::wav::tests::TempDir;
    use crate::{SAMPLE_RATE, wav};

    #[test]
    #[ignore = "records 3 s from the real default microphone"]
    fn record_microphone() {
        let capture = match CpalCapture::open() {
            Ok(c) => c,
            Err(e) => panic!("cannot open the microphone: {e}"),
        };
        let format = capture.format();
        eprintln!(
            "device: {} Hz, {} ch, {:?}",
            format.rate,
            capture.device_channels(),
            capture.sample_format
        );
        let dir = TempDir::new("microphone");
        let path = dir.file("mic.wav");
        let (tx, rx) = mpsc::channel();
        let recorder = Recorder::start(&path, Box::new(capture), tx).unwrap();
        let started = Instant::now();
        let mut loudest = f32::NEG_INFINITY;
        while started.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(100));
            let bands = recorder.bands();
            loudest = bands.into_iter().fold(loudest, f32::max);
        }
        let summary = recorder.stop().unwrap();
        let events: Vec<_> = rx.try_iter().collect();
        let samples = wav::sample_count(&path).unwrap();
        eprintln!("recorded: {summary:?}, loudest band {loudest:.1} dB, events {events:?}");
        let seconds = f64::from(samples) / f64::from(SAMPLE_RATE);
        assert_eq!(samples, summary.samples);
        assert!((seconds - 3.0).abs() <= 0.3, "{seconds} s");
        assert_eq!(
            wav::read_range(&path, 0, samples).unwrap().len(),
            samples as usize
        );
    }
}
