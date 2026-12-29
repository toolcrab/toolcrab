//! Plays synthesized speech while it is still being made: units of mono 16-bit PCM arrive over
//! time ([`Clip`]: samples, where its sentences start, whether it ends a paragraph), and the
//! stream ends only when the caller says so.
//!
//! Each unit is trimmed of silence (a drift below hearing counts as silence) at both ends and of a
//! click or a breath at either end of its speech, its long silences inside shortened, faded in and
//! out over 8 ms and levelled to one loudness; then it is time-stretched to the speed (pitch kept,
//! `wsola`; at 1x it is copied as it is) and followed by a pause of exact length, divided by the
//! speed.

use std::collections::VecDeque;
use std::num::{NonZeroU16, NonZeroU32};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rtrb::{Producer, RingBuffer};
use wsola::TimeStretch;

use crate::arbiter::{Arbiter, Era, Floor, Refused, Voice};
use crate::engine::Result;
use crate::playback::{
    Output, PlayEnd, PlaySignals, TICK, played_out, push_pending, ring_size, shut_down,
};
use crate::resample::Resampler;
use crate::wav::{I16_FULL_SCALE, i16_to_f32};

/// Slowest and fastest speed; [`SpeechPlayer::set_speed`] clamps to them.
pub const MIN_SPEED: f32 = 0.5;
pub const MAX_SPEED: f32 = 2.0;
/// The feeder's wait while paused, instead of [`TICK`]: every change it must act on wakes it at
/// once; an output error, which does not, is reported within this time.
const PAUSED_TICK: Duration = Duration::from_secs(1);

/// The silence trim looks at windows this long; which windows are speech is told by
/// [`speech_windows`] ([`TRIM_LEVEL`], [`HIGH_PASS_HZ`]). It keeps [`KEEP_BEFORE_MS`] before the
/// first speech window and [`KEEP_AFTER_MS`] after the last.
const TRIM_WINDOW_MS: u32 = 10;
const TRIM_LEVEL: f32 = 0.02;
const KEEP_BEFORE_MS: u32 = 30;
const KEEP_AFTER_MS: u32 = 60;
/// A run of speech windows at an end at most `BURST_MS` long, at least [`GAP_MS`] of silence away
/// from more speech, is a click of the model, not speech: the trim drops it.
const BURST_MS: u32 = 50;
const GAP_MS: u32 = 150;
/// Such a run at most `BREATH_MS` long whose RMS is under [`BREATH_RMS`] of the speech windows' RMS
/// is a breath the model adds: the trim drops it, and the silence it would keep with it.
const BREATH_MS: u32 = 500;
const BREATH_RMS: f32 = 0.45;
/// Corner of the high-pass the trim also looks through: some voices carry a drift of a few
/// hertz, as loud as soft speech, that would otherwise pass for speech.
const HIGH_PASS_HZ: f32 = 40.0;
/// A silence inside a unit longer than this is cut to it, half kept at each side: the model
/// fills a generous time budget with such pauses. Above the longest natural pause measured
/// (640 ms) and above the paragraph pause.
const MAX_INNER_SILENCE_MS: u32 = 800;
const FADE_MS: u32 = 8;
/// Loudness: the RMS of a unit goes to 2600 of 16-bit full scale unless that would lift its peak
/// above 30000 (so it never clips) or the gain above [`MAX_GAIN`] (a near-silent unit stays quiet).
const TARGET_RMS: f32 = 2600.0 / I16_FULL_SCALE;
const PEAK_LIMIT: f32 = 30000.0 / I16_FULL_SCALE;
const MAX_GAIN: f32 = 10.0;
/// Silence pushed after a unit before the stretcher drains: its 30 ms frame plus its 12 ms
/// search, so the unit's last input reaches the output.
const PAD_MS: u32 = 42;
/// Audio rendered at a time.
const BLOCK_MS: u32 = 20;
/// Stretcher hops pulled at a time: a block at the slowest speed makes fewer than 3.
const PULL_HOPS: usize = 4;
/// "Previous sentence" this soon after a sentence started (as heard) goes to the one before.
const PREVIOUS_GRACE_MS: u32 = 1000;

/// One synthesized unit.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Clip {
    /// Mono PCM at the player's rate.
    pub samples: Vec<i16>,
    /// Where each sentence after the first starts, in samples of `samples`; sentence 0 starts at
    /// 0. Any order: sentence `i + 1` starts at the `i`-th smallest; a value past the end is the
    /// end. The unit has `sentences.len() + 1` sentences, some possibly empty.
    pub sentences: Vec<u32>,
    /// The last unit of its paragraph: the paragraph pause follows it.
    pub paragraph_end: bool,
}

/// The pause after a unit, in seconds at 1x; the player divides it by the speed. A negative or
/// non-finite value is no pause.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pauses {
    pub unit: f64,
    pub paragraph: f64,
}

impl Default for Pauses {
    fn default() -> Self {
        Self {
            unit: 0.30,
            paragraph: 0.55,
        }
    }
}

/// A sentence of the stream: `unit` counts the clips pushed, from 0; `sentence` within it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Sentence {
    pub unit: usize,
    pub sentence: usize,
}

/// Where the playback is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub sentence: Sentence,
    /// The sample of the unit playing now, on its timeline after the trim; its length during
    /// the pause after it.
    pub sample: u32,
}

