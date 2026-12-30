//! Moves captured audio to the wav file on a writer thread and reports gaps and silence.

use std::io::{self, Seek, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rtrb::{Consumer, RingBuffer};
use toolcrab_platform::spectrum::Analyzer;

use crate::SAMPLE_RATE;
use crate::capture::{Capture, Format, Signals};
use crate::engine::Result;
use crate::heard::Heard;
use crate::resample::Resampler;
use crate::wav::WavSink;

/// Frequency bands of the meter, lowest first.
pub const BANDS: usize = 16;
/// Samples a spectrum is taken from: 32 ms at [`SAMPLE_RATE`], 31.25 Hz between bins.
const WINDOW: usize = 512;
/// The spectrum's lowest and highest band edges in Hz.
pub const BAND_RANGE_HZ: (f32, f32) = (100.0, 7_000.0);

/// How often the writer drains the ring. Ours.
pub const TICK: Duration = Duration::from_millis(50);
/// Seconds of device audio the ring holds while the writer is late. Ours.
pub const RING_SECONDS: usize = 10;
/// No audio from the device for this long is a gap. Ours.
pub const STALL: Duration = Duration::from_secs(1);
/// The opening stretch of a recording checked for silence, in samples: 1.5 s. Ours.
pub const SILENT_AFTER: u32 = SAMPLE_RATE * 3 / 2;
/// Below this peak the opening stretch is silent: under one step of 16-bit audio. Ours.
pub const SILENT_FLOOR: f32 = 1.0 / 32768.0;
/// How long [`Recorder::pause`] and [`Recorder::resume`] wait for the writer thread. Ours.
pub const HANDSHAKE: Duration = Duration::from_millis(4 * TICK.as_millis() as u64);

/// What the recorder reports while it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecEvent {
    /// The first [`SILENT_AFTER`] samples stayed below [`SILENT_FLOOR`]: a muted or wrong
    /// microphone, or no permission. Sent at most once.
    Silent,
    /// Audio is missing at sample `at` of the file: `ms` of it was dropped because the ring was
    /// full, or the device sent nothing for `ms` when this was sent (once per stall). A device
    /// glitch ([`crate::capture::Severity::Glitch`]) loses an unknown length: `ms` 0 unless the
    /// ring dropped too. At most one per [`TICK`] for drops and glitches together.
    Gap { at: u32, ms: u32 },
    /// The device reported an error. The recorder does not stop on it: it keeps writing whatever
    /// audio still arrives until [`Recorder::stop`].
    Failed(String),
    /// Writing the file failed; nothing more is written. Sent once.
    DiskFull,
    /// More audio can be read from the file: [`Recorder::flushed`] grew. Sent after each flush,
    /// every [`crate::wav::FLUSH_EVERY`] samples; the stop sends none.
    Flushed,
    /// While paused, speech started (`true`) or ended (`false`) by [`crate::heard::Heard`]. Sent
    /// only on a change; each pause starts from not heard, and [`Recorder::resume`] sends nothing.
    Heard(bool),
}

/// The result of a finished recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded {
    /// Samples at [`SAMPLE_RATE`] in the file.
    pub samples: u32,
    pub duration: Duration,
    /// Device samples lost to a full ring.
    pub dropped: u64,
}

struct Shared {
    /// `f32` bits, dB relative to a full-scale sine; `NEG_INFINITY` is silence.
    bands: [AtomicU32; BANDS],
    flushed: AtomicU32,
    stop: AtomicBool,
    pause: Mutex<Pause>,
    /// Signalled when the writer takes up [`Pause::wanted`].
    settled: Condvar,
}

#[derive(Default)]
struct Pause {
    /// What the owner asked for.
    wanted: bool,
    /// The writer's state: `Some(file samples)` while it writes nothing.
    at: Option<u32>,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            bands: std::array::from_fn(|_| AtomicU32::new(f32::NEG_INFINITY.to_bits())),
            flushed: AtomicU32::default(),
            stop: AtomicBool::default(),
            pause: Mutex::default(),
            settled: Condvar::new(),
        }
    }
}

impl Shared {
    fn pause(&self) -> MutexGuard<'_, Pause> {
        self.pause.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A recording in progress. Dropping it stops it like [`Recorder::stop`], without the summary.
pub struct Recorder {
    capture: Box<dyn Capture>,
    shared: Arc<Shared>,
    writer: Option<JoinHandle<io::Result<Recorded>>>,
}

impl Recorder {
    /// Creates `wav` and starts `capture`.
    pub fn start(wav: &Path, capture: Box<dyn Capture>, events: Sender<RecEvent>) -> Result<Self> {
        Self::start_with(WavSink::create(wav)?, capture, events)
    }

    /// Records after the first `keep` samples of `wav`, a file a recorder wrote, as
    /// [`WavSink::append`] opens it; [`Recorder::flushed`], the gaps and the summary count from its
    /// start.
    pub fn append(
        wav: &Path,
        keep: u32,
        capture: Box<dyn Capture>,
        events: Sender<RecEvent>,
    ) -> Result<Self> {
        Self::start_with(WavSink::append(wav, keep)?, capture, events)
    }

