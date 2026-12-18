//! The app's cue sounds: short sounds shipped in the binary (`cues/*.wav`, 24 kHz mono 16-bit)
//! that need no model. A cue is not a voice: it never takes the arbiter's floor and never stops
//! the voice that has it, so "accepted" can sound right before a reading and "error" right after
//! one failed. It does not start while a dictation records and stops within a tick of one
//! starting, as the microphone would take it in.
//!
//! Each cue plays on its own output and its own thread to its end, then stops the output; two
//! cues at once overlap and the system mixes them (each starts and ends at 0, so neither clicks).

use std::error::Error;
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rtrb::RingBuffer;

use crate::arbiter::{Arbiter, Refused};
use crate::playback::{Output, PlaySignals, TICK, played_out, push_pending, ring_size};
use crate::resample::Resampler;
use crate::wav::{self, i16_to_f32};

/// The sample rate of every cue file.
pub const CUE_RATE: u32 = 24_000;

/// How long past its own length a cue may run before its output is stopped all the same.
pub const CUE_MARGIN: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cue {
    /// A request was taken, such as a reading about to start.
    Accepted,
    /// There is nothing to read.
    NothingToRead,
    /// Something failed, such as a reading that could not start.
    Error,
    /// A download finished.
    DownloadFinished,
    /// A text was read only up to a limit: the rest is not read. Three quick falling notes, higher
    /// than `NothingToRead` and `Error`.
    Cut,
}

impl Cue {
    pub const ALL: [Cue; 5] = [
        Cue::Accepted,
        Cue::NothingToRead,
        Cue::Error,
        Cue::DownloadFinished,
        Cue::Cut,
    ];

    /// The cue's mono samples at [`CUE_RATE`], decoded from the embedded file on the first call.
    pub fn samples(self) -> &'static [i16] {
        static DECODED: OnceLock<[Vec<i16>; Cue::ALL.len()]> = OnceLock::new();
        &DECODED.get_or_init(|| {
            Cue::ALL.map(|cue| {
                wav::decode(cue.file(), CUE_RATE).expect("an embedded cue is a 24 kHz mono wav")
            })
        })[self as usize]
    }

    fn file(self) -> &'static [u8] {
        match self {
            Cue::Accepted => include_bytes!("../cues/accepted.wav"),
            Cue::NothingToRead => include_bytes!("../cues/nothing.wav"),
            Cue::Error => include_bytes!("../cues/error.wav"),
            Cue::DownloadFinished => include_bytes!("../cues/done.wav"),
            Cue::Cut => include_bytes!("../cues/cut.wav"),
        }
    }
}

/// A cue that plays. Dropping this does not stop it: the cue plays to its end all the same.
pub struct CuePlaying(JoinHandle<()>);

impl CuePlaying {
    /// The cue was played out (or cut short) and its output stopped.
    pub fn ended(&self) -> bool {
        self.0.is_finished()
    }
}

/// Plays `cue` on `output` at the output's rate and returns at once; the output is stopped when
/// the cue ends, when the output fails, when a recording starts meanwhile, or [`CUE_MARGIN`]
/// past the cue's length. Refused while a recording is on (`output` is not started); `Failed`
/// when the output cannot start.
pub fn play_cue(
    arbiter: &Arbiter,
    output: Box<dyn Output>,
    cue: Cue,
) -> Result<CuePlaying, Refused<Box<dyn Error + Send + Sync>>> {
    play_within(arbiter, output, cue, CUE_MARGIN)
}

fn play_within(
    arbiter: &Arbiter,
    output: Box<dyn Output>,
    cue: Cue,
    margin: Duration,
) -> Result<CuePlaying, Refused<Box<dyn Error + Send + Sync>>> {
    if arbiter.recording() {
        return Err(Refused::Recording);
    }
    let rate = output.format().rate;
    if rate == 0 {
        return Err(Refused::Failed("the output has no sample rate".into()));
    }
    let input: Vec<f32> = cue.samples().iter().map(|&v| i16_to_f32(v)).collect();
    let mut pending = Vec::new();
    let mut resampler = Resampler::between(CUE_RATE, 1, rate);
    resampler.push(&input, &mut pending);
    resampler.finish(&mut pending);
    let deadline =
        Instant::now() + Duration::from_secs_f64(pending.len() as f64 / f64::from(rate)) + margin;
    let (mut ring, consumer) = RingBuffer::new(ring_size(rate));
    let signals = Arc::new(PlaySignals::default());
    let mut output = Stopping(output);
    output
        .0
        .start(consumer, signals.clone())
        .map_err(Refused::Failed)?;
    let arbiter = arbiter.clone();
    thread::Builder::new()
        .name("toolcrab-cue".into())
        .spawn(move || {
            let _output = output;
            let (mut sent, mut fed) = (0, 0u64);
            while !arbiter.recording()
                && signals.take_error().is_none()
                && Instant::now() < deadline
            {
                fed += push_pending(&mut ring, &pending, &mut sent) as u64;
                if played_out(true, &pending, sent, &signals, fed) {
                    break;
                }
                thread::park_timeout(TICK);
            }
        })
        .map(CuePlaying)
        .map_err(|e| Refused::Failed(e.into()))
}