/// What the player reports, on its feeder thread.
#[derive(Debug, Clone, PartialEq)]
pub enum SpeechEvent {
    /// The playback is now in this sentence: it crossed into it (each sentence crossed is
    /// reported, in order) or jumped to it.
    Sentence(Sentence),
    /// `true`: every unit given was played, the pause after the last one too, and no
    /// [`SpeechPlayer::end`] came: silence plays until the next unit. `false`: that is over, as
    /// sound plays again, the player paused or was cleared. Told on each change, never `true` while
    /// paused or before a unit came.
    Waiting(bool),
    /// The playback ended by itself, once: everything up to [`SpeechPlayer::end`] was played, or
    /// the output failed. Nothing is reported after it.
    End(PlayEnd),
}

/// A speech playback. Dropping it stops it like [`SpeechPlayer::stop`].
pub struct SpeechPlayer {
    inner: Arc<Mutex<Inner>>,
    /// The speech's sample rate, as given to [`SpeechPlayer::start`].
    rate: u32,
    stop: Arc<AtomicBool>,
    feeder: Option<JoinHandle<()>>,
}

impl SpeechPlayer {
    /// Starts an empty stream of `rate` Hz audio on `output`; until a clip comes it plays silence.
    /// `speed` as [`SpeechPlayer::set_speed`]; a non-finite speed is 1x. `on_event` runs on the
    /// feeder thread, never after [`SpeechPlayer::stop`] returns; it may drop or stop the player.
    pub fn start(
        mut output: Box<dyn Output>,
        rate: u32,
        speed: f32,
        pauses: Pauses,
        mut on_event: impl FnMut(SpeechEvent) + Send + 'static,
    ) -> Result<Self> {
        let (Some(nz_rate), out_rate) = (NonZeroU32::new(rate), output.format().rate) else {
            return Err("the speech has no sample rate".into());
        };
        if out_rate == 0 {
            return Err("the output has no sample rate".into());
        }
        let mut stretch =
            TimeStretch::with_config(nz_rate, NonZeroU16::MIN, wsola::Config::default())?;
        let speed = clamp_speed(speed).unwrap_or(1.0);
        stretch.set_tempo(speed);
        let hop = stretch.min_output_buff_size();
        let signals = Arc::new(PlaySignals::default());
        let (ring, consumer) = RingBuffer::new(ring_size(out_rate));
        output.start(consumer, signals.clone())?;
        let inner = Arc::new(Mutex::new(Inner {
            rate,
            units: Vec::new(),
            ended: false,
            speed,
            pauses,
            paused: false,
            done: false,
            cursor: Pos::START,
            mode: Mode::Idle,
            stretch,
            pull: vec![0.0; hop * PULL_HOPS],
            hop,
            ramp: 0,
            output,
            out_rate,
            signals,
            ring,
            resampler: Resampler::between(rate, 1, out_rate),
            block: Vec::new(),
            pending: Vec::new(),
            sent: 0,
            made: 0,
            segments: VecDeque::new(),
            reported: None,
            waiting: false,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (state, stopped) = (inner.clone(), stop.clone());
        let spawned = thread::Builder::new()
            .name("toolcrab-speech-player".into())
            .spawn(move || {
                let mut events = Vec::new();
                while !stopped.load(Ordering::Acquire) {
                    let (over, paused) = {
                        let mut inner = lock(&state);
                        (inner.tick(&mut events), inner.paused)
                    };
                    events
                        .drain(..)
                        .take_while(|_| !stopped.load(Ordering::Acquire))
                        .for_each(&mut on_event);
                    if over {
                        return;
                    }
                    thread::park_timeout(if paused { PAUSED_TICK } else { TICK });
                }
            });
        match spawned {
            Ok(handle) => Ok(Self {
                inner,
                rate,
                stop,
                feeder: Some(handle),
            }),
            Err(e) => {
                lock(&inner).output.stop();
                Err(e.into())
            }
        }
    }

    /// Adds the next unit. A clip after [`SpeechPlayer::end`] is ignored.
    pub fn push(&self, clip: Clip) {
        let unit = Unit::new(clip, self.rate);
        let mut inner = lock(&self.inner);
        if !inner.ended {
            inner.units.push(unit);
        }
        drop(inner);
        self.wake();
    }

    /// No unit follows: the playback ends after the last one and its pause.
    pub fn end(&self) {
        lock(&self.inner).ended = true;
        self.wake();
    }

    /// Stops the sound at once and keeps the place to the sample.
    pub fn pause(&self) {
        let mut inner = lock(&self.inner);
        if inner.paused || inner.done {
            return;
        }
        let here = inner.halt();
        inner.flush(here);
        inner.paused = true;
    }

    /// Plays on from the place of the pause; inside a unit's sound it fades in over 8 ms. An
    /// error when the output cannot start again; the player stays paused.
    pub fn resume(&self) -> Result<()> {
        let mut inner = lock(&self.inner);
        if !inner.paused || inner.done {
            return Ok(());
        }
        inner.restart()?;
        inner.paused = false;
        drop(inner);
        self.wake();
        Ok(())
    }

    pub fn is_paused(&self) -> bool {
        lock(&self.inner).paused
    }

    /// Sets the speed: 1.0 plays the units as they are, 2.0 twice as fast at the same pitch;
    /// clamped to [`MIN_SPEED`]..=[`MAX_SPEED`], a non-finite value is ignored. Heard within about
    /// 300 ms; the pauses still to come follow the new speed.
    pub fn set_speed(&self, speed: f32) {
        let Some(speed) = clamp_speed(speed) else {
            return;
        };
        let mut inner = lock(&self.inner);
        inner.speed = speed;
        inner.stretch.set_tempo(speed);
    }

    /// Sets the pauses; the pauses still to come follow them.
    pub fn set_pauses(&self, pauses: Pauses) {
        lock(&self.inner).pauses = pauses;
    }

    /// Jumps to the start of the current sentence, or to the one before it when the current one
    /// started less than [`PREVIOUS_GRACE_MS`] ago (as heard). Paused stays paused. When the output
    /// cannot start again, the playback ends with [`SpeechEvent::End`] of [`PlayEnd::Failed`].
    pub fn previous_sentence(&self) {
        self.move_to(|inner| {
            let here = inner.halt();
            Some(inner.previous_of(here))
        });
    }

    /// Jumps to the start of the current sentence, however long it has played; in the pause
    /// after a unit, to its last sentence. Paused stays paused; a failed output as
    /// [`SpeechPlayer::previous_sentence`].
    pub fn restart_sentence(&self) {
        self.move_to(|inner| {
            let here = inner.halt();
            Some(
                inner
                    .place_of(here)
                    .map_or(Pos::START, |place| inner.start_of(place.sentence)),
            )
        });
    }

    /// Jumps to the start of unit `unit` and reports it, even when it plays already, never the
    /// units passed; nothing happens when it has not arrived. Paused stays paused; a failed
    /// output as [`SpeechPlayer::previous_sentence`]. `false` when nothing happened: the unit
    /// has not arrived or the playback ended.
    pub fn jump_to_unit(&self, unit: usize) -> bool {
        self.move_to(|inner| {
            if unit >= inner.units.len() {
                return None;
            }
            inner.halt();
            inner.reported = None;
            Some(inner.start_of(Sentence { unit, sentence: 0 }))
        })
    }

    /// Drops every unit, played or waiting, and the [`SpeechPlayer::end`]: silence until the next
    /// unit pushed, which becomes unit 0 and plays from its start. Paused stays paused; a failed
    /// output as [`SpeechPlayer::previous_sentence`]. `false` when the playback ended: nothing
    /// changed.
    pub fn clear(&self) -> bool {
        self.move_to(|inner| {
            inner.halt();
            inner.units.clear();
            inner.ended = false;
            inner.reported = None;
            Some(Pos::START)
        })
    }

    /// Jumps to the start of the next sentence; `false` (and nothing changes) when it has not
    /// arrived yet or the playback ended. Also `false` when the output cannot start again: the
    /// playback then ends with [`SpeechEvent::End`] of [`PlayEnd::Failed`].
    pub fn next_sentence(&self) -> bool {
        let mut inner = lock(&self.inner);
        if inner.done {
            return false;
        }
        let here = inner.now();
        let Some(target) = inner.place_of(here).and_then(|p| inner.after(p.sentence)) else {
            return false;
        };
        inner.halt();
        let playing = inner.jump(target);
        drop(inner);
        self.wake();
        playing
    }

    /// The place playing now; `None` before the first unit arrives.
    pub fn place(&self) -> Option<Place> {
        let inner = lock(&self.inner);
        inner.place_of(inner.now())
    }

    /// Stops the output and the feeder; no event runs after it returns.
    pub fn stop(self) {
        drop(self);
    }

    /// Plays on from the place `halt_and_pick` halts the output at and picks, unless the
    /// playback ended or it picks none; whether it moved.
    fn move_to(&self, halt_and_pick: impl FnOnce(&mut Inner) -> Option<Pos>) -> bool {
        let mut inner = lock(&self.inner);
        if inner.done {
            return false;
        }
        let Some(target) = halt_and_pick(&mut inner) else {
            return false;
        };
        inner.jump(target);
        drop(inner);
        self.wake();
        true
    }

    fn wake(&self) {
        if let Some(feeder) = &self.feeder {
            feeder.thread().unpark();
        }
    }
}

/// [`SpeechPlayer::start`] as the read-aloud voice of `arbiter`: the voice that sounds stops first;
/// refused while a recording is on, and `None` (nothing started) when a recording began or another
/// voice took the floor since `since`, or `still_wanted` (run inside the arbiter's turn) answers
/// false ([`Arbiter::take_since`]). Dropping the floor stops the speech; drop it on
/// [`SpeechEvent::End`] too, so the floor is free. `on_event` must not call [`Arbiter::take`],
/// [`Arbiter::record`] or [`Arbiter::hush`], nor wait for the dictation service thread, which may
/// wait in those for this speech's drop: a deadlock.
#[expect(
    clippy::too_many_arguments,
    reason = "the arguments of `SpeechPlayer::start` and the three that take the floor, passed on unchanged"
)]
pub fn read_aloud(
    arbiter: &Arbiter,
    since: Era,
    still_wanted: impl FnOnce() -> bool,
    output: Box<dyn Output>,
    rate: u32,
    speed: f32,
    pauses: Pauses,
    on_event: impl FnMut(SpeechEvent) + Send + 'static,
) -> std::result::Result<
    Option<Floor<SpeechPlayer>>,
    Refused<Box<dyn std::error::Error + Send + Sync>>,
> {
    arbiter.take_since(Voice::ReadAloud, since, still_wanted, || {
        SpeechPlayer::start(output, rate, speed, pauses, on_event)
    })
}

impl Drop for SpeechPlayer {
    fn drop(&mut self) {
        let inner = &self.inner;
        shut_down(&self.stop, &mut self.feeder, || lock(inner).output.stop());
    }
}

fn lock(inner: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    inner.lock().unwrap_or_else(PoisonError::into_inner)
}

fn clamp_speed(speed: f32) -> Option<f32> {
    speed.is_finite().then(|| speed.clamp(MIN_SPEED, MAX_SPEED))
}

fn ms(rate: u32, ms: u32) -> usize {
    (u64::from(rate) * u64::from(ms) / 1000) as usize
}

/// A unit after the trim, the fade and the loudness.
struct Unit {
    /// 16-bit, as the peak limit keeps it in range: half the memory of `f32`.
    samples: Vec<i16>,
    /// Where each sentence starts, sorted; the first is 0, all at most `samples.len()`.
    starts: Vec<u32>,
    paragraph_end: bool,
}

impl Unit {
    fn new(clip: Clip, rate: u32) -> Self {
        let raw = floats(&clip.samples);
        let (from, to, cuts) = trim(&raw, rate);
        let mut samples = cut_out(&raw[from..to], &cuts, ms(rate, FADE_MS));
        fade(&mut samples, ms(rate, FADE_MS));
        level(&mut samples);
        let samples = samples
            .iter()
            .map(|&v| (v * I16_FULL_SCALE).round() as i16)
            .collect();
        let mut starts: Vec<u32> = clip
            .sentences
            .iter()
            .map(|&m| {
                let at = (m as usize).min(to).saturating_sub(from);
                let removed: usize = cuts.iter().map(|c| c.end.min(at) - c.start.min(at)).sum();
                (at - removed) as u32
            })
            .collect();
        starts.push(0);
        starts.sort_unstable();
        Self {
            samples,
            starts,
            paragraph_end: clip.paragraph_end,
        }
    }