    fn start_with<W: Write + Seek + Send + 'static>(
        sink: WavSink<W>,
        mut capture: Box<dyn Capture>,
        events: Sender<RecEvent>,
    ) -> Result<Self> {
        let format = capture.format();
        let capacity = format.rate as usize * usize::from(format.channels) * RING_SECONDS;
        let (producer, ring) = RingBuffer::new(capacity);
        let signals = Arc::new(Signals::default());
        let shared = Arc::new(Shared::default());
        shared.flushed.store(sink.flushed(), Ordering::Release);
        capture.start(producer, signals.clone())?;
        let writer = Writer {
            sink,
            ring,
            resampler: Resampler::new(format.rate, format.channels),
            format,
            signals,
            shared: shared.clone(),
            events,
        };
        let spawned = thread::Builder::new()
            .name("toolcrab-dictation-writer".into())
            .spawn(move || writer.run());
        match spawned {
            Ok(handle) => Ok(Self {
                capture,
                shared,
                writer: Some(handle),
            }),
            Err(e) => {
                capture.stop();
                Err(e.into())
            }
        }
    }

    /// The strongest frequency's level in each band of the last 32 ms, lowest band first, in dB
    /// relative to a full-scale sine (`f32::NEG_INFINITY` is silence).
    pub fn bands(&self) -> [f32; BANDS] {
        self.meter().bands()
    }

    /// Samples the file holds for sure; reading up to here never meets a partial write.
    pub fn flushed(&self) -> u32 {
        self.meter().flushed()
    }

    /// [`Meter::bands`], [`Meter::flushed`] and [`Meter::paused`] for another thread; they stay at
    /// their last values after the stop.
    pub fn meter(&self) -> Meter {
        Meter(self.shared.clone())
    }

    /// Stops writing while the microphone stays open: audio captured before the call is written and
    /// readable ([`Recorder::flushed`] reaches it), audio captured after it returns is read for the
    /// meter and [`RecEvent::Heard`] only. Returns the file's samples at the pause; paused already,
    /// the same count at once. Waits up to [`HANDSHAKE`] for the writer thread; past that it
    /// returns [`Recorder::flushed`], a lower bound, and the writer pauses when it gets to the
    /// request.
    pub fn pause(&self) -> u32 {
        self.settle(true).unwrap_or_else(|| self.flushed())
    }

    /// Writes again, from the audio captured after it returns on; what came in while paused is
    /// dropped. Not paused, it does nothing. Waits up to [`HANDSHAKE`] like [`Recorder::pause`].
    pub fn resume(&self) {
        self.settle(false);
    }

    /// Asks the writer to be `paused` and waits for it; returns where it paused.
    fn settle(&self, paused: bool) -> Option<u32> {
        let mut state = self.shared.pause();
        state.wanted = paused;
        if state.at.is_some() != paused {
            if let Some(writer) = &self.writer {
                writer.thread().unpark();
            }
            state = self
                .shared
                .settled
                .wait_timeout_while(state, HANDSHAKE, |s| s.at.is_some() != paused)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        state.at
    }

    /// Stops the capture, writes what the ring still holds and closes the file. A write error
    /// during the recording is returned here as well.
    pub fn stop(mut self) -> Result<Recorded> {
        self.shutdown()
    }

    fn shutdown(&mut self) -> Result<Recorded> {
        self.capture.stop();
        self.shared.stop.store(true, Ordering::Release);
        let Some(writer) = self.writer.take() else {
            return Err("the recorder is already stopped".into());
        };
        writer.thread().unpark();
        match writer.join() {
            Ok(done) => Ok(done?),
            Err(_) => Err("the recorder's writer thread panicked".into()),
        }
    }
}

/// The live numbers of one recording ([`Recorder::meter`]), readable from any thread.
#[derive(Clone)]
pub struct Meter(Arc<Shared>);

impl Meter {
    /// The strongest frequency's level in each band of the last 32 ms, lowest band first, in dB
    /// relative to a full-scale sine (`f32::NEG_INFINITY` is silence).
    pub fn bands(&self) -> [f32; BANDS] {
        std::array::from_fn(|band| f32::from_bits(self.0.bands[band].load(Ordering::Relaxed)))
    }

    /// Samples the file holds for sure; reading up to here never meets a partial write.
    pub fn flushed(&self) -> u32 {
        self.0.flushed.load(Ordering::Acquire)
    }

