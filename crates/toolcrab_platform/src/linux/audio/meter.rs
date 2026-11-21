//! Level meters on streams: `parec` records one stream (`--monitor-stream`) as mono 16-bit
//! samples, and a thread turns each chunk into the peaks and samples of the tap's
//! [`TapMeter`], as the macOS tap's audio thread does.

use std::io::Read;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use crate::audio::TapMeter;

/// The sample rate asked of `parec`: twice the spectrum's highest band (16 kHz).
pub const RATE: u32 = 32_000;
/// How often `parec` hands over a chunk, about.
pub const LATENCY_MSEC: u32 = 30;
/// Bytes read at once: 1024 samples, 32 ms at `RATE`.
const CHUNK: usize = 2048;

/// `parec`'s arguments for stream `index` (pacat(1): `--monitor-stream=INDEX` records from the
/// sink input with that index; raw output is the default of `parec`, `--raw` makes it sure).
pub fn parec_args(index: u32) -> Vec<String> {
    vec![
        format!("--monitor-stream={index}"),
        "--format=s16le".into(),
        format!("--rate={RATE}"),
        "--channels=1".into(),
        "--raw".into(),
        format!("--latency-msec={LATENCY_MSEC}"),
    ]
}

/// A running recording of one stream.
pub struct Recording {
    /// The raw samples; they end when the stream or the recorder ends.
    pub pcm: Box<dyn Read + Send>,
    /// Ends the recorder (if it still runs) and reaps it.
    pub stop: Box<dyn FnOnce() + Send>,
}

/// How a tap reads its levels: a volume tap hears the stream after its volume (`gain`), a
/// meter tap the stream as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hears {
    AfterGain,
    AsIs,
}

/// The samples of `bytes` (s16le) as floats in `out`, with `carry` holding an odd last byte
/// for the next chunk.
pub fn samples(bytes: &[u8], carry: &mut Option<u8>, out: &mut Vec<f32>) {
    out.clear();
    let mut rest = bytes;
    if let Some(low) = carry.take() {
        let Some((&high, tail)) = rest.split_first() else {
            *carry = Some(low);
            return;
        };
        out.push(f32::from(i16::from_le_bytes([low, high])) / 32768.0);
        rest = tail;
    }
    let (pairs, odd) = rest.as_chunks::<2>();
    *carry = odd.first().copied();
    out.extend(
        pairs
            .iter()
            .map(|pair| f32::from(i16::from_le_bytes(*pair)) / 32768.0),
    );
}

/// Records one chunk on `meter`: the output peak and, when `keeps`, the samples for the
/// spectrum. The input peak of a volume tap is the output undone by its gain.
pub fn measure(meter: &TapMeter, chunk: &[f32], hears: Hears, keeps: bool, now: Instant) {
    let peak = crate::audio::peak_of(chunk);
    let peak_in = match hears {
        Hears::AfterGain if meter.gain() > 0.0 => peak / meter.gain(),
        _ => peak,
    };
    if keeps {
        meter.keep_samples(chunk, 1, 1.0, now);
    }
    meter.record(peak_in, peak, now);
}