    fn len(&self) -> u32 {
        self.samples.len() as u32
    }
}

/// The length in samples of a unit's `samples` (mono at `rate`) as the player plays it: what
/// its trim keeps.
pub fn played_len(samples: &[i16], rate: u32) -> usize {
    let (from, to, cuts) = trim(&floats(samples), rate);
    to - from - cuts.iter().map(ExactSizeIterator::len).sum::<usize>()
}

fn floats(samples: &[i16]) -> Vec<f32> {
    samples.iter().map(|&v| i16_to_f32(v)).collect()
}

/// What the trim keeps of `raw`: `from..to`, without the cuts inside (relative to `from`).
fn trim(raw: &[f32], rate: u32) -> (usize, usize, Vec<std::ops::Range<usize>>) {
    let (from, to) = speech_bounds(raw, rate);
    (from, to, inner_silences(&raw[from..to], rate))
}

/// The part of `d` to keep: from [`KEEP_BEFORE_MS`] before the first speech window to
/// [`KEEP_AFTER_MS`] after the last, clicks ([`BURST_MS`]) and breaths ([`BREATH_MS`]) at either
/// end left out unless they are all there is; empty when all of it is silent.
fn speech_bounds(d: &[f32], rate: u32) -> (usize, usize) {
    let window = ms(rate, TRIM_WINDOW_MS).max(1);
    let windows = speech_windows(d, window, rate);
    let speech_power = {
        let (sum, n) = windows
            .iter()
            .filter(|w| w.0)
            .fold((0.0, 0usize), |(sum, n), w| (sum + w.1, n + 1));
        sum / n.max(1) as f32
    };
    let ends = Ends {
        burst: (ms(rate, BURST_MS) / window).max(1),
        gap: (ms(rate, GAP_MS) / window).max(1),
        breath: (ms(rate, BREATH_MS) / window).max(1),
        breath_power: speech_power * BREATH_RMS * BREATH_RMS,
    };
    let first = ends.past_noise(windows.iter().copied());
    let last = ends
        .past_noise(windows.iter().rev().copied())
        .map(|k| windows.len() - 1 - k);
    let (Some(mut first), Some(mut last)) = (first, last) else {
        return (0, 0);
    };
    if first > last {
        first = windows.iter().position(|w| w.0).unwrap_or(first);
        last = windows.iter().rposition(|w| w.0).unwrap_or(last);
    }
    let from = (first * window).saturating_sub(ms(rate, KEEP_BEFORE_MS));
    let to = ((last + 1) * window + ms(rate, KEEP_AFTER_MS)).min(d.len());
    (from, to)
}

/// What the trim leaves out at an end, in trim windows: a click is a run of at most `burst`,
/// a breath one of at most `breath` whose mean power is under `breath_power`; either with `gap`
/// silent windows or more before more speech. A run's silent windows shorter than `gap` are
/// part of it.
struct Ends {
    burst: usize,
    gap: usize,
    breath: usize,
    breath_power: f32,
}

impl Ends {
    /// The index of the first speech window of `windows` (speech, mean power; from an end) that
    /// is neither a click nor a breath. When nothing else speaks, the last one left out is
    /// kept, as all there is; `None` when nothing speaks.
    fn past_noise(&self, windows: impl Iterator<Item = (bool, f32)>) -> Option<usize> {
        let mut left_out = None;
        let mut run: Option<usize> = None;
        let (mut last, mut quiet, mut sum, mut speaking) = (0, 0, 0.0, 0);
        for (k, (speaks, power)) in windows.enumerate() {
            let Some(start) = run else {
                if speaks {
                    (run, last, quiet, sum, speaking) = (Some(k), k, 0, power, 1);
                }
                continue;
            };
            if speaks {
                (last, quiet) = (k, 0);
                sum += power;
                speaking += 1;
                if k - start >= self.burst.max(self.breath) {
                    return run;
                }
                continue;
            }
            quiet += 1;
            if quiet < self.gap {
                continue;
            }
            let length = last - start + 1;
            let breath = length <= self.breath && sum / (speaking as f32) < self.breath_power;
            if length > self.burst && !breath {
                return run;
            }
            left_out = run.take();
        }
        run.or(left_out)
    }
}

/// `d` in windows of `window` samples at `rate`: (speech, mean power of the high-passed `d`) each.
/// A window is speech when its peak is above [`TRIM_LEVEL`] of the loudest window's peak, in `d`
/// and in `d` high-passed both: a drift is no speech, nor the filter's own tail after it.
fn speech_windows(d: &[f32], window: usize, rate: u32) -> Vec<(bool, f32)> {
    let mut audible = d.to_vec();
    high_pass(&mut audible, rate);
    let chunks: Vec<(f32, f32, f32)> = d
        .chunks(window)
        .zip(audible.chunks(window))
        .map(|(raw, audible)| (peak(raw), peak(audible), power(audible)))
        .collect();
    let top = |pick: fn(&(f32, f32, f32)) -> f32| {
        chunks.iter().map(pick).fold(0.0f32, f32::max) * TRIM_LEVEL
    };
    let (raw_level, audible_level) = (top(|c| c.0), top(|c| c.1));
    chunks
        .into_iter()
        .map(|(raw, audible, power)| (raw > raw_level && audible > audible_level, power))
        .collect()
}

/// Two one-pole high-passes at [`HIGH_PASS_HZ`] in a row (12 dB per octave), in place, from rest.
fn high_pass(d: &mut [f32], rate: u32) {
    let a = 1.0 / (1.0 + std::f32::consts::TAU * HIGH_PASS_HZ / rate as f32);
    for _ in 0..2 {
        let (mut last_in, mut last_out) = (0.0f32, 0.0f32);
        for v in d.iter_mut() {
            last_out = a * (last_out + *v - last_in);
            last_in = *v;
            *v = last_out;
        }
    }
}

/// The middles to cut out of `d` (sorted, apart): of each run of silent windows between speech
/// longer than [`MAX_INNER_SILENCE_MS`], all but half of that at each side.
fn inner_silences(d: &[f32], rate: u32) -> Vec<std::ops::Range<usize>> {
    let window = ms(rate, TRIM_WINDOW_MS).max(1);
    let keep = ms(rate, MAX_INNER_SILENCE_MS / 2);
    let windows = speech_windows(d, window, rate);
    let (mut cuts, mut spoke, mut silent_from) = (Vec::new(), false, None);
    for (k, &(speaks, _)) in windows.iter().enumerate() {
        if !speaks {
            if spoke && silent_from.is_none() {
                silent_from = Some(k * window);
            }
            continue;
        }
        spoke = true;
        if let Some(from) = silent_from.take() {
            let to = k * window;
            if to - from > 2 * keep {
                cuts.push(from + keep..to - keep);
            }
        }
    }
    cuts
}

/// `d` without the `cuts` (sorted, apart), each join faded out and in over `fade` samples.
fn cut_out(d: &[f32], cuts: &[std::ops::Range<usize>], fade: usize) -> Vec<f32> {
    let mut edges = vec![0];
    edges.extend(cuts.iter().flat_map(|c| [c.start, c.end]));
    edges.push(d.len());
    let mut out = Vec::with_capacity(d.len());
    for (k, piece) in edges.chunks(2).enumerate() {
        let from = out.len();
        out.extend_from_slice(&d[piece[0]..piece[1]]);
        let part = &mut out[from..];
        let n = part.len();
        for i in 0..fade.min(n) {
            let gain = i as f32 / fade as f32;
            if k > 0 {
                part[i] *= gain;
            }
            if k < cuts.len() {
                part[n - 1 - i] *= gain;
            }
        }
    }
    out
}

/// Linear fade over `len` samples at both ends: the first and the last sample become 0.
fn fade(d: &mut [f32], len: usize) {
    let n = d.len();
    for i in 0..len.min(n) {
        d[i] *= i as f32 / len as f32;
        d[n - 1 - i] *= i as f32 / len as f32;
    }
}

fn peak(d: &[f32]) -> f32 {
    d.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

/// The mean square of `d`; 0 when empty.
fn power(d: &[f32]) -> f32 {
    d.iter().map(|v| v * v).sum::<f32>() / d.len().max(1) as f32
}

fn level(d: &mut [f32]) {
    let peak = peak(d);
    if peak == 0.0 {
        return;
    }
    let power = d.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>() / d.len() as f64;
    let rms = power.sqrt() as f32;
    let gain = (TARGET_RMS / rms).min(PEAK_LIMIT / peak).min(MAX_GAIN);
    d.iter_mut().for_each(|v| *v *= gain);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// At this sample of the unit's speech.
    Speech(u32),
    /// At this sample of the pause after it.
    Pause(u32),
}

/// A place on the source timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pos {
    unit: usize,
    phase: Phase,
}

impl Pos {
    const START: Self = Self {
        unit: 0,
        phase: Phase::Speech(0),
    };
}

enum Mode {
    /// Nothing rendered from the cursor's unit yet: the next block picks a mode.
    Idle,
    /// 1x: the samples go out as they are.
    Copy,
    Stretch(Run),
}

/// One stretcher stream over part of a unit.
struct Run {
    /// The unit's samples pushed so far.
    pushed: u32,
    /// The source sample the next kept output sample stands for.
    source: f64,
    /// Output samples still to drop: the first hop, which stands for the lead before the run.
    discard: usize,
    /// The output reached the unit's end; the rest is padding.
    cut: bool,
    drained: bool,
    /// Output with the source sample it stands for, held back by one fade length so the last
    /// samples can be faded out once the end is known.
    fifo: VecDeque<(f32, f64)>,
}

/// Rendered samples at the output rate, `start..end` in the count of [`PlaySignals::played`], that
/// stand for `from..to` of a unit's speech or pause.
struct Segment {
    start: u64,
    end: u64,
    unit: usize,
    pause: bool,
    from: f64,
    to: f64,
}

struct Inner {
    rate: u32,
    units: Vec<Unit>,
    ended: bool,
    speed: f32,
    pauses: Pauses,
    paused: bool,
    /// Ended by itself; the output is stopped.
    done: bool,
    /// The place after the last rendered sample.
    cursor: Pos,
    mode: Mode,
    stretch: TimeStretch,
    pull: Vec<f32>,
    hop: usize,
    /// Samples of fade-in still to apply after a jump or a resume inside a unit's sound, of
    /// [`FADE_MS`].
    ramp: usize,
    output: Box<dyn Output>,
    out_rate: u32,
    signals: Arc<PlaySignals>,
    ring: Producer<f32>,
    resampler: Resampler,
    /// The last rendered block at the source rate.
    block: Vec<f32>,
    /// Resampled, not yet in the ring: `pending[sent..]`.
    pending: Vec<f32>,
    sent: usize,
    /// The [`PlaySignals::played`] count the sample after `pending` will have.
    made: u64,
    segments: VecDeque<Segment>,
    reported: Option<Sentence>,
    /// The last [`SpeechEvent::Waiting`] told.
    waiting: bool,
}

impl Inner {
    /// One feeder round; true when the playback ended (its event is in `events`).
    fn tick(&mut self, events: &mut Vec<SpeechEvent>) -> bool {
        if self.done {
            return true;
        }
        if let Some(error) = self.signals.take_error() {
            return self.finish(PlayEnd::Failed(error), events);
        }
        self.fill();
        let played = self.signals.played.load(Ordering::Relaxed);
        while self.segments.front().is_some_and(|s| s.end <= played) {
            self.segments.pop_front();
        }
        self.report(events);
        let played_all = played_out(
            self.cursor.unit >= self.units.len(),
            &self.pending,
            self.sent,
            &self.signals,
            self.made,
        );
        if self.ended && played_all {
            return self.finish(PlayEnd::Finished, events);
        }
        let waiting = played_all && !self.paused && !self.units.is_empty();
        if waiting != self.waiting {
            self.waiting = waiting;
            events.push(SpeechEvent::Waiting(waiting));
        }
        false
    }