    /// Whether the writer is paused: from when [`Recorder::pause`] takes effect until
    /// [`Recorder::resume`] does.
    pub fn paused(&self) -> bool {
        self.0.pause().at.is_some()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        if self.writer.is_some() {
            let _ = self.shutdown();
        }
    }
}

struct Writer<W: Write + Seek> {
    sink: WavSink<W>,
    ring: Consumer<f32>,
    resampler: Resampler,
    format: Format,
    signals: Arc<Signals>,
    shared: Arc<Shared>,
    events: Sender<RecEvent>,
}

impl<W: Write + Seek> Writer<W> {
    fn run(mut self) -> io::Result<Recorded> {
        let mut out = Vec::new();
        let mut made = self.sink.written();
        let mut failed: Option<io::Error> = None;
        let mut last_audio = Instant::now();
        let mut stalled = false;
        let mut checked = 0u32;
        let mut loudest = 0.0f32;
        let mut window: Vec<f32> = Vec::with_capacity(2 * WINDOW);
        let mut analyzer = Analyzer::<BANDS>::new(WINDOW, BAND_RANGE_HZ.0, BAND_RANGE_HZ.1);
        let mut dropped_seen = 0u64;
        let mut glitches_seen = 0u64;
        let mut paused = false;
        let mut heard = Heard::default();
        loop {
            let stopping = self.shared.stop.load(Ordering::Acquire);
            // Read before the ring, so all audio captured before `pause` was called is written.
            let wanted = self.shared.pause().wanted;
            out.clear();
            let ready = self.ring.slots();
            if ready > 0 {
                let chunk = self.ring.read_chunk(ready).expect("slots are ready");
                let (a, b) = chunk.as_slices();
                self.resampler.push(a, &mut out);
                self.resampler.push(b, &mut out);
                chunk.commit_all();
                last_audio = Instant::now();
                stalled = false;
            }
            if stopping {
                self.resampler.finish(&mut out);
            }
            let bands = if out.is_empty() {
                [f32::NEG_INFINITY; BANDS]
            } else {
                window.extend_from_slice(&out[out.len().saturating_sub(WINDOW)..]);
                window.drain(..window.len().saturating_sub(WINDOW));
                analyzer.band_peak_db(&window, SAMPLE_RATE as f32)
            };
            for (slot, value) in self.shared.bands.iter().zip(bands) {
                slot.store(value.to_bits(), Ordering::Relaxed);
            }

            if checked < SILENT_AFTER {
                let take = out.len().min((SILENT_AFTER - checked) as usize);
                loudest = out[..take].iter().fold(loudest, |m, v| m.max(v.abs()));
                checked += take as u32;
                if checked == SILENT_AFTER && loudest < SILENT_FLOOR {
                    self.send(RecEvent::Silent);
                }
            }
            let writing = !paused;
            let pausing = writing && wanted;
            if writing && failed.is_none() {
                let before = self.sink.flushed();
                let written = self
                    .sink
                    .write(&out)
                    .and_then(|()| if pausing { self.sink.flush() } else { Ok(()) });
                match written {
                    Ok(()) => {
                        let flushed = self.sink.flushed();
                        self.shared.flushed.store(flushed, Ordering::Release);
                        if flushed > before {
                            self.send(RecEvent::Flushed);
                        }
                    }
                    Err(e) => {
                        failed = Some(e);
                        self.send(RecEvent::DiskFull);
                    }
                }
            }
            if writing {
                made += out.len() as u32;
            }
            let dropped = self.signals.dropped.load(Ordering::Relaxed);
            let glitches = self.signals.glitches.load(Ordering::Relaxed);
            if dropped > dropped_seen || glitches > glitches_seen {
                let per_second = u64::from(self.format.rate) * u64::from(self.format.channels);
                let ms = ((dropped - dropped_seen) * 1000 / per_second) as u32;
                dropped_seen = dropped;
                glitches_seen = glitches;
                if writing {
                    self.send(RecEvent::Gap { at: made, ms });
                }
            }
            if pausing && self.settle(Some(made)) {
                paused = true;
                heard = Heard::default();
            } else if paused && !wanted && self.settle(None) {
                paused = false;
                last_audio = Instant::now();
                stalled = false;
            } else if paused {
                for on in heard.push(&out) {
                    self.send(RecEvent::Heard(on));
                }
            }

            let quiet = last_audio.elapsed();
            if !stalled && !stopping && !paused && quiet >= STALL {
                stalled = true;
                self.send(RecEvent::Gap {
                    at: made,
                    ms: quiet.as_millis() as u32,
                });
            }
            let error = self
                .signals
                .error
                .lock()
                .ok()
                .and_then(|mut slot| slot.take());
            if let Some(message) = error {
                self.send(RecEvent::Failed(message));
            }
            if stopping {
                break;
            }
            thread::park_timeout(TICK);
        }
        if let Some(e) = failed {
            return Err(e);
        }
        let samples = self.sink.written();
        self.sink.finish()?;
        self.shared.flushed.store(samples, Ordering::Release);
        Ok(Recorded {
            samples,
            duration: Duration::from_secs_f64(f64::from(samples) / f64::from(SAMPLE_RATE)),
            dropped: dropped_seen,
        })
    }

    fn send(&self, event: RecEvent) {
        let _ = self.events.send(event);
    }

