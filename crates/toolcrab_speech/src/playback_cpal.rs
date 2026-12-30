//! The [`Output`] implementation over cpal: the default output device in its default config, each
//! mono sample written to all of its channels in the audio callback.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, I24, SampleFormat, SizedSample, U24};
use rtrb::Consumer;

use crate::capture::Format;
use crate::engine::Result;
use crate::playback::{Output, PlaySignals};

/// Why the speakers cannot be opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputError {
    /// The system has no default output device.
    NoDevice,
    /// The device exists but gives no usable config.
    Device(String),
}

impl fmt::Display for OutputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoDevice => f.write_str("no audio output"),
            Self::Device(e) => write!(f, "audio output: {e}"),
        }
    }
}

impl std::error::Error for OutputError {}

/// The default output device at its own rate and channel count.
pub struct CpalOutput {
    device: cpal::Device,
    config: cpal::StreamConfig,
    sample_format: SampleFormat,
    stream: Option<cpal::Stream>,
}

impl CpalOutput {
    /// Opens the default output device and reads its default config.
    pub fn open() -> std::result::Result<Self, OutputError> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or(OutputError::NoDevice)?;
        let supported = device
            .default_output_config()
            .map_err(|e| OutputError::Device(e.to_string()))?;
        if supported.channels() == 0 || supported.sample_rate() == 0 {
            return Err(OutputError::Device("no channels or no sample rate".into()));
        }
        Ok(Self {
            device,
            sample_format: supported.sample_format(),
            config: supported.config(),
            stream: None,
        })
    }

    fn build<T>(&self, ring: Consumer<f32>, signals: Arc<PlaySignals>) -> Result<cpal::Stream>
    where
        T: SizedSample + FromSample<f32>,
    {
        let channels = usize::from(self.config.channels);
        let mut ring = ring;
        let errors = signals.clone();
        let stream = self.device.build_output_stream(
            self.config,
            move |data: &mut [T], _: &_| {
                let mut played = 0u64;
                for frame in data.chunks_mut(channels) {
                    let v = match ring.pop() {
                        Ok(v) => {
                            played += 1;
                            T::from_sample(v)
                        }
                        Err(_) => T::EQUILIBRIUM,
                    };
                    frame.fill(v);
                }
                if played > 0 {
                    signals.played.fetch_add(played, Ordering::Relaxed);
                }
            },
            move |e| errors.device_error(&e),
            None,
        )?;
        Ok(stream)
    }
}

impl Output for CpalOutput {
    fn format(&self) -> Format {
        Format {
            rate: self.config.sample_rate,
            channels: self.config.channels,
        }
    }

    fn start(&mut self, ring: Consumer<f32>, signals: Arc<PlaySignals>) -> Result<()> {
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
}