    fn finish(&mut self, end: PlayEnd, events: &mut Vec<SpeechEvent>) -> bool {
        self.output.stop();
        self.done = true;
        events.push(SpeechEvent::End(end));
        true
    }

    /// Moves audio into the ring while it has room.
    fn fill(&mut self) {
        if self.paused {
            return;
        }
        while self.ring.slots() > 0 {
            if self.sent == self.pending.len() {
                self.pending.clear();
                self.sent = 0;
                self.block.clear();
                let Some((unit, pause, from, to)) = self.render() else {
                    return;
                };
                self.resampler.push(&self.block, &mut self.pending);
                let start = self.made;
                self.made += self.pending.len() as u64;
                if self.made > start {
                    self.segments.push_back(Segment {
                        start,
                        end: self.made,
                        unit,
                        pause,
                        from,
                        to,
                    });
                }
                continue;
            }
            push_pending(&mut self.ring, &self.pending, &mut self.sent);
        }
    }

    /// Renders the next block into `block`: (unit, is pause, from, to) on its timeline. `None`
    /// when the next unit has not arrived (or there is none).
    ///
    /// Decision record: `docs/adr/0098-speech-player-sound.md`.
    fn render(&mut self) -> Option<(usize, bool, f64, f64)> {
        loop {
            let Pos { unit, phase } = self.cursor;
            let u = self.units.get(unit)?;
            let (len, paragraph_end) = (u.len(), u.paragraph_end);
            let block = ms(self.rate, BLOCK_MS).max(1);
            match phase {
                Phase::Pause(at) => {
                    self.ramp = 0;
                    let total = self.pause_len(paragraph_end);
                    if at >= total {
                        self.cursor = Pos {
                            unit: unit + 1,
                            phase: Phase::Speech(0),
                        };
                        self.mode = Mode::Idle;
                        continue;
                    }
                    let n = (total - at).min(block as u32);
                    self.block.resize(n as usize, 0.0);
                    self.cursor.phase = Phase::Pause(at + n);
                    return Some((unit, true, f64::from(at), f64::from(at + n)));
                }
                Phase::Speech(at) if at >= len && !matches!(self.mode, Mode::Stretch(_)) => {
                    self.cursor.phase = Phase::Pause(0);
                    self.mode = Mode::Idle;
                }
                Phase::Speech(at) => {
                    let stretch = self.speed != 1.0;
                    match self.mode {
                        Mode::Idle | Mode::Copy if stretch => self.begin_run(unit, at),
                        Mode::Idle => self.mode = Mode::Copy,
                        _ => {}
                    }
                    let range = if matches!(self.mode, Mode::Copy) {
                        let n = (len - at).min(block as u32);
                        let samples = &self.units[unit].samples[at as usize..(at + n) as usize];
                        self.block.extend(samples.iter().map(|&v| i16_to_f32(v)));
                        self.cursor.phase = Phase::Speech(at + n);
                        Some((f64::from(at), f64::from(at + n)))
                    } else {
                        let range = self.stretch_block(unit, block);
                        if let Some((_, to)) = range {
                            let to_sample = (to.min(f64::from(len))) as u32;
                            self.cursor.phase = Phase::Speech(to_sample.max(at));
                        }
                        range
                    };
                    if let Some((from, to)) = range {
                        self.fade_in();
                        return Some((unit, false, from, to));
                    }
                    self.cursor.phase = Phase::Pause(0);
                    self.mode = Mode::Idle;
                }
            }
        }
    }