    /// Takes up `at` (`Some`: paused at those file samples) unless the owner changed its mind since
    /// [`Pause::wanted`] was read (a timed-out [`Recorder::pause`] and then [`Recorder::resume`]);
    /// whether it did.
    fn settle(&self, at: Option<u32>) -> bool {
        let mut state = self.shared.pause();
        if state.wanted != at.is_some() {
            return false;
        }
        state.at = at;
        self.shared.settled.notify_all();
        true
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicU64;
    use std::sync::mpsc::{self, Receiver};

    use rtrb::Producer;

    use super::*;
    use crate::wav::tests::TempDir;
    use crate::wav::{FLUSH_EVERY, read_range, sample_count};

    /// Pushes all of `samples` on `start`, then holds the ring until `stop`, like a device that
    /// went quiet. With `piece` set, a thread pushes timed pieces until the samples run out or
    /// `stop` is called; `pushed` counts what reached the ring. Without `piece`, the test can
    /// push more through `ring` and raise errors through `signals` while it records.
    #[derive(Default)]
    struct Fake {
        format: Option<Format>,
        samples: Vec<f32>,
        piece: Option<usize>,
        dropped: u64,
        error: Option<String>,
        /// Xruns raised on `start`, after the samples.
        xruns: usize,
        ring: Arc<Mutex<Option<Producer<f32>>>>,
        signals: Arc<Mutex<Option<Arc<Signals>>>>,
        feeder: Option<(Arc<AtomicBool>, JoinHandle<Producer<f32>>)>,
        stopped: Arc<Mutex<bool>>,
        pushed: Arc<AtomicU64>,
    }

    impl Fake {
        fn new(rate: u32, channels: u16, samples: Vec<f32>) -> Self {
            Self {
                format: Some(Format { rate, channels }),
                samples,
                ..Self::default()
            }
        }
    }

    impl Capture for Fake {
        fn format(&self) -> Format {
            self.format.unwrap()
        }

        fn start(&mut self, mut ring: Producer<f32>, signals: Arc<Signals>) -> Result<()> {
            signals.dropped.fetch_add(self.dropped, Ordering::Relaxed);
            if let Some(e) = self.error.take() {
                signals.fail(e);
            }
            let samples = std::mem::take(&mut self.samples);
            match self.piece {
                None => {
                    for v in samples {
                        ring.push(v).unwrap();
                    }
                    *self.ring.lock().unwrap() = Some(ring);
                }
                Some(piece) => {
                    let stop = Arc::new(AtomicBool::new(false));
                    let quit = stop.clone();
                    let pushed = self.pushed.clone();
                    let feeder = thread::spawn(move || {
                        for part in samples.chunks(piece) {
                            for &v in part {
                                while ring.push(v).is_err() {
                                    thread::yield_now();
                                }
                                pushed.fetch_add(1, Ordering::Relaxed);
                            }
                            if quit.load(Ordering::Relaxed) {
                                break;
                            }
                            thread::sleep(Duration::from_millis(10));
                        }
                        ring
                    });
                    self.feeder = Some((stop, feeder));
                }
            }
            for _ in 0..self.xruns {
                signals.device_error(&cpal::Error::new(cpal::ErrorKind::Xrun));
            }
            *self.signals.lock().unwrap() = Some(signals);
            Ok(())
        }

        fn stop(&mut self) {
            if let Some((stop, feeder)) = self.feeder.take() {
                stop.store(true, Ordering::Relaxed);
                drop(feeder.join().unwrap());
            }
            *self.ring.lock().unwrap() = None;
            *self.stopped.lock().unwrap() = true;
        }
    }

    fn tone(n: usize, amp: f32) -> Vec<f32> {
        (0..n).map(|i| amp * (i as f32 * 0.05).sin()).collect()
    }

    /// The events of `rx` so far but `RecEvent::Flushed`.
    fn reported(rx: &Receiver<RecEvent>) -> Vec<RecEvent> {
        rx.try_iter().filter(|e| *e != RecEvent::Flushed).collect()
    }

    fn record(dir: &TempDir, fake: Fake) -> (Recorder, Receiver<RecEvent>, std::path::PathBuf) {
        let path = dir.file("rec.wav");
        let (tx, rx) = mpsc::channel();
        let recorder = Recorder::start(&path, Box::new(fake), tx).unwrap();
        (recorder, rx, path)
    }

    #[test]
    fn records_the_exact_sample_count() {
        let dir = TempDir::new("rec-exact");
        let fake = Fake::new(48_000, 2, tone(48_000 * 2 * 3, 0.5));
        let (recorder, rx, path) = record(&dir, fake);
        let done = recorder.stop().unwrap();
        assert_eq!(
            done,
            Recorded {
                samples: 48_000,
                duration: Duration::from_secs(3),
                dropped: 0
            }
        );
        assert_eq!(sample_count(&path).unwrap(), 48_000);
        assert_eq!(reported(&rx), []);
    }

    #[test]
    fn stop_writes_what_the_ring_still_holds() {
        let dir = TempDir::new("rec-ring");
        let n = 16_000 * RING_SECONDS;
        let (recorder, _rx, path) = record(&dir, Fake::new(16_000, 1, tone(n, 0.3)));
        assert_eq!(recorder.stop().unwrap().samples as usize, n);
        let back = read_range(&path, 0, u32::MAX).unwrap();
        assert_eq!(back.len(), n);
        assert!((back[n - 1] - 0.3 * ((n - 1) as f32 * 0.05).sin()).abs() < 1e-3);
    }

    #[test]
    fn upsampled_tail_is_kept_at_stop() {
        let dir = TempDir::new("rec-tail");
        let (recorder, _rx, _path) = record(&dir, Fake::new(8_000, 1, tone(8_001, 0.3)));
        assert_eq!(recorder.stop().unwrap().samples, 16_002);
    }

    #[test]
    fn silent_opening_is_reported_once() {
        let dir = TempDir::new("rec-silent");
        let mut audio = vec![0.0; SILENT_AFTER as usize];
        audio.extend(tone(16_000, 0.5));
        let (recorder, rx, _path) = record(&dir, Fake::new(16_000, 1, audio));
        recorder.stop().unwrap();
        assert_eq!(reported(&rx), [RecEvent::Silent]);
    }

    #[test]
    fn sound_in_the_opening_is_not_silent() {
        let dir = TempDir::new("rec-not-silent");
        let mut audio = vec![0.0; SILENT_AFTER as usize - 1];
        audio.push(0.01);
        audio.extend(vec![0.0; 32_000]);
        let (recorder, rx, _path) = record(&dir, Fake::new(16_000, 1, audio));
        recorder.stop().unwrap();
        assert_eq!(reported(&rx), []);

        let dir = TempDir::new("rec-short-silent");
        let short = vec![0.0; SILENT_AFTER as usize - 1];
        let (recorder, rx, _path) = record(&dir, Fake::new(16_000, 1, short));
        recorder.stop().unwrap();
        assert_eq!(reported(&rx), []);
    }

    #[test]
    fn a_stalled_device_is_a_gap() {
        let dir = TempDir::new("rec-stall");
        let (recorder, rx, _path) = record(&dir, Fake::new(16_000, 1, tone(1_600, 0.5)));
        let event = rx.recv_timeout(STALL * 3).unwrap();
        let RecEvent::Gap { at, ms } = event else {
            panic!("{event:?}");
        };
        assert_eq!(at, 1_600);
        assert!((1_000..1_500).contains(&ms), "{ms}");
        recorder.stop().unwrap();
        assert_eq!(reported(&rx), [], "one gap per stall");
    }

    #[test]
    fn ring_overflow_is_a_gap() {
        let dir = TempDir::new("rec-overflow");
        let mut fake = Fake::new(48_000, 2, tone(9_600, 0.5));
        fake.dropped = 48_000;
        let (recorder, rx, _path) = record(&dir, fake);
        let done = recorder.stop().unwrap();
        assert_eq!(done.dropped, 48_000);
        assert_eq!(reported(&rx), [RecEvent::Gap { at: 1_600, ms: 500 }]);
    }

    #[test]
    fn an_appended_recording_counts_from_the_start_of_the_file() {
        let dir = TempDir::new("rec-append");
        let (first, _rx, path) = record(&dir, Fake::new(16_000, 1, tone(4_000, 0.5)));
        assert_eq!(first.stop().unwrap().samples, 4_000);
        let mut fake = Fake::new(16_000, 1, tone(3_200, 0.25));
        fake.dropped = 8_000;
        let (tx, rx) = mpsc::channel();
        let recorder = Recorder::append(&path, 3_000, Box::new(fake), tx).unwrap();
        assert_eq!(recorder.flushed(), 3_000, "the kept part reads at once");
        let done = recorder.stop().unwrap();
        assert_eq!(
            (done.samples, done.duration),
            (
                6_200,
                Duration::from_millis(387) + Duration::from_micros(500)
            )
        );
        assert_eq!(reported(&rx), [RecEvent::Gap { at: 6_200, ms: 500 }]);
        let back = read_range(&path, 0, u32::MAX).unwrap();
        assert_eq!(back.len(), 6_200);
        let peak = |part: &[f32]| part.iter().fold(0f32, |m, v| m.max(v.abs()));
        assert!(peak(&back[..3_000]) > 0.45, "the first tone kept");
        assert!(
            peak(&back[3_000..]) <= 0.25 + 1e-4,
            "only the new tone after it"
        );
    }

    #[test]
    fn device_error_is_reported_and_recording_goes_on() {
        let dir = TempDir::new("rec-device");
        let mut fake = Fake::new(16_000, 1, tone(4_000, 0.5));
        fake.error = Some("device unplugged".into());
        let (recorder, rx, _path) = record(&dir, fake);
        assert_eq!(recorder.stop().unwrap().samples, 4_000);
        assert_eq!(reported(&rx), [RecEvent::Failed("device unplugged".into())]);
    }

    /// The next event of `rx` but `RecEvent::Flushed`.
    fn next(rx: &Receiver<RecEvent>) -> RecEvent {
        loop {
            match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
                RecEvent::Flushed => {}
                event => return event,
            }
        }
    }