/// Reads `pcm` until it ends, measuring every chunk. Memory stays at one chunk.
pub fn pump(mut pcm: impl Read, meter: &TapMeter, hears: Hears, keeps: &AtomicBool) {
    let mut bytes = [0u8; CHUNK];
    let mut chunk = Vec::with_capacity(CHUNK / 2 + 1);
    let mut carry = None;
    loop {
        match pcm.read(&mut bytes) {
            Ok(0) => return,
            Ok(read) => {
                samples(&bytes[..read], &mut carry, &mut chunk);
                if !chunk.is_empty() {
                    let keeps = keeps.load(Ordering::Relaxed);
                    measure(meter, &chunk, hears, keeps, Instant::now());
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

/// A recording and the thread that measures it. Dropping it ends the recorder and waits for
/// the thread.
pub struct Recorder {
    stop: Option<Box<dyn FnOnce() + Send>>,
    thread: Option<JoinHandle<()>>,
    /// Whether this stream feeds the spectrum (one stream per tap does).
    pub keeps: Arc<AtomicBool>,
}

impl Recorder {
    pub fn start(recording: Recording, meter: Arc<TapMeter>, hears: Hears) -> Option<Self> {
        let keeps = Arc::new(AtomicBool::new(false));
        let Recording { pcm, stop } = recording;
        let flag = keeps.clone();
        let spawned = thread::Builder::new()
            .name("toolcrab-audio-meter".into())
            .spawn(move || pump(pcm, &meter, hears, &flag));
        match spawned {
            Ok(thread) => Some(Self {
                stop: Some(stop),
                thread: Some(thread),
                keeps,
            }),
            Err(_) => {
                stop();
                None
            }
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn pcm(values: &[i16]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect()
    }

    #[test]
    fn the_parec_arguments_are_fixed_and_name_only_a_number() {
        assert_eq!(
            parec_args(81),
            [
                "--monitor-stream=81",
                "--format=s16le",
                "--rate=32000",
                "--channels=1",
                "--raw",
                "--latency-msec=30"
            ]
        );
    }

    #[test]
    fn silence_full_scale_and_the_middle_read_as_samples() {
        let (mut carry, mut out) = (None, Vec::new());
        samples(
            &pcm(&[0, i16::MAX, i16::MIN, 16384, -1]),
            &mut carry,
            &mut out,
        );
        assert_eq!(out[0], 0.0);
        assert!((out[1] - 0.99997).abs() < 1e-4);
        assert_eq!(out[2], -1.0);
        assert_eq!(out[3], 0.5);
        assert!(out[4] < 0.0 && out[4] > -1e-4);
        assert_eq!(carry, None);
        samples(&[], &mut carry, &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn an_odd_byte_waits_for_the_next_chunk() {
        let bytes = pcm(&[1000, -2000, 3000]);
        let (mut carry, mut out) = (None, Vec::new());
        samples(&bytes[..3], &mut carry, &mut out);
        assert_eq!(out, [1000.0 / 32768.0]);
        assert_eq!(carry, Some(bytes[2]));
        samples(&bytes[3..4], &mut carry, &mut out);
        assert_eq!(out, [-2000.0 / 32768.0]);
        assert_eq!(carry, None);
        samples(&bytes[4..5], &mut carry, &mut out);
        assert!(out.is_empty());
        assert_eq!(carry, Some(bytes[4]));
        samples(&[], &mut carry, &mut out);
        assert_eq!(carry, Some(bytes[4]), "an empty chunk keeps the byte");
        samples(&bytes[5..], &mut carry, &mut out);
        assert_eq!(out, [3000.0 / 32768.0]);
    }

    #[test]
    fn a_meter_reads_peaks_as_they_are_and_a_volume_tap_undoes_its_gain() {
        let now = Instant::now();
        let meter = TapMeter::new(0.5);
        measure(&meter, &[0.0; 4], Hears::AfterGain, false, now);
        let levels = meter.take_levels();
        assert_eq!((levels.input_peak, levels.output_peak), (0.0, 0.0));
        assert!(!meter.audible(now, Duration::from_secs(1)), "silence");
        measure(&meter, &[0.1, -0.25, 0.2], Hears::AfterGain, false, now);
        let levels = meter.take_levels();
        assert_eq!((levels.input_peak, levels.output_peak), (0.5, 0.25));
        meter.set_gain(0.0);
        measure(&meter, &[-1.0], Hears::AfterGain, false, now);
        assert_eq!(meter.take_levels().input_peak, 1.0, "no division by zero");
        measure(&meter, &[-1.0], Hears::AsIs, false, now);
        let levels = meter.take_levels();
        assert_eq!((levels.input_peak, levels.output_peak), (1.0, 1.0));
        assert!(meter.audible(now, Duration::from_secs(1)), "full scale");
    }

    #[test]
    fn only_the_keeping_stream_feeds_the_spectrum() {
        let now = Instant::now();
        let meter = TapMeter::new(1.0);
        meter.want_samples(now + Duration::from_secs(5));
        measure(&meter, &[0.5; 8], Hears::AsIs, false, now);
        let mut out = [0.0f32; 8];
        assert!(!meter.latest_samples(&mut out, now, Duration::from_secs(1)));
        measure(&meter, &[0.5; 8], Hears::AsIs, true, now);
        assert!(meter.latest_samples(&mut out, now, Duration::from_secs(1)));
        assert_eq!(out, [0.5; 8]);
    }

    #[test]
    fn the_pump_reads_until_the_stream_ends() {
        let meter = TapMeter::new(1.0);
        let mut bytes = pcm(&[0; 3000]);
        bytes.extend(pcm(&[i16::MIN]));
        bytes.push(7);
        pump(&bytes[..], &meter, Hears::AsIs, &AtomicBool::new(true));
        assert_eq!(meter.take_levels().output_peak, 1.0);
    }

    #[test]
    fn a_recorder_stops_its_recording_and_its_thread() {
        let (sender, receiver) = std::sync::mpsc::channel::<Vec<u8>>();
        struct Feed(std::sync::mpsc::Receiver<Vec<u8>>, Vec<u8>);
        impl Read for Feed {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                if self.1.is_empty() {
                    match self.0.recv() {
                        Ok(bytes) => self.1 = bytes,
                        Err(_) => return Ok(0),
                    }
                }
                let count = out.len().min(self.1.len());
                out[..count].copy_from_slice(&self.1[..count]);
                self.1.drain(..count);
                Ok(count)
            }
        }
        let meter = Arc::new(TapMeter::new(1.0));
        let sender = Arc::new(std::sync::Mutex::new(Some(sender)));
        let stopper = sender.clone();
        let recording = Recording {
            pcm: Box::new(Feed(receiver, Vec::new())),
            stop: Box::new(move || {
                stopper.lock().unwrap().take();
            }),
        };
        let recorder = Recorder::start(recording, meter.clone(), Hears::AsIs).unwrap();
        let feed = sender.lock().unwrap().clone().unwrap();
        feed.send(pcm(&[16384])).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while meter.take_display_peak() == 0.0 {
            assert!(Instant::now() < deadline, "no level");
            thread::sleep(Duration::from_millis(2));
        }
        drop(feed);
        drop(recorder);
        assert!(sender.lock().unwrap().is_none(), "stopped");
    }
}