    /// Applies what is left of the fade-in after a jump or a resume to `block`.
    fn fade_in(&mut self) {
        let fade = ms(self.rate, FADE_MS);
        for v in self.block.iter_mut().take(self.ramp) {
            *v *= (fade - self.ramp) as f32 / fade as f32;
            self.ramp -= 1;
        }
    }

    /// Starts the stretcher on `unit` at `at`. It gets the hop before `at` first (silence where
    /// the unit has none) and that hop's output is dropped: then output sample `k` stands for
    /// source `at + k * tempo`, and the join onto copied audio has no gap or step.
    fn begin_run(&mut self, unit: usize, at: u32) {
        self.stretch.reset();
        let real = (at as usize).min(self.hop);
        let mut lead = vec![0.0; self.hop - real];
        let before = &self.units[unit].samples[at as usize - real..at as usize];
        lead.extend(before.iter().map(|&v| i16_to_f32(v)));
        self.stretch.push(&lead);
        self.mode = Mode::Stretch(Run {
            pushed: at,
            source: f64::from(at),
            discard: self.hop,
            cut: false,
            drained: false,
            fifo: VecDeque::new(),
        });
    }

    /// Up to `block` stretched samples of `unit` into `block`, with the source range they stand
    /// for; `None` when the run is over.
    fn stretch_block(&mut self, unit: usize, block: usize) -> Option<(f64, f64)> {
        let Mode::Stretch(run) = &mut self.mode else {
            return None;
        };
        let samples = &self.units[unit].samples;
        let len = samples.len();
        let fade = ms(self.rate, FADE_MS);
        loop {
            let hold = if run.drained { 0 } else { fade };
            let ready = run.fifo.len().saturating_sub(hold).min(block);
            if ready > 0 {
                let tempo = f64::from(self.stretch.tempo());
                let from = run.fifo[0].1;
                let mut to = from;
                for (v, source) in run.fifo.drain(..ready) {
                    self.block.push(v);
                    to = source + tempo;
                }
                return Some((from, to.min(len as f64)));
            }
            if run.drained {
                return None;
            }
            if run.cut || run.pushed as usize >= len {
                self.stretch.push(&vec![0.0; ms(self.rate, PAD_MS)]);
                self.stretch.set_draining();
                pull_into(&mut self.stretch, &mut self.pull, run, len);
                self.stretch.reset();
                run.drained = true;
                let k = run.fifo.len().min(fade);
                for (i, (v, _)) in run.fifo.iter_mut().rev().take(k).enumerate() {
                    *v *= i as f32 / fade as f32;
                }
                continue;
            }
            let from = run.pushed as usize;
            let to = (from + block).min(len);
            let input: Vec<f32> = samples[from..to].iter().map(|&v| i16_to_f32(v)).collect();
            self.stretch.push(&input);
            run.pushed = to as u32;
            pull_into(&mut self.stretch, &mut self.pull, run, len);
        }
    }