    #[test]
    fn xruns_are_gaps_and_the_recording_goes_on_until_a_fatal_error() {
        let dir = TempDir::new("rec-xrun");
        let mut fake = Fake::new(16_000, 1, tone(1_600, 0.5));
        fake.xruns = 3;
        let ring = fake.ring.clone();
        let signals = fake.signals.clone();
        let raise = |kind| {
            let signals = signals.lock().unwrap();
            signals
                .as_ref()
                .unwrap()
                .device_error(&cpal::Error::new(kind));
        };
        let (recorder, rx, path) = record(&dir, fake);
        assert_eq!(
            next(&rx),
            RecEvent::Gap { at: 1_600, ms: 0 },
            "three in a row before a tick: one gap"
        );

        {
            let mut ring = ring.lock().unwrap();
            let ring = ring.as_mut().unwrap();
            for v in tone(3_200, 0.25) {
                ring.push(v).unwrap();
            }
            while ring.slots() < ring.buffer().capacity() {
                thread::yield_now();
            }
        }
        raise(cpal::ErrorKind::Xrun);
        assert_eq!(next(&rx), RecEvent::Gap { at: 4_800, ms: 0 });

        raise(cpal::ErrorKind::RealtimeDenied);
        raise(cpal::ErrorKind::DeviceNotAvailable);
        let RecEvent::Failed(why) = next(&rx) else {
            panic!("a fatal error after the xruns still fails");
        };
        assert_eq!(why, cpal::ErrorKind::DeviceNotAvailable.to_string());

        let done = recorder.stop().unwrap();
        assert_eq!((done.samples, done.dropped), (4_800, 0));
        assert_eq!(reported(&rx), []);
        let back = read_range(&path, 0, u32::MAX).unwrap();
        assert!(
            back[1_600..].iter().all(|v| v.abs() <= 0.25 + 1e-4),
            "the audio after the xrun is the later tone"
        );
        assert!(back[1_600..].iter().any(|v| v.abs() > 0.2));
    }

