//! Plays a recording from its wav file: a feeder thread reads it, resamples it to the output's
//! rate and fills a ring the output's audio callback drains.
//!
//! The position is on the file's timeline in samples at `SAMPLE_RATE`: audio missing from the
//! file (a recorder gap) is not played, so the position matches `Chunk::start` / `end`.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rtrb::{Consumer, Producer, RingBuffer};

use crate::capture::{Format, Severity, severity};
use crate::engine::Result;
use crate::resample::Resampler;
use crate::{SAMPLE_RATE, wav};

/// How often the feeder tops up the ring and looks for the end.
pub const TICK: Duration = Duration::from_millis(10);
/// The ring holds this much audio at the output rate.
pub const RING_MS: usize = 250;
/// Samples of the file read at a time.
const BLOCK: u32 = SAMPLE_RATE / 20;

/// State an output shares with the player. The audio callback only touches the atomics.
#[derive(Debug, Default)]
pub struct PlaySignals {
    /// Ring samples the output has played (silence for an empty ring is not counted).
    pub played: AtomicU64,
    /// The last device error not yet reported.
    pub error: Mutex<Option<String>>,
}

impl PlaySignals {
    /// Keeps `message` for the player; a newer error replaces an unread one.
    pub fn fail(&self, message: String) {
        if let Ok(mut slot) = self.error.lock() {
            *slot = Some(message);
        }
    }

    /// Takes the error not yet reported.
    pub(crate) fn take_error(&self) -> Option<String> {
        self.error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// Takes an error from the device's stream by its `capture::severity`: only a fatal one
    /// ends the playback.
    pub fn device_error(&self, error: &cpal::Error) {
        if severity(error.kind()) == Severity::Fatal {
            self.fail(error.to_string());
        }
    }
}

/// A sink for audio: the system's output device, or a fake.
pub trait Output: Send {
    /// The rate the output plays at; the ring carries mono samples at this rate and the output
    /// writes each to all of its `channels`.
    fn format(&self) -> Format;
    /// Starts taking samples from `ring`; an empty ring plays silence. Never blocks.
    fn start(&mut self, ring: Consumer<f32>, signals: Arc<PlaySignals>) -> Result<()>;
    /// Stops; no sample is taken after it returns.
    fn stop(&mut self);
}

/// The ring's size for `RING_MS` at `rate`.
pub(crate) fn ring_size(rate: u32) -> usize {
    (rate as usize * RING_MS / 1000).max(1)
}

/// Pushes `pending[*sent..]` into `ring` while it has room; how many went in.
pub(crate) fn push_pending(ring: &mut Producer<f32>, pending: &[f32], sent: &mut usize) -> usize {
    let n = ring.slots().min(pending.len() - *sent);
    for &v in &pending[*sent..*sent + n] {
        // Room for `n` was checked above and only this thread pushes.
        let _ = ring.push(v);
    }
    *sent += n;
    n
}

/// The end: all audio was rendered (`rendered_all`), went into the ring and was played, `fed`
/// samples in all.
pub(crate) fn played_out(
    rendered_all: bool,
    pending: &[f32],
    sent: usize,
    signals: &PlaySignals,
    fed: u64,
) -> bool {
    rendered_all && sent == pending.len() && signals.played.load(Ordering::Relaxed) >= fed
}

/// Stops a feeder thread once: sets `stop`, runs `stop_output`, wakes the feeder and waits for
/// it. Called on the feeder itself (from its callback) it does not wait: the feeder ends when the
/// callback returns.
pub(crate) fn shut_down(
    stop: &AtomicBool,
    feeder: &mut Option<JoinHandle<()>>,
    stop_output: impl FnOnce(),
) {
    let Some(handle) = feeder.take() else {
        return;
    };
    stop.store(true, Ordering::Release);
    stop_output();
    handle.thread().unpark();
    if handle.thread().id() != thread::current().id() {
        let _ = handle.join();
    }
}

/// How a playback ended by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayEnd {
    /// The last sample was played.
    Finished,
    /// The output failed, or the file could not be read further.
    Failed(String),
}

struct Shared {
    /// The first sample played.
    from: u32,
    /// The sample after the last one played.
    to: u32,
    rate: u32,
    signals: Arc<PlaySignals>,
    stop: AtomicBool,
}