    fn pause_len(&self, paragraph_end: bool) -> u32 {
        let secs = if paragraph_end {
            self.pauses.paragraph
        } else {
            self.pauses.unit
        };
        if !(secs.is_finite() && secs > 0.0) {
            return 0;
        }
        (secs * f64::from(self.rate) / f64::from(self.speed)).round() as u32
    }

    /// The place being played now.
    fn now(&self) -> Pos {
        let played = self.signals.played.load(Ordering::Relaxed);
        let Some(s) = self.segments.iter().find(|s| played < s.end) else {
            return self.cursor;
        };
        let part = played.saturating_sub(s.start) as f64 / (s.end - s.start) as f64;
        let at = (s.from + part * (s.to - s.from)) as u32;
        Pos {
            unit: s.unit,
            phase: if s.pause {
                Phase::Pause(at)
            } else {
                Phase::Speech(at)
            },
        }
    }

    fn place_of(&self, pos: Pos) -> Option<Place> {
        let (unit, phase) = if pos.unit < self.units.len() {
            (pos.unit, pos.phase)
        } else {
            (self.units.len().checked_sub(1)?, Phase::Pause(u32::MAX))
        };
        let u = &self.units[unit];
        let (sentence, sample) = match phase {
            Phase::Speech(at) => (u.starts.partition_point(|&s| s <= at) - 1, at.min(u.len())),
            Phase::Pause(_) => (u.starts.len() - 1, u.len()),
        };
        Some(Place {
            sentence: Sentence { unit, sentence },
            sample,
        })
    }