    #[test]
    fn an_xrun_and_a_full_ring_in_one_tick_are_one_gap_with_the_dropped_length() {
        let dir = TempDir::new("rec-xrun-drop");
        let mut fake = Fake::new(16_000, 1, tone(1_600, 0.5));
        fake.xruns = 1;
        fake.dropped = 8_000;
        let (recorder, rx, _path) = record(&dir, fake);
        recorder.stop().unwrap();
        assert_eq!(reported(&rx), [RecEvent::Gap { at: 1_600, ms: 500 }]);
    }

    struct Full {
        inner: Cursor<Vec<u8>>,
        limit: u64,
    }

    impl Write for Full {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.inner.position() + buf.len() as u64 > self.limit {
                return Err(io::ErrorKind::StorageFull.into());
            }
            self.inner.write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Seek for Full {
        fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
            self.inner.seek(to)
        }
    }

    #[test]
    fn write_error_is_disk_full() {
        let sink = WavSink::new(Full {
            inner: Cursor::new(Vec::new()),
            limit: 10_000,
        })
        .unwrap();
        let (tx, rx) = mpsc::channel();
        let fake = Fake::new(16_000, 1, tone(32_000, 0.5));
        let recorder = Recorder::start_with(sink, Box::new(fake), tx).unwrap();
        let e = recorder.stop().unwrap_err();
        let kind = e.downcast_ref::<io::Error>().map(io::Error::kind);
        assert_eq!(kind, Some(io::ErrorKind::StorageFull), "{e}");
        assert_eq!(reported(&rx), [RecEvent::DiskFull]);
    }

    #[test]
    fn unwritable_path_fails_to_start_and_leaves_the_device_alone() {
        let dir = TempDir::new("rec-dir");
        let fake = Fake::default();
        let stopped = fake.stopped.clone();
        let (tx, _rx) = mpsc::channel();
        assert!(Recorder::start(&dir.0, Box::new(fake), tx).is_err());
        assert!(!*stopped.lock().unwrap());
    }

    #[test]
    fn flushed_never_runs_ahead_of_the_file() {
        let dir = TempDir::new("rec-flushed");
        let total = 16_000 * 4;
        let mut fake = Fake::new(16_000, 1, tone(total, 0.5));
        fake.piece = Some(1_600);
        let pushed = fake.pushed.clone();
        let (recorder, _rx, path) = record(&dir, fake);
        let mut seen = Vec::new();
        let started = Instant::now();
        let watched = total as u32 * 3 / 4;
        while recorder.flushed() < watched && started.elapsed() < Duration::from_secs(5) {
            let flushed = recorder.flushed();
            let on_disk = sample_count(&path).unwrap();
            assert!(flushed <= on_disk, "{flushed} > {on_disk}");
            assert_eq!(
                read_range(&path, 0, flushed).unwrap().len(),
                flushed as usize
            );
            seen.push(flushed);
            thread::sleep(Duration::from_millis(1));
        }
        assert!(seen.windows(2).all(|w| w[0] <= w[1]));
        seen.dedup();
        assert!(seen.iter().filter(|&&f| f > 0).count() >= 2, "{seen:?}");
        let samples = recorder.stop().unwrap().samples;
        let pushed = pushed.load(Ordering::Relaxed) as u32;
        assert_eq!(samples, pushed);
        assert_eq!(sample_count(&path).unwrap(), pushed);
    }

    #[test]
    fn each_flush_is_reported_once_the_audio_can_be_read() {
        let flushes = |n: u32| {
            let dir = TempDir::new("rec-flush-event");
            let (recorder, rx, _path) = record(&dir, Fake::new(16_000, 1, tone(n as usize, 0.5)));
            let first = rx.recv_timeout(Duration::from_millis(500));
            let readable = recorder.flushed();
            recorder.stop().unwrap();
            let rest = rx.try_iter().filter(|e| *e == RecEvent::Flushed).count();
            (first.ok(), readable, rest)
        };
        assert_eq!(
            flushes(FLUSH_EVERY - 1),
            (None, 0, 0),
            "under one flush; none at stop"
        );
        let (first, readable, rest) = flushes(FLUSH_EVERY);
        assert_eq!(first, Some(RecEvent::Flushed), "exactly one flush");
        assert_eq!((readable, rest), (FLUSH_EVERY, 0));
        let (first, readable, _) = flushes(FLUSH_EVERY + 1);
        assert_eq!(first, Some(RecEvent::Flushed));
        assert!(readable >= FLUSH_EVERY, "{readable}");
    }

    #[test]
    fn bands_follow_the_tone() {
        let dir = TempDir::new("rec-bands");
        let samples: Vec<f32> = (0..16_000)
            .map(|i| (std::f32::consts::TAU * 1000.0 * i as f32 / 16_000.0).sin())
            .collect();
        let (recorder, _rx, _path) = record(&dir, Fake::new(16_000, 1, samples));
        let started = Instant::now();
        let mut bands = recorder.bands();
        while bands.iter().all(|b| *b < -6.0) && started.elapsed() < Duration::from_secs(1) {
            thread::sleep(Duration::from_millis(5));
            bands = recorder.bands();
        }
        let loudest = bands.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        assert!(loudest > -6.0, "{bands:?}");
        recorder.stop().unwrap();
    }