/// Stops the output when dropped: at the cue's end, on a failed thread start or a panic.
struct Stopping(Box<dyn Output>);

impl Drop for Stopping {
    fn drop(&mut self) {
        self.0.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arbiter::Voice;
    use crate::playback::tests::FakeOutput;

    fn play(arbiter: &Arbiter, output: &FakeOutput, cue: Cue) -> CuePlaying {
        play_cue(arbiter, Box::new(output.clone()), cue).unwrap()
    }

    /// Waits until the output was stopped; panics after 5 s, as a guard against a hang.
    fn stopped(output: &FakeOutput) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while output.running() {
            assert!(Instant::now() < deadline, "the output was not stopped");
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// Waits until the cue ended; panics after 5 s, as a guard against a hang.
    fn ended(cue: &CuePlaying) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !cue.ended() {
            assert!(Instant::now() < deadline, "the cue did not end");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn heard(output: &FakeOutput) -> Vec<f32> {
        output.heard.lock().unwrap().clone()
    }

    fn as_f32(cue: Cue) -> Vec<f32> {
        cue.samples().iter().map(|&v| i16_to_f32(v)).collect()
    }

    #[test]
    fn each_cue_indexes_its_own_slot() {
        for (i, cue) in Cue::ALL.into_iter().enumerate() {
            assert_eq!(cue as usize, i, "{cue:?}");
        }
    }

    #[test]
    fn each_cue_decodes_to_its_length_at_24_khz_starts_and_ends_silent_and_stays_quiet() {
        let lengths = [2_400, 5_760, 7_920, 12_960, 5_520];
        for (cue, len) in Cue::ALL.into_iter().zip(lengths) {
            let s = cue.samples();
            assert_eq!(s.len(), len, "{cue:?}: {} ms", len * 1000 / 24_000);
            let peak = s.iter().map(|v| v.unsigned_abs()).max().unwrap();
            assert!((2_000..=4_000).contains(&peak), "{cue:?}: peak {peak}");
            assert_eq!((s[0], s[len - 1]), (0, 0), "{cue:?}: no click at the edges");
            let ms = (CUE_RATE / 1000) as usize;
            let step = |d: &[i16]| d.windows(2).map(|w| w[0].abs_diff(w[1])).max().unwrap();
            assert!(
                step(&s[..ms]) <= 100 && step(&s[len - ms..]) <= 100,
                "{cue:?}: the first and last 1 ms ramp, no step above 0.3 % of full scale"
            );
            assert!(std::ptr::eq(s, cue.samples()), "{cue:?}: decoded once");
        }
        for (i, a) in Cue::ALL.iter().enumerate() {
            for b in &Cue::ALL[i + 1..] {
                assert_ne!(a.samples(), b.samples(), "{a:?} and {b:?}");
            }
        }
    }

    #[test]
    fn a_cue_plays_every_sample_once_then_stops_its_output() {
        let arbiter = Arbiter::default();
        let output = FakeOutput::new(CUE_RATE);
        let cue = play(&arbiter, &output, Cue::Error);
        assert_eq!(output.drain(usize::MAX), 7_920);
        ended(&cue);
        assert!(!output.running());
        assert_eq!(heard(&output), as_f32(Cue::Error));
    }

    #[test]
    fn a_48_khz_output_hears_the_cue_at_its_length_and_level() {
        let arbiter = Arbiter::default();
        let output = FakeOutput::new(48_000);
        let cue = play(&arbiter, &output, Cue::DownloadFinished);
        assert_eq!(output.drain(usize::MAX), 25_920, "540 ms at 48 kHz");
        ended(&cue);
        assert!(!output.running());
        let heard = heard(&output);
        let source = as_f32(Cue::DownloadFinished);
        let peak = |d: &[f32]| d.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!((peak(&heard) - peak(&source)).abs() < 1e-6);
        assert_eq!(heard[0], 0.0);
        for (i, &v) in source.iter().enumerate() {
            assert_eq!(heard[2 * i], v, "every second sample is a source sample");
        }
    }

    #[test]
    fn dropping_the_handle_mid_cue_plays_it_to_the_end() {
        let arbiter = Arbiter::default();
        let output = FakeOutput::new(CUE_RATE);
        let cue = play(&arbiter, &output, Cue::DownloadFinished);
        output.take(1_000);
        drop(cue);
        assert_eq!(output.drain(usize::MAX), 11_960);
        stopped(&output);
        assert_eq!(heard(&output), as_f32(Cue::DownloadFinished));
    }

    #[test]
    fn two_cues_at_once_overlap_and_both_play_out() {
        let arbiter = Arbiter::default();
        let (first, second) = (FakeOutput::new(CUE_RATE), FakeOutput::new(CUE_RATE));
        let a = play(&arbiter, &first, Cue::DownloadFinished);
        first.take(1_000);
        let b = play(&arbiter, &second, Cue::Accepted);
        assert_eq!(second.drain(usize::MAX), 2_400);
        assert_eq!(first.drain(usize::MAX), 11_960);
        ended(&a);
        ended(&b);
        assert!(!first.running() && !second.running());
        assert_eq!(heard(&first), as_f32(Cue::DownloadFinished));
        assert_eq!(heard(&second), as_f32(Cue::Accepted));
    }

    #[test]
    fn a_cue_neither_takes_nor_stops_the_voice_that_has_the_floor() {
        let arbiter = Arbiter::default();
        let floor = arbiter
            .take(Voice::ReadAloud, || Ok::<_, ()>("reading"))
            .unwrap();
        let output = FakeOutput::new(CUE_RATE);
        let cue = play(&arbiter, &output, Cue::Accepted);
        assert_eq!(output.drain(usize::MAX), 2_400);
        ended(&cue);
        assert!(floor.is_on());
        assert_eq!(arbiter.sounding(), Some(Voice::ReadAloud));
    }

    #[test]
    fn while_a_recording_is_on_a_cue_is_refused_and_its_output_never_starts() {
        let arbiter = Arbiter::default();
        let recording = arbiter.record();
        let output = FakeOutput::new(CUE_RATE);
        let refused = play_cue(&arbiter, Box::new(output.clone()), Cue::Error);
        assert!(matches!(refused, Err(Refused::Recording)));
        assert!(!output.running());
        assert_eq!(output.drain(10), 0);
        drop(recording);
        let cue = play(&arbiter, &output, Cue::Accepted);
        assert_eq!(output.drain(usize::MAX), 2_400, "plays once it ended");
        ended(&cue);
    }

    #[test]
    fn a_recording_that_starts_mid_cue_stops_it() {
        let arbiter = Arbiter::default();
        let output = FakeOutput::new(CUE_RATE);
        let cue = play(&arbiter, &output, Cue::DownloadFinished);
        output.take(1_000);
        let _recording = arbiter.record();
        ended(&cue);
        assert!(!output.running());
        assert_eq!(output.drain(usize::MAX), 0);
        assert_eq!(heard(&output).len(), 1_000, "nothing after the stop");
    }

    #[test]
    fn an_output_that_fails_gives_an_error_and_is_left_stopped() {
        let arbiter = Arbiter::default();
        let output = FakeOutput::new(CUE_RATE);
        output.refuse_start("busy");
        match play_cue(&arbiter, Box::new(output.clone()), Cue::Error) {
            Err(Refused::Failed(e)) => assert_eq!(e.to_string(), "busy"),
            _ => panic!("not refused"),
        }
        assert!(!output.running());
        let no_rate = play_cue(&arbiter, Box::new(FakeOutput::new(0)), Cue::Error);
        assert!(matches!(no_rate, Err(Refused::Failed(_))));

        let output = FakeOutput::new(CUE_RATE);
        let cue = play(&arbiter, &output, Cue::DownloadFinished);
        output.take(100);
        output.fail("device unplugged");
        ended(&cue);
        assert!(!output.running(), "a device error mid-cue stops it");
    }

    #[test]
    fn an_output_that_never_plays_is_stopped_past_the_cue_length_and_margin() {
        let arbiter = Arbiter::default();
        let output = FakeOutput::new(CUE_RATE);
        let started = Instant::now();
        let cue = play_within(
            &arbiter,
            Box::new(output.clone()),
            Cue::Accepted,
            Duration::from_millis(50),
        )
        .unwrap();
        ended(&cue);
        assert!(
            started.elapsed() >= Duration::from_millis(150),
            "100 ms cue + 50 ms"
        );
        assert!(!output.running());
        assert!(heard(&output).is_empty());
    }
}