    fn start_of(&self, s: Sentence) -> Pos {
        Pos {
            unit: s.unit,
            phase: Phase::Speech(self.units[s.unit].starts[s.sentence]),
        }
    }

    /// The sentence after `s`, if it has arrived.
    fn after(&self, s: Sentence) -> Option<Pos> {
        if s.sentence + 1 < self.units[s.unit].starts.len() {
            return Some(self.start_of(Sentence {
                sentence: s.sentence + 1,
                ..s
            }));
        }
        (s.unit + 1 < self.units.len()).then_some(Pos {
            unit: s.unit + 1,
            phase: Phase::Speech(0),
        })
    }

    /// Where "previous sentence" at `here` goes.
    fn previous_of(&self, here: Pos) -> Pos {
        let Some(place) = self.place_of(here) else {
            return Pos::START;
        };
        let s = place.sentence;
        let start = self.units[s.unit].starts[s.sentence];
        let in_pause = match here.phase {
            _ if here.unit != s.unit => f64::INFINITY,
            Phase::Pause(at) => f64::from(at),
            Phase::Speech(_) => 0.0,
        };
        let heard = f64::from(place.sample - start) / f64::from(self.speed) + in_pause;
        if heard >= ms(self.rate, PREVIOUS_GRACE_MS) as f64 {
            return self.start_of(s);
        }
        if s.sentence > 0 {
            self.start_of(Sentence {
                sentence: s.sentence - 1,
                ..s
            })
        } else if s.unit > 0 {
            let unit = s.unit - 1;
            self.start_of(Sentence {
                unit,
                sentence: self.units[unit].starts.len() - 1,
            })
        } else {
            Pos::START
        }
    }