    /// Pushes `samples` into the ring of a `Fake` without `piece`.
    fn push(ring: &Mutex<Option<Producer<f32>>>, samples: &[f32]) {
        let mut ring = ring.lock().unwrap();
        let ring = ring.as_mut().unwrap();
        for &v in samples {
            ring.push(v).unwrap();
        }
    }

    /// Pushes `samples` and waits until the writer has taken them from the ring.
    fn push_taken(ring: &Mutex<Option<Producer<f32>>>, samples: &[f32]) {
        push(ring, samples);
        let mut ring = ring.lock().unwrap();
        let ring = ring.as_mut().unwrap();
        while ring.slots() < ring.buffer().capacity() {
            thread::yield_now();
        }
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn pause_writes_what_came_before_and_resume_what_comes_after() {
        let dir = TempDir::new("rec-pause");
        let fake = Fake::new(16_000, 1, vec![0.5; 4_000]);
        let ring = fake.ring.clone();
        let (recorder, rx, path) = record(&dir, fake);
        push(&ring, &[0.75; 1_000]);
        assert_eq!(
            recorder.pause(),
            5_000,
            "up to the last sample before the call"
        );
        assert_eq!(recorder.flushed(), 5_000, "readable at once");
        assert!(recorder.meter().paused());

        push_taken(&ring, &[-0.5; 3_000]);
        push(&ring, &[-0.25; 1_000]);
        recorder.resume();
        assert!(!recorder.meter().paused());
        push(&ring, &[0.25; 2_000]);
        let done = recorder.stop().unwrap();

        assert_eq!(done.samples, 7_000);
        let back = read_range(&path, 0, u32::MAX).unwrap();
        assert_eq!(back.len(), 7_000);
        assert!(near(back[3_999], 0.5) && near(back[4_000], 0.75));
        assert!(near(back[4_999], 0.75), "the last sample before the pause");
        assert!(near(back[5_000], 0.25), "the first sample after the resume");
        assert!(back[5_000..].iter().all(|&v| near(v, 0.25)));
        assert_eq!(reported(&rx), []);
    }

    #[test]
    fn pause_before_any_audio_is_at_zero() {
        let dir = TempDir::new("rec-pause-zero");
        let fake = Fake::new(48_000, 2, Vec::new());
        let ring = fake.ring.clone();
        let (recorder, _rx, path) = record(&dir, fake);
        assert_eq!(recorder.pause(), 0);
        assert_eq!(recorder.flushed(), 0);
        push(&ring, &[0.5; 9_600]);
        recorder.resume();
        push(&ring, &[0.25; 9_600]);
        assert_eq!(recorder.stop().unwrap().samples, 1_600);
        let back = read_range(&path, 0, u32::MAX).unwrap();
        assert!(back.iter().all(|&v| near(v, 0.25)));
    }

    #[test]
    fn pausing_or_resuming_twice_changes_nothing() {
        let dir = TempDir::new("rec-pause-twice");
        let fake = Fake::new(16_000, 1, vec![0.5; 2_000]);
        let ring = fake.ring.clone();
        let (recorder, _rx, _path) = record(&dir, fake);
        recorder.resume();
        assert!(
            !recorder.meter().paused(),
            "resume while writing does nothing"
        );
        push(&ring, &[0.5; 1_000]);
        let at = recorder.pause();
        assert_eq!(at, 3_000);
        push_taken(&ring, &[-0.5; 1_000]);
        assert_eq!(recorder.pause(), at, "a second pause keeps the first place");
        recorder.resume();
        recorder.resume();
        push(&ring, &[0.25; 500]);
        assert_eq!(recorder.pause(), 3_500, "a new pause after the resume");
        recorder.resume();
        assert_eq!(recorder.stop().unwrap().samples, 3_500);
    }

    #[test]
    fn stop_while_paused_keeps_only_the_audio_before_the_pause() {
        let dir = TempDir::new("rec-pause-stop");
        let fake = Fake::new(16_000, 1, vec![0.5; 8_000]);
        let ring = fake.ring.clone();
        let (recorder, _rx, path) = record(&dir, fake);
        let at = recorder.pause();
        push_taken(&ring, &[-0.5; 4_000]);
        push(&ring, &[-0.25; 4_000]);
        let done = recorder.stop().unwrap();
        assert_eq!(
            (at, done.samples, done.duration),
            (8_000, 8_000, Duration::from_millis(500))
        );
        assert_eq!(sample_count(&path).unwrap(), 8_000);
        let back = read_range(&path, 0, u32::MAX).unwrap();
        assert!(back.iter().all(|&v| near(v, 0.5)));
    }

    #[test]
    fn dropping_while_paused_leaves_a_readable_file() {
        let dir = TempDir::new("rec-pause-drop");
        let fake = Fake::new(16_000, 1, vec![0.5; 6_000]);
        let ring = fake.ring.clone();
        let (recorder, _rx, path) = record(&dir, fake);
        recorder.pause();
        push(&ring, &[-0.5; 4_000]);
        drop(recorder);
        assert_eq!(sample_count(&path).unwrap(), 6_000);
        let header = std::fs::read(&path).unwrap();
        assert_eq!(
            u32::from_le_bytes(header[40..44].try_into().unwrap()),
            12_000
        );
    }

    #[test]
    fn no_gap_while_paused_and_gaps_after_the_resume_count_file_samples() {
        let dir = TempDir::new("rec-pause-gap");
        let fake = Fake::new(16_000, 1, tone(1_600, 0.5));
        let ring = fake.ring.clone();
        let signals = fake.signals.clone();
        let xrun = || {
            let signals = signals.lock().unwrap();
            signals
                .as_ref()
                .unwrap()
                .device_error(&cpal::Error::new(cpal::ErrorKind::Xrun));
        };
        let (recorder, rx, _path) = record(&dir, fake);
        assert_eq!(recorder.pause(), 1_600);
        xrun();
        thread::sleep(STALL + TICK * 4);
        assert_eq!(reported(&rx), [], "no stall and no glitch while paused");

        recorder.resume();
        thread::sleep(STALL / 2);
        assert_eq!(reported(&rx), [], "the silence of the pause is not a stall");
        push_taken(&ring, &tone(800, 0.5));
        xrun();
        assert_eq!(next(&rx), RecEvent::Gap { at: 2_400, ms: 0 });
        assert_eq!(recorder.stop().unwrap().samples, 2_400);
    }

    #[test]
    fn speech_while_paused_is_heard_on_change_only() {
        let dir = TempDir::new("rec-pause-heard");
        let fake = Fake::new(16_000, 1, vec![0.5; 16_000]);
        let ring = fake.ring.clone();
        let (recorder, rx, _path) = record(&dir, fake);
        recorder.pause();
        push(&ring, &[0.0; 4_800]);
        push(&ring, &[0.3; 4_800]);
        assert_eq!(next(&rx), RecEvent::Heard(true));
        push(&ring, &[0.0; 11_200]);
        assert_eq!(next(&rx), RecEvent::Heard(false));
        recorder.resume();
        push(&ring, &[0.0; 4_800]);
        push_taken(&ring, &[0.3; 8_000]);
        recorder.stop().unwrap();
        assert_eq!(reported(&rx), [], "nothing heard while writing");
    }

    #[test]
    fn speech_that_starts_and_ends_in_one_read_of_the_ring_is_heard_twice() {
        let dir = TempDir::new("rec-pause-heard-burst");
        let fake = Fake::new(16_000, 1, vec![0.5; 16_000]);
        let ring = fake.ring.clone();
        let (recorder, rx, _path) = record(&dir, fake);
        recorder.pause();
        let burst = [vec![0.0; 4_800], vec![0.3; 4_800], vec![0.0; 11_200]].concat();
        {
            let mut ring = ring.lock().unwrap();
            let mut chunk = ring.as_mut().unwrap().write_chunk(burst.len()).unwrap();
            let (first, second) = chunk.as_mut_slices();
            first.copy_from_slice(&burst[..first.len()]);
            second.copy_from_slice(&burst[first.len()..]);
            chunk.commit_all();
        }
        assert_eq!(next(&rx), RecEvent::Heard(true));
        assert_eq!(next(&rx), RecEvent::Heard(false));
        recorder.stop().unwrap();
        assert_eq!(reported(&rx), []);
    }

    /// A file whose `flush` waits while `held` is set.
    struct Slow {
        inner: Cursor<Vec<u8>>,
        held: Arc<(Mutex<bool>, std::sync::Condvar)>,
    }

    impl Write for Slow {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.inner.write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            let (held, released) = &*self.held;
            drop(
                released
                    .wait_while(held.lock().unwrap(), |held| *held)
                    .unwrap(),
            );
            Ok(())
        }
    }