/// The position of one playback (`Player::position`), readable from any thread.
#[derive(Clone)]
pub struct Position(Arc<Shared>);

impl Position {
    /// The sample of the file playing now, at `SAMPLE_RATE`; `from..=to`.
    pub fn sample(&self) -> u32 {
        let played = self.0.signals.played.load(Ordering::Relaxed);
        let at = played * u64::from(SAMPLE_RATE) / u64::from(self.0.rate);
        (u64::from(self.0.from) + at).min(u64::from(self.0.to)) as u32
    }

    /// The sample after the last one that plays.
    pub fn end(&self) -> u32 {
        self.0.to
    }
}

/// A playback in progress. Dropping it stops it like `stop`.
pub struct Player {
    output: Box<dyn Output>,
    shared: Arc<Shared>,
    feeder: Option<JoinHandle<()>>,
}

impl Player {
    /// Plays the samples `from..` of `wav` (cut to what it holds) through `output`. `on_end`
    /// runs once on the feeder thread when the playback ends by itself, never after `stop`; it
    /// may drop the player.
    pub fn start(
        wav: &Path,
        from: u32,
        mut output: Box<dyn Output>,
        on_end: impl FnOnce(PlayEnd) + Send + 'static,
    ) -> Result<Self> {
        let to = wav::sample_count(wav)?;
        let format = output.format();
        if format.rate == 0 {
            return Err("the output has no sample rate".into());
        }
        let (producer, ring) = RingBuffer::new(ring_size(format.rate));
        let signals = Arc::new(PlaySignals::default());
        let shared = Arc::new(Shared {
            from: from.min(to),
            to,
            rate: format.rate,
            signals: signals.clone(),
            stop: AtomicBool::new(false),
        });
        output.start(ring, signals)?;
        let feeder = Feeder {
            wav: wav.to_path_buf(),
            at: from.min(to),
            ring: producer,
            resampler: Resampler::between(SAMPLE_RATE, 1, format.rate),
            pending: Vec::new(),
            sent: 0,
            fed: 0,
            read_all: false,
            shared: shared.clone(),
        };
        let spawned = thread::Builder::new()
            .name("toolcrab-dictation-player".into())
            .spawn(move || {
                if let Some(end) = feeder.run() {
                    on_end(end);
                }
            });
        match spawned {
            Ok(handle) => Ok(Self {
                output,
                shared,
                feeder: Some(handle),
            }),
            Err(e) => {
                output.stop();
                Err(e.into())
            }
        }
    }

    pub fn position(&self) -> Position {
        Position(self.shared.clone())
    }

    /// Stops the output and the feeder; `on_end` does not run after it.
    pub fn stop(self) {
        drop(self);
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        shut_down(&self.shared.stop, &mut self.feeder, || self.output.stop());
    }
}

struct Feeder {
    wav: PathBuf,
    /// The next sample of the file to read.
    at: u32,
    ring: Producer<f32>,
    resampler: Resampler,
    /// Resampled, not yet in the ring: `pending[sent..]`.
    pending: Vec<f32>,
    sent: usize,
    /// Samples put into the ring.
    fed: u64,
    read_all: bool,
    shared: Arc<Shared>,
}

impl Feeder {
    /// Feeds until the end or a stop; how it ended, `None` for a stop.
    fn run(mut self) -> Option<PlayEnd> {
        loop {
            if self.shared.stop.load(Ordering::Acquire) {
                return None;
            }
            if let Some(error) = self.shared.signals.take_error() {
                return Some(PlayEnd::Failed(error));
            }
            if let Err(error) = self.fill() {
                return Some(PlayEnd::Failed(format!(
                    "the recording cannot be read: {error}"
                )));
            }
            if played_out(
                self.read_all,
                &self.pending,
                self.sent,
                &self.shared.signals,
                self.fed,
            ) {
                return Some(PlayEnd::Finished);
            }
            thread::park_timeout(TICK);
        }
    }