    /// Stops the output when it runs; the place it stopped at.
    fn halt(&mut self) -> Pos {
        if !self.paused {
            self.output.stop();
        }
        self.now()
    }

    /// Drops everything rendered; the next block starts at `to`.
    ///
    /// Decision record: `docs/adr/0098-speech-player-sound.md`.
    fn flush(&mut self, to: Pos) {
        self.cursor = to;
        self.mode = Mode::Idle;
        self.stretch.reset();
        self.resampler = Resampler::between(self.rate, 1, self.out_rate);
        self.pending.clear();
        self.sent = 0;
        self.segments.clear();
        self.made = self.signals.played.load(Ordering::Relaxed);
        self.ramp = match (to.phase, self.units.get(to.unit)) {
            (Phase::Speech(at), Some(u)) if at > 0 && at < u.len() => ms(self.rate, FADE_MS),
            _ => 0,
        };
    }

    /// Plays from `to` after [`Inner::halt`]; a paused player stays paused. `false` when the output
    /// cannot start again: the error goes to the feeder, which ends the playback with it.
    fn jump(&mut self, to: Pos) -> bool {
        self.flush(to);
        if self.paused {
            return true;
        }
        let Err(error) = self.restart() else {
            return true;
        };
        self.signals.fail(error.to_string());
        self.paused = true;
        false
    }

    /// Starts the output on a new, empty ring.
    fn restart(&mut self) -> Result<()> {
        let (ring, consumer) = RingBuffer::new(ring_size(self.out_rate));
        self.ring = ring;
        self.output.start(consumer, self.signals.clone())
    }

    /// Reports each sentence crossed since the last report, or the one jumped to.
    fn report(&mut self, events: &mut Vec<SpeechEvent>) {
        let Some(now) = self.place_of(self.now()).map(|p| p.sentence) else {
            return;
        };
        let Some(mut last) = self.reported.filter(|&r| r < now) else {
            if self.reported != Some(now) {
                events.push(SpeechEvent::Sentence(now));
            }
            self.reported = Some(now);
            return;
        };
        while last < now {
            last = if last.sentence + 1 < self.units[last.unit].starts.len() {
                Sentence {
                    sentence: last.sentence + 1,
                    ..last
                }
            } else {
                Sentence {
                    unit: last.unit + 1,
                    sentence: 0,
                }
            };
            events.push(SpeechEvent::Sentence(last));
        }
        self.reported = Some(now);
    }
}

/// Pulls all the stretcher can give into [`Run::fifo`], dropping what [`Run::discard`] asks for and
/// cutting at the unit's end (`len`).
fn pull_into(stretch: &mut TimeStretch, buf: &mut [f32], run: &mut Run, len: usize) {
    let tempo = f64::from(stretch.tempo());
    while let Ok(n) = stretch.pull(buf) {
        for &v in &buf[..n] {
            if run.discard > 0 {
                run.discard -= 1;
                continue;
            }
            let source = run.source;
            run.source += tempo;
            if source >= len as f64 {
                run.cut = true;
            } else if !run.cut {
                run.fifo.push_back((v, source));
            }
        }
        if n < buf.len() {
            return;
        }
    }
}

#[cfg(test)]
mod tests;