    impl Seek for Slow {
        fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
            self.inner.seek(to)
        }
    }

    #[test]
    fn a_resume_while_a_timed_out_pause_still_flushes_keeps_the_audio_after_it() {
        let held = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let sink = WavSink::new(Slow {
            inner: Cursor::new(Vec::new()),
            held: held.clone(),
        })
        .unwrap();
        let fake = Fake::new(16_000, 1, Vec::new());
        let ring = fake.ring.clone();
        let (tx, _rx) = mpsc::channel();
        let recorder = Recorder::start_with(sink, Box::new(fake), tx).unwrap();
        push_taken(&ring, &[0.5; 100]);
        *held.0.lock().unwrap() = true;
        let asked = Instant::now();
        assert_eq!(recorder.pause(), 0, "timed out: the flushed lower bound");
        assert!(asked.elapsed() >= HANDSHAKE);
        recorder.resume();
        push(&ring, &[0.25; 300]);
        *held.0.lock().unwrap() = false;
        held.1.notify_all();
        push_taken(&ring, &[]);
        assert!(!recorder.meter().paused());
        assert_eq!(recorder.stop().unwrap().samples, 400, "nothing dropped");
    }

    #[test]
    fn dropping_without_stop_leaves_a_readable_file() {
        let dir = TempDir::new("rec-drop");
        let fake = Fake::new(44_100, 1, tone(44_100 * 2, 0.5));
        let stopped = fake.stopped.clone();
        let (recorder, _rx, path) = record(&dir, fake);
        drop(recorder);
        assert!(*stopped.lock().unwrap());
        assert_eq!(sample_count(&path).unwrap(), 32_000);
        let header = std::fs::read(&path).unwrap();
        assert_eq!(
            u32::from_le_bytes(header[40..44].try_into().unwrap()),
            64_000
        );
    }
}