    /// Moves audio into the ring while it has room.
    fn fill(&mut self) -> io::Result<()> {
        while self.ring.slots() > 0 {
            if self.sent == self.pending.len() {
                if self.read_all {
                    return Ok(());
                }
                self.pending.clear();
                self.sent = 0;
                let to = self.at.saturating_add(BLOCK).min(self.shared.to);
                let block = if self.at < to {
                    wav::read_range(&self.wav, self.at, to)?
                } else {
                    Vec::new()
                };
                if block.is_empty() {
                    self.resampler.finish(&mut self.pending);
                    self.read_all = true;
                } else {
                    self.at += block.len() as u32;
                    self.resampler.push(&block, &mut self.pending);
                }
                continue;
            }
            self.fed += push_pending(&mut self.ring, &self.pending, &mut self.sent) as u64;
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::mpsc;
    use std::time::Instant;

    use super::*;
    use crate::wav::WavSink;
    use crate::wav::tests::TempDir;

    /// An output at `rate` whose ring the test drains by hand.
    #[derive(Clone)]
    pub(crate) struct FakeOutput {
        rate: u32,
        ring: Arc<Mutex<Option<Consumer<f32>>>>,
        signals: Arc<Mutex<Option<Arc<PlaySignals>>>>,
        /// Every sample taken, in order.
        pub(crate) heard: Arc<Mutex<Vec<f32>>>,
        /// `start` fails with this text while it is set.
        refusal: Arc<Mutex<Option<String>>>,
    }

    impl FakeOutput {
        pub(crate) fn new(rate: u32) -> Self {
            Self {
                rate,
                ring: Arc::default(),
                signals: Arc::default(),
                heard: Arc::default(),
                refusal: Arc::default(),
            }
        }

        /// Takes up to `n` samples, waiting for the feeder; fewer only at the end.
        pub(crate) fn drain(&self, n: usize) -> usize {
            self.pump(n, Duration::from_secs(5), 50)
        }

        /// Takes exactly `n` samples however long the feeder needs; panics after 30 s, as a guard
        /// against a hang.
        pub(crate) fn take(&self, n: usize) {
            let taken = self.pump(n, Duration::from_secs(30), u32::MAX);
            assert_eq!(taken, n, "the feeder gave {taken} of {n} samples in 30 s");
        }

        /// Takes what the ring holds now, up to `n`.
        pub(crate) fn take_ready(&self, n: usize) -> usize {
            self.pump(n, Duration::ZERO, 1)
        }

        /// Takes up to `n` samples until `limit` passes or `idle_polls` 2 ms polls in a row
        /// find the ring empty.
        fn pump(&self, n: usize, limit: Duration, idle_polls: u32) -> usize {
            let deadline = Instant::now() + limit;
            let mut taken = 0;
            let mut idle = 0;
            loop {
                let got = {
                    let mut ring = self.ring.lock().unwrap();
                    let Some(ring) = ring.as_mut() else {
                        return taken;
                    };
                    let mut heard = self.heard.lock().unwrap();
                    let mut got = 0;
                    while taken + got < n {
                        let Ok(v) = ring.pop() else { break };
                        heard.push(v);
                        got += 1;
                    }
                    got
                };
                if let Some(signals) = self.signals.lock().unwrap().as_ref() {
                    signals.played.fetch_add(got as u64, Ordering::Relaxed);
                }
                taken += got;
                idle = if got == 0 { idle + 1 } else { 0 };
                if taken >= n || idle >= idle_polls || Instant::now() >= deadline {
                    return taken;
                }
                if got == 0 {
                    thread::sleep(Duration::from_millis(2));
                }
            }
        }

        /// Makes every later `start` fail with `why`.
        pub(crate) fn refuse_start(&self, why: &str) {
            *self.refusal.lock().unwrap() = Some(why.into());
        }

        pub(crate) fn fail(&self, why: &str) {
            if let Some(signals) = self.signals.lock().unwrap().as_ref() {
                signals.fail(why.into());
            }
        }

        pub(crate) fn raise(&self, kind: cpal::ErrorKind) {
            if let Some(signals) = self.signals.lock().unwrap().as_ref() {
                signals.device_error(&cpal::Error::new(kind));
            }
        }

        pub(crate) fn running(&self) -> bool {
            self.ring.lock().unwrap().is_some()
        }
    }

    impl Output for FakeOutput {
        fn format(&self) -> Format {
            Format {
                rate: self.rate,
                channels: 2,
            }
        }

        fn start(&mut self, ring: Consumer<f32>, signals: Arc<PlaySignals>) -> Result<()> {
            if let Some(why) = self.refusal.lock().unwrap().clone() {
                return Err(why.into());
            }
            *self.ring.lock().unwrap() = Some(ring);
            *self.signals.lock().unwrap() = Some(signals);
            Ok(())
        }

        fn stop(&mut self) {
            *self.ring.lock().unwrap() = None;
        }
    }

    fn write(dir: &TempDir, samples: &[f32]) -> PathBuf {
        let path = dir.file("audio.wav");
        let mut sink = WavSink::create(&path).unwrap();
        sink.write(samples).unwrap();
        sink.finish().unwrap();
        path
    }

    /// 16-bit exact: sample `i` is `i % 100` steps of 1/32768.
    fn steps(n: usize) -> Vec<f32> {
        (0..n).map(|i| (i % 100) as f32 / 32768.0).collect()
    }

    fn start(path: &Path, from: u32, output: &FakeOutput) -> (Player, mpsc::Receiver<PlayEnd>) {
        let (tx, rx) = mpsc::channel();
        let player = Player::start(path, from, Box::new(output.clone()), move |end| {
            let _ = tx.send(end);
        })
        .unwrap();
        (player, rx)
    }

    #[test]
    fn the_whole_file_plays_at_its_own_rate_and_ends_once() {
        let dir = TempDir::new("play-whole");
        let samples = steps(SAMPLE_RATE as usize);
        let path = write(&dir, &samples);
        let output = FakeOutput::new(SAMPLE_RATE);
        let (player, ends) = start(&path, 0, &output);
        let position = player.position();
        assert_eq!((position.sample(), position.end()), (0, SAMPLE_RATE));
        assert_eq!(output.drain(4_000), 4_000);
        assert_eq!(position.sample(), 4_000);
        assert_eq!(output.drain(usize::MAX), 12_000, "the rest, then nothing");
        assert_eq!(
            ends.recv_timeout(Duration::from_secs(5)),
            Ok(PlayEnd::Finished)
        );
        assert_eq!(position.sample(), SAMPLE_RATE);
        assert_eq!(
            *output.heard.lock().unwrap(),
            samples,
            "every sample, in order"
        );
        player.stop();
        assert!(ends.try_recv().is_err(), "once");
        assert!(!output.running());
    }

    #[test]
    fn another_device_rate_is_resampled_and_the_position_stays_on_the_files_timeline() {
        let dir = TempDir::new("play-rates");
        let path = write(&dir, &vec![0.25; SAMPLE_RATE as usize / 2]);
        for rate in [48_000u32, 44_100, 8_000] {
            let output = FakeOutput::new(rate);
            let (player, ends) = start(&path, 0, &output);
            let quarter = rate as usize / 4;
            assert_eq!(output.drain(quarter), quarter);
            let at = player.position().sample();
            assert!((3_999..=4_000).contains(&at), "{rate}: {at}");
            let rest = output.drain(usize::MAX);
            let exact = rate as f64 / 2.0;
            assert!(
                ((quarter + rest) as f64 - exact).abs() <= 1.0,
                "{rate}: {}",
                quarter + rest
            );
            assert_eq!(
                ends.recv_timeout(Duration::from_secs(5)),
                Ok(PlayEnd::Finished)
            );
            assert!(
                output
                    .heard
                    .lock()
                    .unwrap()
                    .iter()
                    .all(|v| (v - 0.25).abs() < 1e-4)
            );
            player.stop();
        }
    }

    #[test]
    fn a_start_inside_the_file_plays_its_rest_and_one_at_or_past_the_end_ends_at_once() {
        let dir = TempDir::new("play-from");
        let samples = steps(8_000);
        let path = write(&dir, &samples);
        let output = FakeOutput::new(SAMPLE_RATE);
        let (player, ends) = start(&path, 7_000, &output);
        assert_eq!(player.position().sample(), 7_000);
        assert_eq!(output.drain(usize::MAX), 1_000);
        assert_eq!(*output.heard.lock().unwrap(), samples[7_000..]);
        assert_eq!(
            ends.recv_timeout(Duration::from_secs(5)),
            Ok(PlayEnd::Finished)
        );
        player.stop();
        for from in [8_000, 9_000, u32::MAX] {
            let output = FakeOutput::new(SAMPLE_RATE);
            let (player, ends) = start(&path, from, &output);
            assert_eq!(player.position().sample(), 8_000, "{from}");
            assert_eq!(
                ends.recv_timeout(Duration::from_secs(5)),
                Ok(PlayEnd::Finished)
            );
            assert_eq!(output.drain(10), 0);
        }
    }

    #[test]
    fn a_device_error_ends_the_playback_with_its_text() {
        let dir = TempDir::new("play-error");
        let path = write(&dir, &steps(SAMPLE_RATE as usize));
        let output = FakeOutput::new(SAMPLE_RATE);
        let (player, ends) = start(&path, 0, &output);
        output.drain(100);
        output.fail("device unplugged");
        assert_eq!(
            ends.recv_timeout(Duration::from_secs(5)),
            Ok(PlayEnd::Failed("device unplugged".into()))
        );
        assert_eq!(player.position().sample(), 100);
        drop(player);
        assert!(!output.running(), "dropping stops the output");
    }

    #[test]
    fn glitches_do_not_end_the_playback_and_a_fatal_error_after_them_does() {
        let dir = TempDir::new("play-xrun");
        let samples = steps(8_000);
        let path = write(&dir, &samples);
        let output = FakeOutput::new(SAMPLE_RATE);
        let (player, ends) = start(&path, 0, &output);
        output.drain(100);
        for kind in [
            cpal::ErrorKind::Xrun,
            cpal::ErrorKind::Xrun,
            cpal::ErrorKind::DeviceChanged,
            cpal::ErrorKind::RealtimeDenied,
        ] {
            output.raise(kind);
        }
        assert_eq!(output.drain(usize::MAX), 7_900, "plays on to the end");
        assert_eq!(
            ends.recv_timeout(Duration::from_secs(5)),
            Ok(PlayEnd::Finished)
        );
        assert_eq!(*output.heard.lock().unwrap(), samples);
        player.stop();

        let output = FakeOutput::new(SAMPLE_RATE);
        let (player, ends) = start(&path, 0, &output);
        output.drain(100);
        output.raise(cpal::ErrorKind::Xrun);
        output.raise(cpal::ErrorKind::StreamInvalidated);
        assert_eq!(
            ends.recv_timeout(Duration::from_secs(5)),
            Ok(PlayEnd::Failed(
                cpal::ErrorKind::StreamInvalidated.to_string()
            ))
        );
        drop(player);
    }

    #[test]
    fn a_stop_ends_it_without_on_end_and_a_missing_file_does_not_start() {
        let dir = TempDir::new("play-stop");
        let path = write(&dir, &steps(SAMPLE_RATE as usize));
        let output = FakeOutput::new(SAMPLE_RATE);
        let (player, ends) = start(&path, 0, &output);
        output.drain(10);
        player.stop();
        assert!(!output.running());
        assert!(ends.recv_timeout(Duration::from_millis(50)).is_err());
        let missing = Player::start(
            &dir.file("gone.wav"),
            0,
            Box::new(FakeOutput::new(SAMPLE_RATE)),
            |_| {},
        );
        assert!(missing.is_err());
    }

    #[test]
    fn dropping_the_player_inside_on_end_stops_it_without_waiting_for_itself() {
        let dir = TempDir::new("play-drop-in-end");
        let path = write(&dir, &steps(100));
        let output = FakeOutput::new(SAMPLE_RATE);
        let slot: Arc<Mutex<Option<Player>>> = Arc::default();
        let in_end = slot.clone();
        let (tx, ends) = mpsc::channel();
        let player = Player::start(&path, 0, Box::new(output.clone()), move |end| {
            drop(in_end.lock().unwrap().take());
            let _ = tx.send(end);
        })
        .unwrap();
        *slot.lock().unwrap() = Some(player);
        output.take(100);
        assert_eq!(
            ends.recv_timeout(Duration::from_secs(30)),
            Ok(PlayEnd::Finished),
            "a panic in on_end drops the sender first"
        );
        assert!(slot.lock().unwrap().is_none());
        assert!(!output.running());
    }

    #[test]
    fn an_empty_file_ends_at_once() {
        let dir = TempDir::new("play-empty");
        let path = write(&dir, &[]);
        let output = FakeOutput::new(48_000);
        let (player, ends) = start(&path, 0, &output);
        assert_eq!(
            ends.recv_timeout(Duration::from_secs(5)),
            Ok(PlayEnd::Finished)
        );
        assert_eq!(
            (player.position().sample(), player.position().end()),
            (0, 0)
        );
    }
}
