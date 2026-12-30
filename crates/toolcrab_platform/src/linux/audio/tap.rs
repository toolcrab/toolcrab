//! Volume taps and meter taps over the PulseAudio protocol. A tap covers every stream (sink
//! input) of its processes, also streams that start later ([`Hub::wake`]).
//!
//! A volume tap sets each stream's volume to the tap's gain and balance: the gain is a linear
//! factor on the samples, as on macOS, so it becomes the cubic PulseAudio volume
//! `cbrt(gain) × 100 %` (0.5 → 79 %, -6 dB); a relative tap ([`TapGain::relative`]) scales the
//! volume the stream had before by `cbrt(gain)` instead, and a volume changed from outside
//! meanwhile becomes the one before ([`Worker::rebase`]). A tap keeps its streams on its output
//! device, moving them there (and back there when the server moves them, as on a new default). When
//! the tap ends every stream it changed gets back what it had ([`restore`]). Both kinds read
//! levels from recordings of the streams ([`super::meter`]).
//!
//! Threading: one worker thread per tap applies gain changes (polled from the [`TapMeter`], as
//! the macOS audio thread reads it) and new streams; one thread per recording measures it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Context as _;

use super::meter::{Hears, Recorder};
use super::restore::{self, Ledger, StateFile, Touched, current, memory_keys};
use super::server::{Call, Recorded, Server, Stream, VOLUME_MAX, VOLUME_NORM};
use super::source::level_thread;
use crate::VolumesBack;
use crate::audio::{ChannelGains, TapError, TapGain, TapMeter, VolumeTap};

/// How often a volume tap looks for a new gain or balance.
const GAIN_POLL: Duration = Duration::from_millis(100);
/// How often it looks while the gain moves (a slider drag, a ducking ramp): for [`MOVING_FOR`]
/// after each change.
const MOVING_POLL: Duration = Duration::from_millis(20);
const MOVING_FOR: Duration = Duration::from_secs(1);

/// How long a volume tap waits before it looks for a new gain again; `since_change` is the
/// time since it last applied one (`None`: never).
fn gain_poll(since_change: Option<Duration>) -> Duration {
    match since_change {
        Some(since) if since < MOVING_FOR => MOVING_POLL,
        _ => GAIN_POLL,
    }
}
/// How long after a write of the tap a read may still show an earlier one, which is no change
/// from outside then. After a gain change no volume at all is taken as changed from outside
/// meanwhile ([`Worker::rebase`]).
const SETTLING: Duration = Duration::from_millis(150);

/// Whether the tap's writes have settled on the server; `since_change` as in [`gain_poll`].
fn settled(since_change: Option<Duration>) -> bool {
    since_change.is_none_or(|since| since >= SETTLING)
}
/// How long ending a tap waits for its give-back before the worker finishes it alone.
const FINISH_WAIT: Duration = Duration::from_millis(500);
/// At most this many streams of one tap are recorded for its level.
const MAX_RECORDINGS: usize = 4;

/// Hubs of one run give back one at a time: each reads and rewrites the same state file.
static RECOVERING: Mutex<()> = Mutex::new(());

/// The cubic PulseAudio volume that scales samples by `gain`; NaN and below 0 are silence.
pub fn raw_volume(gain: f32) -> u32 {
    if gain.is_nan() || gain <= 0.0 {
        return 0;
    }
    (f64::from(gain).cbrt() * f64::from(VOLUME_NORM))
        .round()
        .min(f64::from(VOLUME_MAX)) as u32
}

/// The linear factors of a stream for `gain` and `balance`: one per channel of its map (left
/// channels × the left gain, right ones × the right gain, others × the smaller), or one for
/// all when its map is unknown.
fn channel_gains(stream: &Stream, gain: f32, balance: f32) -> Vec<f32> {
    if !stream.ordered || stream.channels.is_empty() {
        return vec![gain];
    }
    let gains = ChannelGains::new(gain, balance, stream.channels.len());
    stream
        .channels
        .iter()
        .map(|channel| {
            if channel.position.contains("left") {
                gains.left
            } else if channel.position.contains("right") {
                gains.right
            } else {
                gains.left.min(gains.right)
            }
        })
        .collect()
}

/// The volumes a stream gets for `gain` and `balance` (see [`channel_gains`]).
pub fn targets(stream: &Stream, gain: f32, balance: f32) -> Vec<u32> {
    channel_gains(stream, gain, balance)
        .into_iter()
        .map(raw_volume)
        .collect()
}

/// The raw volume of a channel that had `before`, scaled by `gain`: [`crate::relative_level`] on
/// the cubic scale, `before × cbrt(gain)`, so a gain of 1 keeps `before` exactly.
pub fn scaled_volume(before: u32, gain: f32) -> u32 {
    if before == 0 || gain.is_nan() || gain <= 0.0 {
        return 0;
    }
    (f64::from(before) * f64::from(gain).cbrt())
        .round()
        .min(f64::from(VOLUME_MAX)) as u32
}

/// [`targets`] for a relative tap: each channel's volume before the tap (`before`, in the form
/// [`current`] gives; the loudest when the layout changed since) scaled by its factor.
pub fn relative_targets(stream: &Stream, before: &[u32], gain: f32, balance: f32) -> Vec<u32> {
    let gains = channel_gains(stream, gain, balance);
    let loudest = before.iter().copied().max().unwrap_or(VOLUME_NORM);
    let fits = before.len() == gains.len();
    gains
        .iter()
        .enumerate()
        .map(|(channel, gain)| scaled_volume(if fits { before[channel] } else { loudest }, *gain))
        .collect()
}

/// What [`scaled_volume`] multiplies a raw volume by for each of `gains`.
fn cubic_factors(gains: &[f32]) -> Vec<f64> {
    let factor = |gain: &f32| {
        if gain.is_nan() || *gain <= 0.0 {
            0.0
        } else {
            f64::from(*gain).cbrt()
        }
    };
    gains.iter().map(factor).collect()
}

/// What each channel's volume in `before` (the loudest when the layout changed since) was
/// multiplied by to be the one in `has`; 0 for a silent one.
fn factors_between(before: &[u32], has: &[u32]) -> Vec<f64> {
    let loudest = before.iter().copied().max().unwrap_or(VOLUME_NORM);
    let fits = before.len() == has.len();
    has.iter()
        .enumerate()
        .map(
            |(channel, has)| match if fits { before[channel] } else { loudest } {
                0 => 0.0,
                before => f64::from(*has) / f64::from(before),
            },
        )
        .collect()
}

/// The volumes a tap with `settings` gives `stream`, which had `before` (see
/// [`Worker::settings`]).
fn wanted(stream: &Stream, before: Option<&Touched>, settings: (f32, f32, bool)) -> Vec<u32> {
    let (gain, balance, relative) = settings;
    match before {
        Some(before) if relative => relative_targets(stream, &before.volumes, gain, balance),
        _ => targets(stream, gain, balance),
    }
}

fn volume_call(index: u32, volumes: &[u32]) -> Call {
    Call::StreamVolume {
        index,
        volumes: volumes.to_vec(),
    }
}

enum Message {
    Streams,
    Stop,
}

/// What the taps of one source share: the server, the list of changed streams and the wake-ups.
pub struct Hub {
    server: Arc<dyn Server>,
    ledger: Mutex<Ledger>,
    wakers: Mutex<Vec<Waker>>,
    next_owner: AtomicU64,
    /// A tap's give-back outlasted [`FINISH_WAIT`]: the server stalls, the next ends do not wait.
    stalled: AtomicBool,
}

/// How the hub reaches one tap's worker.
struct Waker {
    sender: Sender<Message>,
    /// The processes of a volume tap (empty for a meter): it takes their new streams.
    covers: Vec<u32>,
}

/// The processes whose new streams a running volume tap takes.
fn covered(wakers: &[Waker]) -> Vec<u32> {
    wakers
        .iter()
        .flat_map(|waker| waker.covers.iter().copied())
        .collect()
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Hub {
    pub fn new(server: Arc<dyn Server>, file: Box<dyn StateFile>) -> Self {
        Self {
            server,
            ledger: Mutex::new(Ledger::new(file)),
            wakers: Mutex::default(),
            next_owner: AtomicU64::new(restore::ORPHAN + 1),
            stalled: AtomicBool::new(false),
        }
    }

    /// Tells every tap that streams came or went, and gives the remembered volumes back
    /// ([`Ledger::give_back_remembered`]). Lock order: the ledger, then the wakers.
    ///
    /// Decision record: `docs/adr/0008-linux-audio-streams.md`.
    pub fn wake(&self) {
        lock(&self.wakers).retain(|waker| waker.sender.send(Message::Streams).is_ok());
        let mut ledger = lock(&self.ledger);
        ledger.prune_aged(Instant::now());
        if !ledger.remembers() {
            return;
        }
        let covered = covered(&lock(&self.wakers));
        if let Ok(streams) = self.server.streams() {
            self.give_back_remembered(&mut ledger, &streams, &covered);
        }
    }

    /// Makes the calls of [`Ledger::give_back_remembered`], forgetting the keys of each whose
    /// call went through, and forgets the keys the server no longer keeps lowered
    /// ([`Ledger::forget_moved`]).
    fn give_back_remembered(&self, ledger: &mut Ledger, streams: &[Stream], covered: &[u32]) {
        for (keys, call) in ledger.give_back_remembered(streams, covered) {
            if self.server.call(&call).is_ok() {
                ledger.forget(&keys);
            }
        }
        ledger.forget_moved(streams, covered, Instant::now());
    }

    fn sink_names(&self) -> Vec<String> {
        self.server
            .sinks()
            .map(|sinks| sinks.into_iter().map(|sink| sink.name).collect())
            .unwrap_or_default()
    }

    /// Runs the give-back of stream `index` ([`restore::give_back`]); true when every call went
    /// through.
    fn give_back(
        &self,
        index: u32,
        touched: &Touched,
        sinks: &[String],
        default: Option<&str>,
    ) -> bool {
        restore::give_back(index, touched, sinks, default)
            .iter()
            .filter(|call| self.server.call(call).is_err())
            .count()
            == 0
    }

    /// Lists `has` as the volumes of stream `index`, which tap `owner` holds, when the last ones
    /// listed ([`Ledger::set_on`]) could not be set. A stream no relative tap lowered lists none.
    fn not_set(&self, owner: u64, index: u32, has: &[u32]) {
        let mut ledger = lock(&self.ledger);
        let Some(touched) = ledger.get(index).filter(|t| t.owner == owner) else {
            return;
        };
        if !(touched.lowered.is_empty() && touched.earlier.is_empty()) {
            ledger.set_on(index, has, true);
        }
    }

    /// Gives back what an earlier run left changed and what a tap failed to give back. What
    /// cannot be given back now (the server does not answer) waits for the next call. Talks to
    /// the server, so not on the main thread.
    pub fn recover(&self) {
        if let Err(error) = self.recover_unless(|| false) {
            log::debug!("the changed app volumes wait: {error:#}");
        }
    }

    /// [`Hub::recover_unless`], and once more after `pause` when an app still waits: only then it
    /// shows whether the server gave its open stream the volume left behind.
    pub fn recover_all(
        &self,
        taken: impl Fn() -> bool,
        pause: impl FnOnce(Duration),
    ) -> anyhow::Result<VolumesBack> {
        let first = self.recover_unless(&taken)?;
        if !matches!(first, VolumesBack::Except(_)) {
            return Ok(first);
        }
        pause(restore::RESTORE_WAIT);
        self.recover_unless(&taken)
    }

    /// [`Hub::recover`], unless `taken` says, once it is this hub's turn, that another hub of
    /// this run keeps the file now (its live streams must not be given back as left over). Tells
    /// which apps of an earlier run did not get their volume back; an error when the server does
    /// not answer.
    pub fn recover_unless(&self, taken: impl FnOnce() -> bool) -> anyhow::Result<VolumesBack> {
        let _turn = lock(&RECOVERING);
        if taken() {
            return Ok(VolumesBack::NothingLeft);
        }
        let mut ledger = lock(&self.ledger);
        let covered = covered(&lock(&self.wakers));
        let left = ledger.left_over();
        if left.is_none() && ledger.held(restore::ORPHAN).is_empty() && !ledger.remembers() {
            let lost = ledger.waiting();
            return Ok(if lost.is_empty() {
                VolumesBack::NothingLeft
            } else {
                VolumesBack::except(lost)
            });
        }
        let info = self.server.info()?;
        let streams = self.server.streams()?;
        match left {
            Some(left) => ledger.adopt(left, info.identity()),
            None => ledger.set_server(info.identity()),
        }
        let orphans = ledger.held(restore::ORPHAN);
        let sinks = if orphans.iter().any(|(_, touched)| touched.sink.is_some()) {
            self.sink_names()
        } else {
            Vec::new()
        };
        for (index, touched) in orphans {
            if !restore::still_there(index, &touched, &streams) {
                ledger.ended(restore::ORPHAN, index);
            } else if self.give_back(index, &touched, &sinks, info.default_sink.as_deref()) {
                ledger.release(restore::ORPHAN, index);
            }
        }
        self.give_back_remembered(&mut ledger, &streams, &covered);
        Ok(VolumesBack::except(ledger.waiting()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    Volume { output: String },
    Meter,
}

/// Where a volume tap's streams play.
struct Route {
    /// The sink names by index.
    sinks: BTreeMap<u32, String>,
    /// The index of the tap's output.
    output: Option<u32>,
    /// The name of the default sink.
    default: Option<String>,
}

struct Tracked {
    stream: Stream,
    /// The recording for the level, or why its first try failed; `None` before a try.
    recorder: Option<Result<Recorder, TapError>>,
    /// Whether its last volume was set, or why the first of the failed tries since then failed;
    /// `None` before a try.
    volume: Option<Result<(), TapError>>,
    /// The raw volumes it really has, in the form [`current`] gives: the last ones set, or read
    /// where the tap set none.
    has: Vec<u32>,
    /// The raw volumes whose setting failed since one was set or a settled read decided; the
    /// server may have set any of them all the same.
    failed: BTreeSet<Vec<u32>>,
    /// When its volume was last set, or tried; `None` when that was for a gain change, which
    /// [`Worker::changed_at`] tells.
    written_at: Option<Instant>,
    /// Whether [`Touched::earlier`] ends once the last write has settled: a read has shown the
    /// volumes that write left, or the stream is new and had its own volume. Else a settled read
    /// that still shows `earlier` leaves it, as from a server that shows writes late.
    earlier_ends: bool,
}

impl Tracked {
    fn new(stream: Stream) -> Self {
        Self {
            has: current(&stream),
            stream,
            recorder: None,
            volume: None,
            failed: BTreeSet::new(),
            written_at: None,
            earlier_ends: false,
        }
    }

    /// Whether the write at [`Tracked::written_at`] has settled on the server.
    fn settled(&self) -> bool {
        settled(self.written_at.map(|written| written.elapsed()))
    }

    /// Sets the raw `volumes`, which the ledger lists as set, of the stream, which is `index` on
    /// the server and held by tap `owner`. After a failure the ledger lists what the stream has.
    fn set_volume(&mut self, hub: &Hub, owner: u64, index: u32, volumes: &[u32]) {
        let set = hub.server.call(&volume_call(index, volumes));
        self.earlier_ends = false;
        if set.is_ok() {
            let pid = self.stream.pid().unwrap_or(0);
            lock(&hub.ledger).was_set(index, pid, volumes);
            self.has = volumes.to_vec();
            self.failed.clear();
        } else {
            self.failed.insert(volumes.to_vec());
            hub.not_set(owner, index, &self.has);
        }
        self.volume = Some(first_failure(SET_VOLUME, self.volume.take(), set));
    }

    fn recorded(&self) -> Option<&Recorder> {
        self.recorder.as_ref()?.as_ref().ok()
    }
}

/// The state of one tap, owned by its worker thread.
struct Worker {
    hub: Arc<Hub>,
    owner: u64,
    pids: Vec<u32>,
    kind: Kind,
    meter: Arc<TapMeter>,
    streams: BTreeMap<u32, Tracked>,
    /// The index of the output when the route was last read.
    output_index: Option<u32>,
    /// The gain, balance and relative mode last set (gain and balance as bits).
    applied: (u32, u32, bool),
    /// When `applied` was last set on the streams after a change.
    changed_at: Option<Instant>,
    /// A read came before the writes settled, or a volume could not be set on a stream: the
    /// streams are read again once the writes have settled.
    recheck: bool,
}

impl Worker {
    /// The gain, the balance and whether the tap is relative.
    fn settings(&self) -> (f32, f32, bool) {
        let level = self.meter.level();
        (level.gain, level.balance, level.relative)
    }

    fn since_change(&self) -> Option<Duration> {
        self.changed_at.map(|changed| changed.elapsed())
    }

    fn holds(&self, index: u32) -> bool {
        lock(&self.hub.ledger).holds(self.owner, index)
    }

    /// Reads the streams: forgets those that ended, takes and records new ones, and puts back
    /// on the output those of its streams that left it. Streams that cannot be read are an error,
    /// never ended streams.
    fn refresh(&mut self) -> anyhow::Result<()> {
        let streams = self
            .hub
            .server
            .streams()
            .context("cannot list the streams")?;
        let mine: Vec<Stream> = streams
            .into_iter()
            .filter(|stream| stream.index.is_some())
            .filter(|stream| stream.pid().is_some_and(|pid| self.pids.contains(&pid)))
            .collect();
        let ended: Vec<u32> = self
            .streams
            .keys()
            .filter(|index| !mine.iter().any(|stream| stream.index == Some(**index)))
            .copied()
            .collect();
        for index in ended {
            self.streams.remove(&index);
            lock(&self.hub.ledger).ended(self.owner, index);
        }
        let mut new = Vec::new();
        let mut known = Vec::new();
        for stream in mine {
            let index = stream.index.unwrap_or_default();
            match self.streams.get_mut(&index) {
                Some(tracked) => {
                    tracked.stream = stream;
                    known.push(index);
                }
                None => new.push(stream),
            }
        }
        if matches!(self.kind, Kind::Volume { .. }) {
            let early = !settled(self.since_change());
            self.recheck = early;
            for index in known {
                self.rebase(index, early);
            }
        }
        let placed = match self.kind.clone() {
            Kind::Volume { output } => self.place_all(new, &output),
            Kind::Meter => {
                for stream in new {
                    let index = stream.index.unwrap_or_default();
                    self.streams.insert(index, Tracked::new(stream));
                }
                Ok(())
            }
        };
        self.fill_recorders();
        self.feed_spectrum();
        placed
    }

    /// Takes the new streams and moves back the held ones that play elsewhere.
    fn place_all(&mut self, new: Vec<Stream>, output: &str) -> anyhow::Result<()> {
        let strays: Vec<u32> = self
            .streams
            .iter()
            .filter(|(_, tracked)| {
                tracked
                    .stream
                    .sink
                    .is_some_and(|sink| Some(sink) != self.output_index)
            })
            .map(|(index, _)| *index)
            .filter(|index| self.holds(*index))
            .collect();
        if new.is_empty() && strays.is_empty() {
            return Ok(());
        }
        let route = self.route(output)?;
        self.output_index = route.output;
        for index in strays {
            self.place(&self.streams[&index].stream, &route, output);
        }
        for stream in new {
            let index = stream.index.unwrap_or_default();
            let mut tracked = Tracked::new(stream);
            if self.take(&mut tracked, &route, output) {
                self.recheck |= !tracked.failed.is_empty();
                self.streams.insert(index, tracked);
            }
        }
        Ok(())
    }

    /// Starts recordings for streams without one, while there are free slots.
    fn fill_recorders(&mut self) {
        let hears = match self.kind {
            Kind::Volume { .. } => Hears::AfterGain,
            Kind::Meter => Hears::AsIs,
        };
        let mut free = MAX_RECORDINGS.saturating_sub(self.recorders());
        for (index, tracked) in &mut self.streams {
            if free == 0 {
                return;
            }
            if tracked.recorded().is_none() {
                let recording = self.hub.server.record(Recorded::Stream(*index));
                let started = recording.and_then(|recording| {
                    level_thread(Recorder::start(recording, self.meter.clone(), hears))
                });
                tracked.recorder = Some(first_failure(RECORD, tracked.recorder.take(), started));
                free -= usize::from(tracked.recorded().is_some());
            }
        }
    }

    /// Lets the first recorded stream feed the spectrum.
    fn feed_spectrum(&self) {
        let mut first = true;
        for recorder in self.streams.values().filter_map(Tracked::recorded) {
            recorder.keeps.store(first, Ordering::Relaxed);
            first = false;
        }
    }

    fn recorders(&self) -> usize {
        self.streams
            .values()
            .filter(|t| t.recorded().is_some())
            .count()
    }

    /// Where the streams play now; [`TapError::NoOutputDevice`] when `output` is not there.
    fn route(&self, output: &str) -> anyhow::Result<Route> {
        let server = &self.hub.server;
        let info = server.info().context("cannot read the server's state")?;
        let sinks = server.sinks().context("cannot list the output devices")?;
        let Some(sink) = sinks.iter().find(|sink| sink.name == output) else {
            return Err(TapError::NoOutputDevice.into());
        };
        lock(&self.hub.ledger).set_server(info.identity());
        let by_index = sinks
            .iter()
            .filter_map(|sink| Some((sink.index?, sink.name.clone())))
            .collect();
        Ok(Route {
            sinks: by_index,
            output: sink.index,
            default: info.default_sink,
        })
    }

    /// Notes a new stream as changed, puts it on the output and sets its volume; false when a
    /// newer tap holds it.
    fn take(&self, tracked: &mut Tracked, route: &Route, output: &str) -> bool {
        let stream = &tracked.stream;
        let (index, pid) = (stream.index.unwrap_or_default(), stream.pid().unwrap_or(0));
        let settings = self.settings();
        let (gain, balance, relative) = settings;
        let absolute = targets(stream, gain, balance);
        let (target, own) = {
            let mut ledger = lock(&self.hub.ledger);
            let ours = (!relative).then_some(absolute.as_slice());
            let keys = memory_keys(stream);
            if !ledger.claim(self.owner, index, pid, &keys, &current(stream), ours) {
                return false;
            }
            let target = wanted(stream, ledger.get(index), settings);
            ledger.set_on(index, &target, relative);
            if relative {
                ledger.set_earlier(index, tracked.has.clone());
            }
            let own = ledger.get(index).map(|touched| &touched.volumes) == Some(&tracked.has);
            (target, own)
        };
        self.place(stream, route, output);
        tracked.set_volume(&self.hub, self.owner, index, &target);
        tracked.written_at = Some(Instant::now());
        tracked.earlier_ends = own;
        true
    }

    /// Keeps a volume changed from outside on held stream `index` as the stream's own while
    /// the tap is relative ([`Ledger::rebase`]), unless the tap's last write there was at other
    /// settings than the applied ones, and sets the tap's volume from it. After a failed write
    /// the change counts from the volumes the stream has ([`Tracked::has`]); when it shows the
    /// ones of that write, relative or not, or of a failed one before it ([`Tracked::failed`]),
    /// they were set after all. Before the stream's writes settled only the ledger notes that,
    /// for the new streams of the same read; the first settled read decides
    /// ([`Worker::recheck`]), and later ones show the person's changes only. The volume before
    /// the last write is no change until that settled ([`Tracked::earlier_ends`]).
    /// `early`, before a gain change settled, no other change is taken.
    fn rebase(&mut self, index: u32, early: bool) {
        let (gain, balance, relative) = self.applied;
        let settings = (f32::from_bits(gain), f32::from_bits(balance), relative);
        let Some(tracked) = self.streams.get_mut(&index) else {
            return;
        };
        let stream = &tracked.stream;
        let observed = current(stream);
        let failed = matches!(tracked.volume, Some(Err(_)));
        let settling = early || !tracked.settled();
        self.recheck |= settling;
        let looked_for = tracked.failed.contains(&observed);
        let set_before_last = observed != tracked.has && looked_for;
        tracked.earlier_ends |= observed == tracked.has;
        if !settling {
            tracked.failed.clear();
        }
        let target = {
            let mut ledger = lock(&self.hub.ledger);
            let Some(touched) = ledger.get(index).filter(|t| t.owner == self.owner) else {
                return;
            };
            if !settling && (failed || tracked.earlier_ends || touched.earlier != observed) {
                ledger.set_earlier(index, Vec::new());
            }
            let Some(touched) = ledger.get(index) else {
                return;
            };
            let tried = wanted(stream, Some(touched), settings);
            let of_the_tap = looked_for || observed == tracked.has;
            if failed && observed == tried && (of_the_tap || !relative) {
                if !of_the_tap {
                    ledger.changed_outside(index);
                } else if observed != tracked.has {
                    let pid = stream.pid().unwrap_or(0);
                    if settling {
                        ledger.may_be_set(pid, &observed);
                    } else {
                        ledger.was_set(index, pid, &observed);
                    }
                }
                ledger.set_on(index, &observed, relative);
                if !settling {
                    tracked.has = observed;
                    tracked.volume = Some(Ok(()));
                }
                return;
            }
            if set_before_last {
                let pid = stream.pid().unwrap_or(0);
                if settling {
                    ledger.may_be_set(pid, &observed);
                } else {
                    ledger.was_set(index, pid, &observed);
                }
                drop(ledger);
                self.hub.not_set(self.owner, index, &observed);
                if !settling {
                    tracked.has = observed;
                }
                return;
            }
            if early {
                return;
            }
            if failed && observed == tracked.has {
                drop(ledger);
                self.hub.not_set(self.owner, index, &tracked.has);
                return;
            }
            if !relative {
                if observed != tracked.has {
                    ledger.changed_outside(index);
                }
                tracked.has = observed;
                return;
            }
            let factors = if failed {
                factors_between(&touched.volumes, &tracked.has)
            } else if tried == touched.lowered {
                cubic_factors(&channel_gains(stream, settings.0, settings.1))
            } else {
                return;
            };
            if !ledger.rebase(index, &observed, &factors) {
                if failed && !settling {
                    tracked.has = observed;
                    drop(ledger);
                    self.hub.not_set(self.owner, index, &tracked.has);
                }
                return;
            }
            let target = wanted(stream, ledger.get(index), settings);
            tracked.has = observed;
            if target == tracked.has {
                tracked.volume = Some(Ok(()));
                return;
            }
            ledger.set_on(index, &target, true);
            target
        };
        tracked.set_volume(&self.hub, self.owner, index, &target);
        tracked.written_at = Some(Instant::now());
        self.recheck = true;
    }

    /// Moves `stream` to the output when it plays elsewhere.
    fn place(&self, stream: &Stream, route: &Route, output: &str) {
        let index = stream.index.unwrap_or_default();
        let on = stream.sink.and_then(|sink| route.sinks.get(&sink));
        if on.map(String::as_str) == Some(output) {
            return;
        }
        let home = on.and_then(|name| super::source::checked_name(name).ok());
        lock(&self.hub.ledger).moved(index, home, output, route.default.as_deref());
        let _ = self.hub.server.call(&Call::MoveStream {
            index,
            sink: output.to_owned(),
        });
    }

    /// Sets the current gain and balance on every stream it holds, when they changed; when
    /// they did not, the volumes set are kept in the state file ([`Ledger::settle`]). After a
    /// failure the streams are read again once the writes have settled.
    fn apply_settings(&mut self) {
        let settings = self.settings();
        let (gain, balance, relative) = settings;
        let bits = (gain.to_bits(), balance.to_bits(), relative);
        if bits == self.applied {
            lock(&self.hub.ledger).settle();
            return;
        }
        self.applied = bits;
        for (index, tracked) in &mut self.streams {
            let target = {
                let mut ledger = lock(&self.hub.ledger);
                if !ledger.holds(self.owner, *index) {
                    continue;
                }
                let target = wanted(&tracked.stream, ledger.get(*index), settings);
                ledger.set_on(*index, &target, relative);
                target
            };
            tracked.set_volume(&self.hub, self.owner, *index, &target);
            tracked.written_at = None;
            self.recheck |= !tracked.failed.is_empty();
        }
        self.changed_at = Some(Instant::now());
    }

    /// Makes the read [`Worker::recheck`] asks for once the writes have settled. One try: a
    /// server that cannot be read now wakes the tap when it is back.
    fn read_once_settled(&mut self) {
        let all_settled =
            settled(self.since_change()) && self.streams.values().all(Tracked::settled);
        if self.recheck && all_settled {
            self.recheck = false;
            let _ = self.refresh();
        }
    }

    fn run_loop(&mut self, messages: &Receiver<Message>) {
        loop {
            let message = match self.kind {
                Kind::Volume { .. } => messages.recv_timeout(gain_poll(self.since_change())),
                Kind::Meter => messages.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match message {
                Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(Message::Streams) => {
                    let mut stop = false;
                    while let Ok(more) = messages.try_recv() {
                        stop |= matches!(more, Message::Stop);
                    }
                    if stop {
                        return;
                    }
                    let _ = self.refresh();
                }
                Err(RecvTimeoutError::Timeout) => {
                    self.read_once_settled();
                }
            }
            if matches!(self.kind, Kind::Volume { .. }) {
                self.apply_settings();
            }
        }
    }

    /// Ends the recordings and gives every stream this tap still holds what it had. A stream
    /// whose give-back fails stays listed for [`Hub::recover`], unless it is gone.
    fn finish(&mut self) {
        self.streams.clear();
        let held = lock(&self.hub.ledger).held(self.owner);
        if held.is_empty() {
            return;
        }
        let sinks = if held.iter().any(|(_, touched)| touched.sink.is_some()) {
            self.hub.sink_names()
        } else {
            Vec::new()
        };
        let default = if held.iter().any(|(_, touched)| touched.home_was_default) {
            let info = self.hub.server.info().ok();
            info.and_then(|info| info.default_sink)
        } else {
            None
        };
        let mut failed = Vec::new();
        for (index, touched) in held {
            let default = default.as_deref();
            if self.hub.give_back(index, &touched, &sinks, default) {
                lock(&self.hub.ledger).release(self.owner, index);
            } else {
                failed.push((index, touched));
            }
        }
        if failed.is_empty() {
            return;
        }
        let streams = self.hub.server.streams().ok();
        let mut ledger = lock(&self.hub.ledger);
        for (index, touched) in failed {
            match &streams {
                Some(streams) if !restore::still_there(index, &touched, streams) => {
                    ledger.ended(self.owner, index);
                }
                _ => ledger.orphan(self.owner, index),
            }
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.finish();
    }
}

struct ServerTap {
    meter: Arc<TapMeter>,
    hub: Arc<Hub>,
    stop: Sender<Message>,
    /// Ends when the worker has given everything back.
    done: Receiver<()>,
}

impl VolumeTap for ServerTap {
    fn meter(&self) -> Arc<TapMeter> {
        self.meter.clone()
    }
}

impl Drop for ServerTap {
    /// Waits a little for the give-back; a stalled server gets the rest from the worker
    /// alone (and the state file keeps what a quit cuts short for the next start).
    fn drop(&mut self) {
        let _ = self.stop.send(Message::Stop);
        let wait = if self.hub.stalled.load(Ordering::SeqCst) {
            Duration::ZERO
        } else {
            FINISH_WAIT
        };
        if let Err(RecvTimeoutError::Timeout) = self.done.recv_timeout(wait) {
            self.hub.stalled.store(true, Ordering::SeqCst);
        }
    }
}

/// Decision record: `docs/adr/0008-linux-audio-streams.md`.
fn start(
    hub: &Arc<Hub>,
    pids: &[crate::Pid],
    level: TapGain,
    kind: Kind,
) -> Result<Box<dyn VolumeTap>, TapError> {
    hub.recover();
    let meter = Arc::new(TapMeter::at(level));
    let level = meter.level();
    meter.set_sample_rate(super::meter::RATE as f32);
    let mut worker = Worker {
        hub: hub.clone(),
        owner: hub.next_owner.fetch_add(1, Ordering::Relaxed),
        pids: pids
            .iter()
            .map(|pid| pid.0)
            .filter(|pid| *pid > 0)
            .collect(),
        kind,
        meter: meter.clone(),
        streams: BTreeMap::new(),
        output_index: None,
        applied: (
            level.gain.to_bits(),
            level.balance.to_bits(),
            level.relative,
        ),
        changed_at: None,
        recheck: false,
    };
    let (sender, messages) = mpsc::channel();
    let covers = match worker.kind {
        Kind::Volume { .. } => worker.pids.clone(),
        Kind::Meter => Vec::new(),
    };
    {
        let _ledger = lock(&hub.ledger);
        lock(&hub.wakers).push(Waker {
            sender: sender.clone(),
            covers,
        });
    }
    worker
        .refresh()
        .map_err(|error| not_started("read the app's streams", &error))?;
    if worker.streams.is_empty() {
        return Err(TapError::ProcessesGone);
    }
    let (finished, done) = mpsc::channel();
    let finisher = hub.clone();
    let spawned = thread::Builder::new()
        .name("toolcrab-audio-tap".into())
        .spawn(move || {
            worker.run_loop(&messages);
            drop(worker);
            finisher.stalled.store(false, Ordering::SeqCst);
            let _ = finished.send(());
        });
    match spawned {
        Ok(_) => Ok(Box::new(ServerTap {
            meter,
            hub: hub.clone(),
            stop: sender,
            done,
        })),
        Err(error) => Err(not_started("start the thread of the tap", &error.into())),
    }
}

/// The steps of a running tap that can fail while the tap goes on.
const RECORD: &str = "record a stream of the app for its level";
const SET_VOLUME: &str = "set the volume of a stream of the app";

/// What a new try of `step` on a stream of a running tap gave, after `before`. The first failure
/// is logged and kept; later ones add no line until a try works.
fn first_failure<T>(
    step: &'static str,
    before: Option<Result<T, TapError>>,
    tried: anyhow::Result<T>,
) -> Result<T, TapError> {
    tried.map_err(|error| match before {
        Some(Err(first)) => first,
        _ => not_started(step, &error),
    })
}

/// [`start_error`], with its cause logged.
pub(super) fn not_started(step: &'static str, error: &anyhow::Error) -> TapError {
    let (told, cause) = start_error(step, error);
    if let Some(cause) = cause {
        log::warn!("{cause}");
    }
    told
}

/// Why a tap whose `step` ended with `error` does not start, and the line for the log. A
/// [`TapError`] stays what it is and needs no line. Any other error is [`TapError::Failed`], with
/// the OS error code when there is one, else 0: it tells nothing about the app's processes.
fn start_error(step: &'static str, error: &anyhow::Error) -> (TapError, Option<String>) {
    if let Some(told) = error.downcast_ref::<TapError>() {
        return (told.clone(), None);
    }
    let status = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<std::io::Error>()?.raw_os_error())
        .unwrap_or(0);
    let cause = format!("could not {step}: {error:#}");
    (TapError::Failed { step, status }, Some(cause))
}

/// Starts a volume tap on `pids` towards the sink `output`, at `level` from the
/// start.
pub fn start_volume(
    hub: &Arc<Hub>,
    pids: &[crate::Pid],
    level: TapGain,
    output: &str,
) -> Result<Box<dyn VolumeTap>, TapError> {
    let output = super::source::checked_name(output).map_err(|_| TapError::NoOutputDevice)?;
    start(
        hub,
        pids,
        level,
        Kind::Volume {
            output: output.to_owned(),
        },
    )
}

pub fn start_meter(hub: &Arc<Hub>, pids: &[crate::Pid]) -> Result<Box<dyn VolumeTap>, TapError> {
    start(hub, pids, TapGain::centred(1.0), Kind::Meter)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::audio::meter::Recording;
    use crate::linux::audio::restore::tests::MemoryFile;
    use crate::linux::audio::server::tests::{sink_info, stream_info};
    use crate::linux::audio::server::{ServerInfo, Sink, Source, Subscription};

    #[test]
    fn no_error_of_the_sound_server_says_the_processes_are_gone() {
        use pulse_native::{Error, ServerError};
        use std::io::{self, ErrorKind};

        const REFUSED: i32 = 111;
        const STEP: &str = "read the app's streams";
        let mut errors: Vec<(Error, i32)> = vec![
            (Error::Io(io::Error::from_raw_os_error(REFUSED)), REFUSED),
            (Error::Io(io::Error::from_raw_os_error(13)), 13),
            (Error::Io(ErrorKind::TimedOut.into()), 0),
            (Error::Io(ErrorKind::PermissionDenied.into()), 0),
            (Error::Io(ErrorKind::NotFound.into()), 0),
            (Error::Broken(ErrorKind::BrokenPipe), 0),
            (Error::Protocol("a short packet".into()), 0),
            (Error::NoServer(Vec::new()), 0),
            (Error::NoServer(vec!["/run/pulse/native".into()]), 0),
            (Error::UnsupportedServer("tcp:sound".into()), 0),
            (Error::Auth(ServerError(1)), 0),
            (Error::StreamKilled, 0),
            (
                Error::Version {
                    server: 1,
                    minimum: 2,
                },
                0,
            ),
        ];
        errors.extend((0..=27).map(|code| (Error::Server(ServerError(code)), 0)));
        for (error, status) in errors {
            let detail = error.to_string();
            let error = anyhow::Error::from(error)
                .context("cannot reach the sound server")
                .context("cannot list the streams");
            let (told, cause) = start_error(STEP, &error);
            assert_eq!(told, TapError::Failed { step: STEP, status }, "{detail}");
            let cause = cause.unwrap();
            assert!(cause.contains(&detail), "{cause}");
            assert!(cause.contains("cannot list the streams"), "{cause}");
        }
    }

    #[test]
    fn a_reason_of_the_tap_itself_stays_and_adds_no_log_line() {
        for reason in [TapError::NoOutputDevice, TapError::ProcessesGone] {
            let plain = anyhow::Error::from(reason.clone());
            assert_eq!(start_error("x", &plain), (reason.clone(), None));
            let wrapped = plain.context("while placing the streams");
            assert_eq!(start_error("x", &wrapped), (reason, None));
        }
    }

    #[test]
    fn a_recording_that_cannot_start_keeps_its_first_error_until_one_starts() {
        let step = RECORD;
        let failed = |status| Err::<u8, _>(TapError::Failed { step, status });
        let os = std::io::Error::from_raw_os_error;
        let refused = || Err(anyhow::Error::from(os(111)).context("cannot reach the server"));
        let first_failure = |before, tried| first_failure(step, before, tried);

        assert_eq!(first_failure(None, Ok(7)), Ok(7));
        assert_eq!(first_failure(None, refused()), failed(111));
        assert_eq!(
            first_failure(None, level_thread(Err(os(11)))),
            failed(11),
            "no thread"
        );
        assert_eq!(
            first_failure(None, Err(anyhow::anyhow!("no monitor"))),
            failed(0),
            "no error code"
        );
        assert_eq!(
            first_failure(Some(failed(11)), refused()),
            failed(11),
            "said once: a later failure is not told again"
        );
        assert_eq!(first_failure(Some(failed(11)), Ok(7)), Ok(7), "recovered");
        assert_eq!(
            first_failure(Some(Ok(7)), refused()),
            failed(111),
            "a failure after a recording is a new one"
        );
    }

    /// Streams of process 42, the app Player, on the output `spk`. Setting a volume fails with the OS error
    /// `refuses` has for that stream; nothing can be recorded. Once `gone`, no stream can be read.
    /// While it `ignores`, a volume is taken without an error and never set. `calls` counts the
    /// volumes asked for.
    #[derive(Default)]
    struct VolumeServer {
        ignores: AtomicBool,
        calls: AtomicU64,
        volumes: Mutex<BTreeMap<u32, Vec<u32>>>,
        refuses: Mutex<BTreeMap<u32, i32>>,
        gone: AtomicBool,
    }

    impl Server for VolumeServer {
        fn info(&self) -> anyhow::Result<ServerInfo> {
            Ok(ServerInfo::default())
        }

        fn sinks(&self) -> anyhow::Result<Vec<Sink>> {
            Ok(vec![
                sink_info(53, "spk", &[1, 2], &[VOLUME_NORM; 2]).into(),
            ])
        }

        fn sources(&self) -> anyhow::Result<Vec<Source>> {
            Ok(Vec::new())
        }

        fn streams(&self) -> anyhow::Result<Vec<Stream>> {
            anyhow::ensure!(!self.gone.load(Ordering::SeqCst), "the server is gone");
            Ok(lock(&self.volumes)
                .iter()
                .map(|(index, volumes)| {
                    let info = stream_info(*index, 53, Some("42"), &[1, 2], volumes);
                    let mut stream = Stream::from(info);
                    let name = ("application.name".into(), "Player".into());
                    stream.properties.extend([name]);
                    stream
                })
                .collect())
        }

        fn call(&self, call: &Call) -> anyhow::Result<()> {
            let Call::StreamVolume { index, volumes } = call else {
                anyhow::bail!("unexpected call {call:?}");
            };
            if let Some(code) = lock(&self.refuses).get(index) {
                return Err(std::io::Error::from_raw_os_error(*code).into());
            }
            self.calls.fetch_add(1, Ordering::SeqCst);
            if !self.ignores.load(Ordering::SeqCst) {
                lock(&self.volumes).insert(*index, volumes.clone());
            }
            Ok(())
        }

        fn subscribe(&self) -> anyhow::Result<Subscription> {
            anyhow::bail!("not used")
        }

        fn record(&self, _: Recorded) -> anyhow::Result<Recording> {
            anyhow::bail!("not used")
        }
    }

    /// The worker of a volume tap on `server`, without its thread.
    fn volume_worker(server: &Arc<VolumeServer>, level: TapGain) -> Worker {
        let meter = Arc::new(TapMeter::at(level));
        let level = meter.level();
        Worker {
            hub: Arc::new(Hub::new(server.clone(), Box::new(MemoryFile::default()))),
            owner: restore::ORPHAN + 1,
            pids: vec![42],
            kind: Kind::Volume {
                output: "spk".into(),
            },
            meter,
            streams: BTreeMap::new(),
            output_index: None,
            applied: (
                level.gain.to_bits(),
                level.balance.to_bits(),
                level.relative,
            ),
            changed_at: None,
            recheck: false,
        }
    }

    #[test]
    fn a_running_tap_keeps_why_a_volume_could_not_be_set_until_one_is_set() {
        let server = Arc::new(VolumeServer::default());
        *lock(&server.volumes) = [(80, vec![VOLUME_NORM; 2]), (81, vec![VOLUME_NORM; 2])].into();
        *lock(&server.refuses) = [(80, 111)].into();
        let failed = |status| {
            Some(Err(TapError::Failed {
                step: SET_VOLUME,
                status,
            }))
        };
        let mut worker = volume_worker(&server, TapGain::centred(0.5));

        worker.refresh().unwrap();
        assert_eq!(worker.streams[&80].volume, failed(111), "a new stream");
        assert_eq!(worker.streams[&81].volume, Some(Ok(())), "the other one");
        assert_eq!(lock(&server.volumes)[&81], [raw_volume(0.5); 2]);

        lock(&server.refuses).insert(80, 32);
        worker.meter.set_level(0.25, false, 0.0);
        worker.apply_settings();
        assert_eq!(worker.streams[&80].volume, failed(111), "the first stays");
        assert_eq!(lock(&server.volumes)[&81], [raw_volume(0.25); 2]);

        lock(&server.refuses).clear();
        worker.meter.set_level(0.125, false, 0.0);
        worker.apply_settings();
        assert_eq!(worker.streams[&80].volume, Some(Ok(())), "set again");
        assert_eq!(lock(&server.volumes)[&80], [raw_volume(0.125); 2]);

        lock(&server.refuses).insert(80, 32);
        worker.meter.set_level(0.5, false, 0.0);
        worker.apply_settings();
        assert_eq!(worker.streams[&80].volume, failed(32), "a new failure");
    }

    #[test]
    fn a_relative_tap_keeps_why_a_volume_from_the_mixer_could_not_be_scaled() {
        const LOUD: u32 = 60000;
        let server = Arc::new(VolumeServer::default());
        *lock(&server.volumes) = [(80, vec![VOLUME_NORM; 2])].into();
        let silent = TapGain {
            relative: true,
            ..TapGain::centred(0.0)
        };
        let mut worker = volume_worker(&server, silent);
        worker.refresh().unwrap();
        assert_eq!(worker.streams[&80].volume, Some(Ok(())));

        lock(&server.volumes).insert(80, vec![LOUD; 2]);
        lock(&server.refuses).insert(80, 111);
        worker.refresh().unwrap();
        assert_eq!(
            worker.streams[&80].volume,
            Some(Err(TapError::Failed {
                step: SET_VOLUME,
                status: 111
            }))
        );
    }

    /// 61 % on the raw scale.
    const OWN: u32 = 40000;

    fn relative(gain: f32) -> TapGain {
        TapGain {
            relative: true,
            ..TapGain::centred(gain)
        }
    }

    /// A relative tap at `gain` on streams 80 and up, which have `volumes`; setting a volume on
    /// those in `refused` fails. It has taken them.
    fn relative_worker(volumes: &[u32], gain: f32, refused: &[u32]) -> (Arc<VolumeServer>, Worker) {
        let server = Arc::new(VolumeServer::default());
        *lock(&server.volumes) = (80..).zip(volumes.iter().map(|v| vec![*v; 2])).collect();
        *lock(&server.refuses) = refused.iter().map(|index| (*index, 111)).collect();
        let mut worker = volume_worker(&server, relative(gain));
        worker.refresh().unwrap();
        (server, worker)
    }

    /// Applies `gain`, then reads the streams once the write has settled.
    fn change_gain(worker: &mut Worker, gain: f32) {
        worker.meter.set_level(gain, true, 0.0);
        worker.apply_settings();
        read_again(worker);
    }

    /// Reads the streams once the writes have settled, and once more when the tap asks for it.
    fn read_again(worker: &mut Worker) {
        settle(worker);
        worker.refresh().unwrap();
        settle(worker);
        worker.read_once_settled();
    }

    fn settle(worker: &mut Worker) {
        worker.changed_at = None;
        for tracked in worker.streams.values_mut() {
            tracked.written_at = None;
        }
    }

    #[test]
    fn a_silent_app_put_back_to_its_own_volume_is_silenced_again() {
        for own in [1, 327, 328, OWN, VOLUME_NORM, 90000, VOLUME_MAX] {
            for from in [0.0, 0.125, 1.0] {
                let (server, mut worker) = relative_worker(&[own], from, &[]);
                change_gain(&mut worker, 0.0);
                for _ in 0..2 {
                    lock(&server.volumes).insert(80, vec![own; 2]);
                    read_again(&mut worker);
                    assert_eq!(lock(&server.volumes)[&80], [0; 2], "{own} from {from}");
                }
                assert_eq!(given_back(&server, worker), [own; 2], "{own} from {from}");
            }
        }
    }

    #[test]
    fn silence_of_the_person_after_the_own_volume_is_the_own_volume() {
        for ends in [false, true] {
            let (server, mut worker) = left_silent(2, true, &[81]);
            for volume in [OWN, 0] {
                lock(&server.volumes).insert(81, vec![volume; 2]);
                read_again(&mut worker);
            }
            if ends {
                lock(&server.volumes).remove(&81);
                read_again(&mut worker);
            }
            silence(&server, &mut worker, &[80, 81]);
            let new = before_of_a_new_stream(&server, &mut worker, 0);
            assert_eq!(new, [0; 2], "{ends}");
            assert_eq!(given_back(&server, worker), [OWN; 2], "{ends}");
            if !ends {
                assert_eq!(lock(&server.volumes)[&81], [0; 2]);
            }
        }
    }

    #[test]
    fn silence_of_the_person_while_the_tap_cannot_silence_is_the_own_volume() {
        for raised in [OWN / 4, OWN] {
            let (server, mut worker) = relative_worker(&[OWN], 0.0, &[]);
            lock(&server.refuses).insert(80, 111);
            for volume in [raised, 0] {
                lock(&server.volumes).insert(80, vec![volume; 2]);
                read_again(&mut worker);
            }
            assert_eq!(given_back(&server, worker), [0; 2], "raised to {raised}");
        }
    }

    /// A tap at silence on a stream the person put back to [`OWN`], `ms` after the tap's last
    /// write there, a gain change or not; read once. `None` when a read meant to come before the
    /// settling time came too late.
    fn put_back_after(ms: u64, by_gain: bool) -> Option<(Arc<VolumeServer>, Worker)> {
        let from = if by_gain { 0.125 } else { 0.0 };
        let (server, mut worker) = relative_worker(&[OWN], from, &[]);
        if by_gain {
            settle(&mut worker);
            worker.meter.set_level(0.0, true, 0.0);
            worker.apply_settings();
        } else {
            read_again(&mut worker);
            lock(&server.volumes).insert(80, vec![OWN; 2]);
            settle(&mut worker);
            worker.refresh().unwrap();
        }
        let set_written = |worker: &mut Worker, written| {
            if by_gain {
                worker.changed_at = written;
            } else {
                worker.streams.get_mut(&80).unwrap().written_at = written;
            }
        };
        let later = Instant::now() + Duration::from_secs(60);
        set_written(&mut worker, Some(later));
        worker.refresh().unwrap();
        assert_eq!(lock(&server.volumes)[&80], [0; 2]);
        lock(&server.volumes).insert(80, vec![OWN; 2]);
        let written = Instant::now().checked_sub(Duration::from_millis(ms));
        set_written(&mut worker, written);
        worker.refresh().unwrap();
        let in_time = Duration::from_millis(ms) >= SETTLING || written?.elapsed() < SETTLING;
        in_time.then_some((server, worker))
    }

    #[test]
    fn the_volume_before_the_last_write_is_the_persons_from_the_settling_time_on() {
        for (ms, now) in [(0, OWN), (149, OWN), (150, 0), (151, 0)] {
            for by_gain in [false, true] {
                let case = format!("{ms} ms, by gain {by_gain}");
                let (server, mut worker) = (0..1000)
                    .find_map(|_| put_back_after(ms, by_gain))
                    .expect("a read in time");
                assert_eq!(lock(&server.volumes)[&80], [now; 2], "{case}");
                assert!(worker.recheck, "read again once settled: {case}");
                read_again(&mut worker);
                assert_eq!(lock(&server.volumes)[&80], [0; 2], "{case}");
                assert_eq!(given_back(&server, worker), [OWN; 2], "{case}");
            }
        }
    }

    /// The write on stream 80 has not settled, the one on 81 has.
    fn only_81_settled(worker: &mut Worker) {
        settle(worker);
        let later = Instant::now() + Duration::from_secs(60);
        worker.streams.get_mut(&80).unwrap().written_at = Some(later);
    }

    #[test]
    fn the_settling_time_is_one_per_stream() {
        let (server, mut worker) = relative_worker(&[OWN, OWN], 0.0, &[]);
        read_again(&mut worker);
        for only_81 in [false, true] {
            assert_eq!(lock(&server.volumes)[&80], [0; 2]);
            assert_eq!(lock(&server.volumes)[&81], [0; 2]);
            *lock(&server.volumes) = [(80, vec![OWN; 2]), (81, vec![OWN; 2])].into();
            if only_81 {
                only_81_settled(&mut worker);
            }
            worker.refresh().unwrap();
            if !only_81 {
                let later = Instant::now() + Duration::from_secs(60);
                for tracked in worker.streams.values_mut() {
                    tracked.written_at = Some(later);
                }
                worker.refresh().unwrap();
            }
        }
        assert_eq!(lock(&server.volumes)[&80], [OWN; 2]);
        assert_eq!(lock(&server.volumes)[&81], [0; 2]);
        read_again(&mut worker);
        assert_eq!(lock(&server.volumes)[&80], [0; 2]);
        assert_eq!(given_back(&server, worker), [OWN; 2]);
        assert_eq!(lock(&server.volumes)[&81], [OWN; 2]);
    }

    #[test]
    fn a_failed_volume_is_waited_for_on_each_stream_until_its_own_write_settled() {
        const RAISED: u32 = OWN / 4;
        let (server, mut worker) = relative_worker(&[OWN, OWN], 0.0, &[]);
        *lock(&server.refuses) = [(80, 111), (81, 111)].into();
        *lock(&server.volumes) = [(80, vec![RAISED; 2]), (81, vec![RAISED; 2])].into();
        settle(&mut worker);
        worker.refresh().unwrap();
        assert!(worker.recheck, "no gain changed, and still read again");
        only_81_settled(&mut worker);
        worker.refresh().unwrap();
        *lock(&server.volumes) = [(80, vec![0; 2]), (81, vec![0; 2])].into();
        only_81_settled(&mut worker);
        worker.refresh().unwrap();
        read_again(&mut worker);
        assert_eq!(given_back(&server, worker), [RAISED; 2], "set by the tap");
        assert_eq!(lock(&server.volumes)[&81], [0; 2], "by the person");
    }

    #[test]
    fn the_same_volume_picked_twice_is_lowered_twice() {
        const PICKED: u32 = 36000;
        let (server, mut worker) = relative_worker(&[OWN], 0.125, &[]);
        for _ in 0..3 {
            lock(&server.volumes).insert(80, vec![PICKED; 2]);
            read_again(&mut worker);
            assert_eq!(lock(&server.volumes)[&80], [VOLUME_NORM / 2; 2]);
        }
        assert_eq!(given_back(&server, worker), [VOLUME_NORM; 2]);
    }

    #[test]
    fn a_volume_set_later_than_the_settled_read_counts_as_the_persons() {
        for (late, back) in [(false, OWN), (true, OWN / 2)] {
            let (server, mut worker) = relative_worker(&[OWN], 0.125, &[]);
            failed_gain(&server, &mut worker, (QUARTER, true), None);
            if late {
                read_again(&mut worker);
            }
            lock(&server.volumes).insert(80, vec![OWN / 4; 2]);
            read_again(&mut worker);
            assert_eq!(given_back(&server, worker), [back; 2], "late {late}");
        }
    }

    #[test]
    fn silence_of_the_person_after_a_settled_failed_silence_is_theirs() {
        let (server, mut worker) = relative_worker(&[OWN], 0.125, &[]);
        silence(&server, &mut worker, &[80]);
        read_again(&mut worker);
        lock(&server.volumes).insert(80, vec![0; 2]);
        read_again(&mut worker);
        let new = before_of_a_new_stream(&server, &mut worker, 0);
        assert_eq!(new, [0; 2]);
    }

    #[test]
    fn a_stream_that_never_takes_the_volume_is_not_set_without_end() {
        for gain in [0.0, 0.125] {
            let server = Arc::new(VolumeServer::default());
            lock(&server.volumes).insert(80, vec![OWN; 2]);
            server.ignores.store(true, Ordering::SeqCst);
            let mut worker = volume_worker(&server, relative(gain));
            for _ in 0..6 {
                read_again(&mut worker);
            }
            assert!(!worker.recheck);
            let calls = server.calls.load(Ordering::SeqCst);
            assert!(calls <= 2, "{calls} calls at {gain}");
            assert_eq!(given_back(&server, worker), [OWN; 2]);
        }
    }

    /// Ends the tap on a server that sets volumes again; the volume stream 80 has then.
    fn given_back(server: &VolumeServer, worker: Worker) -> Vec<u32> {
        lock(&server.refuses).clear();
        drop(worker);
        lock(&server.volumes)[&80].clone()
    }

    #[test]
    fn a_volume_that_could_not_be_set_is_no_change_in_the_mixer() {
        for own in [0, 1, 327, OWN, VOLUME_NORM, 90000, VOLUME_MAX] {
            for gain in [0.5, 0.0, 0.04, 1.0, 2.0] {
                let (server, mut worker) = relative_worker(&[own], gain, &[80]);
                read_again(&mut worker);
                read_again(&mut worker);
                assert_eq!(given_back(&server, worker), [own; 2], "{own} × {gain}");
            }
        }
    }

    #[test]
    fn a_volume_set_after_a_failed_one_lowers_from_the_own_volume() {
        let (server, mut worker) = relative_worker(&[OWN], 0.5, &[80]);
        read_again(&mut worker);
        lock(&server.refuses).clear();
        change_gain(&mut worker, 0.125);
        assert_eq!(lock(&server.volumes)[&80], [OWN / 2; 2]);
        assert_eq!(worker.streams[&80].volume, Some(Ok(())));
        read_again(&mut worker);
        assert_eq!(given_back(&server, worker), [OWN; 2]);
    }

    #[test]
    fn no_number_of_failed_volumes_changes_the_own_volume() {
        for set_first in [false, true] {
            let refused: &[u32] = if set_first { &[] } else { &[80] };
            let (server, mut worker) = relative_worker(&[OWN], 0.125, refused);
            lock(&server.refuses).insert(80, 111);
            for gain in [0.5, 0.25, 0.0, 1.0, 0.5] {
                change_gain(&mut worker, gain);
                read_again(&mut worker);
            }
            let left = if set_first { OWN / 2 } else { OWN };
            assert_eq!(lock(&server.volumes)[&80], [left; 2]);
            assert_eq!(given_back(&server, worker), [OWN; 2], "{set_first}");
        }
    }

    #[test]
    fn a_change_in_the_mixer_counts_from_the_volume_really_set() {
        const CHANGED: u32 = 10000;
        for (set_first, own) in [(false, CHANGED), (true, 2 * CHANGED)] {
            for still_refused in [false, true] {
                let refused: &[u32] = if set_first { &[] } else { &[80] };
                let (server, mut worker) = relative_worker(&[OWN], 0.125, refused);
                lock(&server.refuses).insert(80, 111);
                change_gain(&mut worker, 0.5);

                lock(&server.volumes).insert(80, vec![CHANGED; 2]);
                if !still_refused {
                    lock(&server.refuses).clear();
                }
                read_again(&mut worker);
                read_again(&mut worker);
                let now = if still_refused {
                    CHANGED
                } else {
                    scaled_volume(own, 0.5)
                };
                let case = format!("set first {set_first}, still refused {still_refused}");
                assert_eq!(lock(&server.volumes)[&80], [now; 2], "{case}");
                assert_eq!(given_back(&server, worker), [own; 2], "{case}");
            }
        }
    }

    #[test]
    fn a_change_in_the_mixer_with_no_failure_becomes_the_own_volume() {
        let (server, mut worker) = relative_worker(&[OWN], 0.125, &[]);
        read_again(&mut worker);
        assert_eq!(lock(&server.volumes)[&80], [OWN / 2; 2]);
        lock(&server.volumes).insert(80, vec![OWN / 4; 2]);
        read_again(&mut worker);
        assert_eq!(lock(&server.volumes)[&80], [OWN / 4; 2]);
        assert_eq!(given_back(&server, worker), [OWN / 2; 2]);
    }

    #[test]
    fn a_failed_volume_of_one_stream_leaves_the_other_stream_alone() {
        const OTHER: u32 = 30000;
        let (server, mut worker) = relative_worker(&[OWN, OTHER], 0.125, &[80]);
        read_again(&mut worker);
        assert_eq!(lock(&server.volumes)[&80], [OWN; 2]);
        assert_eq!(lock(&server.volumes)[&81], [OTHER / 2; 2]);
        lock(&server.volumes).insert(81, vec![OTHER / 4; 2]);
        read_again(&mut worker);
        assert_eq!(given_back(&server, worker), [OWN; 2]);
        assert_eq!(lock(&server.volumes)[&81], [OTHER / 2; 2]);
    }

    #[test]
    fn a_volume_set_although_its_answer_failed_counts_as_set() {
        let (server, mut worker) = relative_worker(&[OWN], 0.125, &[80]);
        lock(&server.volumes).insert(80, vec![OWN / 2; 2]);
        read_again(&mut worker);
        assert_eq!(worker.streams[&80].volume, Some(Ok(())));
        lock(&server.volumes).insert(80, vec![OWN / 4; 2]);
        read_again(&mut worker);
        assert_eq!(given_back(&server, worker), [OWN / 2; 2]);
    }

    /// A gain that scales [`OWN`] to three quarters of it.
    const THREE_QUARTERS: f32 = 0.421_875;
    /// A gain that scales [`OWN`] to a quarter of it.
    const QUARTER: f32 = 0.015_625;

    /// Sets `gain`, `relative` or not, on a server that answers with an error for stream 80,
    /// which gets the volume all the same when `really` has one. Nothing is read.
    fn failed_gain(
        server: &VolumeServer,
        worker: &mut Worker,
        (gain, relative): (f32, bool),
        really: Option<u32>,
    ) {
        lock(&server.refuses).insert(80, 111);
        worker.meter.set_level(gain, relative, 0.0);
        worker.apply_settings();
        if let Some(volume) = really {
            lock(&server.volumes).insert(80, vec![volume; 2]);
        }
    }

    #[test]
    fn the_first_of_two_volumes_whose_answers_failed_is_no_change_in_the_mixer() {
        for streams in [1, 2] {
            let (server, mut worker) = relative_worker(&vec![OWN; streams], 0.125, &[]);
            let first = Some(OWN * 3 / 4);
            failed_gain(&server, &mut worker, (THREE_QUARTERS, true), first);
            failed_gain(&server, &mut worker, (QUARTER, true), None);
            read_again(&mut worker);
            assert!(matches!(worker.streams[&80].volume, Some(Err(_))));
            read_again(&mut worker);
            assert_eq!(lock(&server.volumes)[&80], [OWN * 3 / 4; 2], "{streams}");
            if streams == 2 {
                assert_eq!(lock(&server.volumes)[&81], [OWN / 4; 2]);
            }
            assert_eq!(given_back(&server, worker), [OWN; 2], "{streams}");
            for volumes in lock(&server.volumes).values() {
                assert_eq!(*volumes, [OWN; 2], "{streams}");
            }
        }
    }

    #[test]
    fn any_of_the_volumes_whose_answers_failed_is_no_change_in_the_mixer() {
        const TRIED: [(f32, u32); 4] = [
            (THREE_QUARTERS, OWN * 3 / 4),
            (0.0, 0),
            (1.0, OWN),
            (QUARTER, OWN / 4),
        ];
        for (_, set) in TRIED {
            let (server, mut worker) = relative_worker(&[OWN], 0.125, &[]);
            for (gain, volume) in TRIED {
                let really = (volume == set).then_some(set);
                failed_gain(&server, &mut worker, (gain, true), really);
            }
            read_again(&mut worker);
            assert_eq!(lock(&server.volumes)[&80], [set; 2]);
            assert_eq!(given_back(&server, worker), [OWN; 2], "volume {set}");
        }
    }

    #[test]
    fn two_failed_volumes_around_the_settling_time_leave_the_own_volume() {
        for apart in [149, 150, 151] {
            for read_between in [false, true] {
                for really in [None, Some(OWN * 3 / 4)] {
                    let (server, mut worker) = relative_worker(&[OWN], 0.125, &[]);
                    failed_gain(&server, &mut worker, (THREE_QUARTERS, true), really);
                    worker.changed_at = Instant::now().checked_sub(Duration::from_millis(apart));
                    if read_between {
                        worker.refresh().unwrap();
                    }
                    failed_gain(&server, &mut worker, (QUARTER, true), None);
                    worker.refresh().unwrap();
                    read_again(&mut worker);
                    let case = format!("{apart} ms, read {read_between}, set {really:?}");
                    let left = really.unwrap_or(OWN / 2);
                    assert_eq!(lock(&server.volumes)[&80], [left; 2], "{case}");
                    assert_eq!(given_back(&server, worker), [OWN; 2], "{case}");
                }
            }
        }
    }

    #[test]
    fn a_volume_that_works_after_a_failed_one_lowers_from_the_own_volume() {
        for first_fails in [false, true] {
            let (server, mut worker) = relative_worker(&[OWN], 0.125, &[]);
            if first_fails {
                let first = Some(OWN * 3 / 4);
                failed_gain(&server, &mut worker, (THREE_QUARTERS, true), first);
                lock(&server.refuses).clear();
            } else {
                worker.meter.set_level(THREE_QUARTERS, true, 0.0);
                worker.apply_settings();
            }
            change_gain(&mut worker, QUARTER);
            assert_eq!(worker.streams[&80].volume, Some(Ok(())));
            assert_eq!(lock(&server.volumes)[&80], [OWN / 4; 2], "{first_fails}");

            lock(&server.volumes).insert(80, vec![OWN / 8; 2]);
            read_again(&mut worker);
            assert_eq!(given_back(&server, worker), [OWN / 2; 2], "{first_fails}");
        }
    }

    #[test]
    fn a_change_in_the_mixer_between_two_failed_volumes_counts() {
        const CHANGED: u32 = 12000;
        for still_refused in [false, true] {
            let (server, mut worker) = relative_worker(&[OWN], 0.125, &[]);
            failed_gain(&server, &mut worker, (THREE_QUARTERS, true), Some(CHANGED));
            failed_gain(&server, &mut worker, (QUARTER, true), None);
            if !still_refused {
                lock(&server.refuses).clear();
            }
            read_again(&mut worker);
            let now = if still_refused { CHANGED } else { CHANGED / 2 };
            assert_eq!(lock(&server.volumes)[&80], [now; 2], "{still_refused}");
            assert_eq!(given_back(&server, worker), [2 * CHANGED; 2]);
        }
    }

    #[test]
    fn a_change_in_the_mixer_counts_from_the_failed_volume_really_set() {
        let (server, mut worker) = relative_worker(&[OWN], 0.125, &[]);
        let first = Some(OWN * 3 / 4);
        failed_gain(&server, &mut worker, (THREE_QUARTERS, true), first);
        failed_gain(&server, &mut worker, (QUARTER, true), None);
        read_again(&mut worker);
        lock(&server.volumes).insert(80, vec![OWN * 3 / 8; 2]);
        read_again(&mut worker);
        assert_eq!(given_back(&server, worker), [OWN / 2; 2]);
    }

    #[test]
    fn a_settled_read_ends_the_wait_for_a_volume_whose_answer_failed() {
        for (gain, picked, own) in [(THREE_QUARTERS, OWN * 3 / 4, OWN * 3 / 2), (0.0, 0, 0)] {
            let (server, mut worker) = relative_worker(&[OWN], 0.125, &[]);
            assert!(!worker.recheck);
            failed_gain(&server, &mut worker, (gain, true), None);
            failed_gain(&server, &mut worker, (QUARTER, true), None);
            assert!(worker.recheck, "read again without an event");
            read_again(&mut worker);
            assert!(!worker.recheck);
            lock(&server.volumes).insert(80, vec![picked; 2]);
            read_again(&mut worker);
            assert_eq!(given_back(&server, worker), [own; 2], "the person's");
        }
    }

    #[test]
    fn a_failed_volume_is_looked_for_once_when_the_writes_have_settled() {
        for gone in [false, true] {
            let (server, mut worker) = relative_worker(&[OWN], 0.125, &[]);
            failed_gain(&server, &mut worker, (QUARTER, true), Some(OWN / 4));
            server.gone.store(gone, Ordering::SeqCst);
            worker.changed_at = Some(Instant::now() + Duration::from_secs(60));
            worker.read_once_settled();
            assert!(worker.recheck, "not settled yet");
            assert!(matches!(worker.streams[&80].volume, Some(Err(_))));

            worker.changed_at = None;
            worker.read_once_settled();
            assert!(!worker.recheck, "gone {gone}");
            assert_eq!(worker.streams[&80].volume.as_ref().unwrap().is_ok(), !gone);

            server.gone.store(false, Ordering::SeqCst);
            read_again(&mut worker);
            assert_eq!(worker.streams[&80].volume, Some(Ok(())), "gone {gone}");
            assert_eq!(given_back(&server, worker), [OWN; 2], "gone {gone}");
        }
    }

    #[test]
    fn silence_whose_answer_failed_stays_known_after_a_refused_volume() {
        for (early, really, before) in [
            (false, true, VOLUME_NORM),
            (true, true, VOLUME_NORM),
            (false, false, 0),
            (true, false, 0),
        ] {
            for relative in [false, true] {
                let (server, mut worker) = relative_worker(&[OWN], 0.125, &[]);
                failed_gain(&server, &mut worker, (0.0, false), really.then_some(0));
                failed_gain(&server, &mut worker, (0.125, relative), None);
                if early {
                    read_while_settling(&mut worker);
                }
                read_again(&mut worker);
                silence(&server, &mut worker, &[80]);
                let new = before_of_a_new_stream(&server, &mut worker, 0);
                let case = format!("early {early}, set {really}, relative {relative}");
                assert_eq!(new, [before; 2], "{case}");
                assert_eq!(given_back(&server, worker), [OWN; 2], "{case}");
            }
        }
    }

    #[test]
    fn a_new_stream_at_the_first_of_two_failed_volumes_gets_the_own_volume() {
        for early in [false, true] {
            let (server, mut worker) = relative_worker(&[OWN], 0.125, &[]);
            let first = Some(OWN * 3 / 4);
            failed_gain(&server, &mut worker, (THREE_QUARTERS, true), first);
            failed_gain(&server, &mut worker, (QUARTER, true), None);
            lock(&server.volumes).insert(82, vec![OWN * 3 / 4; 2]);
            if early {
                read_while_settling(&mut worker);
            }
            read_again(&mut worker);
            assert_eq!(lock(&server.volumes)[&82], [OWN / 4; 2], "{early}");
            assert_eq!(given_back(&server, worker), [OWN; 2], "{early}");
            assert_eq!(lock(&server.volumes)[&82], [OWN; 2], "{early}");
        }
    }

    #[test]
    fn an_absolute_volume_that_could_not_be_set_keeps_what_the_stream_has() {
        let (server, mut worker) = relative_worker(&[OWN], 0.125, &[]);
        let listed = |worker: &Worker| {
            let ledger = lock(&worker.hub.ledger);
            ledger.get(80).unwrap().lowered.clone()
        };
        lock(&server.refuses).insert(80, 111);
        for gain in [1.0, 0.5] {
            worker.meter.set_level(gain, false, 0.0);
            worker.apply_settings();
            assert_eq!(listed(&worker), [OWN / 2; 2], "still lowered");
        }
        lock(&server.refuses).clear();
        worker.meter.set_level(0.125, false, 0.0);
        worker.apply_settings();
        assert!(listed(&worker).is_empty(), "the user's own");

        lock(&server.volumes).insert(80, vec![OWN; 2]);
        read_again(&mut worker);
        lock(&server.refuses).insert(80, 111);
        change_gain(&mut worker, 0.5);
        assert_eq!(listed(&worker), [OWN; 2], "changed while absolute");
        assert_eq!(given_back(&server, worker), [OWN; 2]);
    }

    #[test]
    fn the_factors_between_two_volumes_are_one_per_channel() {
        assert_eq!(factors_between(&[OWN, 0], &[OWN / 2, 7]), [0.5, 0.0]);
        assert_eq!(factors_between(&[OWN], &[OWN, OWN / 4]), [1.0, 0.25]);
        assert_eq!(factors_between(&[OWN, OWN / 2], &[0]), [0.0]);
        assert_eq!(factors_between(&[], &[VOLUME_NORM]), [1.0]);
        assert!(factors_between(&[OWN], &[]).is_empty());
    }

    #[test]
    fn a_stream_that_ends_after_a_failed_volume_is_remembered_at_the_one_it_had() {
        let (server, mut worker) = relative_worker(&[OWN], 0.125, &[]);
        lock(&server.refuses).insert(80, 111);
        change_gain(&mut worker, 0.5);
        lock(&server.volumes).clear();
        read_again(&mut worker);
        assert!(worker.streams.is_empty());

        lock(&server.volumes).insert(80, vec![OWN / 2; 2]);
        read_again(&mut worker);
        assert_eq!(given_back(&server, worker), [OWN; 2]);
    }

    /// Applies silence that is the volume itself, not relative; setting it on `refused` fails.
    fn silence(server: &VolumeServer, worker: &mut Worker, refused: &[u32]) {
        *lock(&server.refuses) = refused.iter().map(|index| (*index, 111)).collect();
        worker.meter.set_level(0.0, false, 0.0);
        worker.apply_settings();
    }

    /// Lets stream 82 start with `volume`; the volume before that the tap notes for it.
    fn before_of_a_new_stream(server: &VolumeServer, worker: &mut Worker, volume: u32) -> Vec<u32> {
        lock(&server.volumes).insert(82, vec![volume; 2]);
        read_again(worker);
        let ledger = lock(&worker.hub.ledger);
        ledger.get(82).unwrap().volumes.clone()
    }

    #[test]
    fn silence_set_on_any_stream_of_an_app_is_not_the_own_volume_of_its_next() {
        for (refused, before) in [
            (&[][..], VOLUME_NORM),
            (&[80][..], VOLUME_NORM),
            (&[81][..], VOLUME_NORM),
            (&[80, 81][..], 0),
        ] {
            for was_relative in [true, false] {
                let (server, mut worker) = relative_worker(&[OWN, OWN], 0.125, &[]);
                if !was_relative {
                    worker.meter.set_level(0.125, false, 0.0);
                    worker.apply_settings();
                }
                silence(&server, &mut worker, refused);
                let case = format!("refused {refused:?}, was relative {was_relative}");
                let new = before_of_a_new_stream(&server, &mut worker, 0);
                assert_eq!(new, [before; 2], "{case}");
                assert_eq!(given_back(&server, worker), [OWN; 2], "{case}");
                assert_eq!(lock(&server.volumes)[&81], [OWN; 2], "{case}");
                assert_eq!(lock(&server.volumes)[&82], [before; 2], "{case}");
            }
        }
    }

    #[test]
    fn silence_stays_known_when_the_stream_that_refused_it_ends() {
        for (refused, before) in [(&[81][..], VOLUME_NORM), (&[80, 81][..], 0)] {
            let (server, mut worker) = relative_worker(&[OWN, OWN], 0.125, &[]);
            silence(&server, &mut worker, refused);
            lock(&server.volumes).remove(&81);
            read_again(&mut worker);
            assert!(!worker.streams.contains_key(&81));
            let new = before_of_a_new_stream(&server, &mut worker, 0);
            assert_eq!(new, [before; 2], "{refused:?}");
        }
    }

    #[test]
    fn a_new_stream_at_the_volume_silence_did_not_replace_has_the_own_volume() {
        for refused in [&[81][..], &[80, 81][..]] {
            let (server, mut worker) = relative_worker(&[OWN, OWN], 0.125, &[]);
            silence(&server, &mut worker, refused);
            let new = before_of_a_new_stream(&server, &mut worker, OWN / 2);
            assert_eq!(new, [OWN; 2], "{refused:?}");
        }
    }

    #[test]
    fn a_new_stream_before_the_next_write_keeps_its_volume_through_that_write() {
        let (server, mut worker) = relative_worker(&[OWN, OWN], 0.125, &[]);
        silence(&server, &mut worker, &[81]);
        before_of_a_new_stream(&server, &mut worker, 0);
        lock(&server.refuses).clear();
        change_gain(&mut worker, 0.125);
        assert_eq!(lock(&server.volumes)[&81], [OWN / 2; 2]);
        assert_eq!(given_back(&server, worker), [OWN; 2]);
        assert_eq!(lock(&server.volumes)[&81], [OWN; 2]);
        assert_eq!(lock(&server.volumes)[&82], [VOLUME_NORM; 2]);
    }

    #[test]
    fn a_relative_volume_that_could_not_replace_silence_leaves_the_own_volume_known() {
        for refused in [&[][..], &[80][..], &[81][..], &[80, 81][..]] {
            let (server, mut worker) = relative_worker(&[OWN, OWN], 0.125, &[]);
            silence(&server, &mut worker, &[]);
            *lock(&server.refuses) = refused.iter().map(|index| (*index, 111)).collect();
            change_gain(&mut worker, 0.125);
            let volume = if refused.is_empty() { OWN / 2 } else { 0 };
            let new = before_of_a_new_stream(&server, &mut worker, volume);
            assert_eq!(new, [OWN; 2], "{refused:?}");
            assert_eq!(given_back(&server, worker), [OWN; 2], "{refused:?}");
            assert_eq!(lock(&server.volumes)[&81], [OWN; 2], "{refused:?}");
        }
    }

    #[test]
    fn silence_that_was_there_before_the_refused_one_stays_the_own_volume() {
        let (server, mut worker) = relative_worker(&[OWN], 0.125, &[]);
        worker.meter.set_level(0.5, false, 0.0);
        worker.apply_settings();
        lock(&server.volumes).insert(80, vec![0; 2]);
        read_again(&mut worker);
        silence(&server, &mut worker, &[80]);
        read_again(&mut worker);
        let new = before_of_a_new_stream(&server, &mut worker, 0);
        assert_eq!(new, [0; 2], "the person silenced the app");
    }

    /// Absolute silence set on `count` streams from 80 up, then an audible gain, `relative` or
    /// not, that fails on `refused`, both read once settled.
    fn left_silent(count: usize, relative: bool, refused: &[u32]) -> (Arc<VolumeServer>, Worker) {
        let (server, mut worker) = relative_worker(&vec![OWN; count], 0.125, &[]);
        silence(&server, &mut worker, &[]);
        read_again(&mut worker);
        *lock(&server.refuses) = refused.iter().map(|index| (*index, 111)).collect();
        worker.meter.set_level(0.125, relative, 0.0);
        worker.apply_settings();
        read_again(&mut worker);
        (server, worker)
    }

    #[test]
    fn silence_left_on_one_stream_stays_known_after_a_second_failure() {
        for relative in [false, true] {
            let (server, mut worker) = left_silent(2, relative, &[81]);
            silence(&server, &mut worker, &[80, 81]);
            assert_eq!(lock(&server.volumes)[&81], [0; 2], "silent by the tap");
            let new = before_of_a_new_stream(&server, &mut worker, 0);
            assert_eq!(given_back(&server, worker), [OWN; 2], "{relative}");
            assert_eq!(lock(&server.volumes)[&81], [OWN; 2], "{relative}");
            assert_eq!(new, [VOLUME_NORM; 2], "{relative}");
        }
    }

    #[test]
    fn silence_left_on_any_of_three_streams_stays_known() {
        for refused in [
            &[80][..],
            &[81][..],
            &[82][..],
            &[80, 81][..],
            &[81, 82][..],
            &[80, 81, 82][..],
        ] {
            let (server, mut worker) = left_silent(3, false, refused);
            silence(&server, &mut worker, &[80, 81, 82]);
            lock(&server.volumes).insert(83, vec![0; 2]);
            read_again(&mut worker);
            assert_eq!(given_back(&server, worker), [OWN; 2], "{refused:?}");
            assert_eq!(lock(&server.volumes)[&81], [OWN; 2], "{refused:?}");
            assert_eq!(lock(&server.volumes)[&82], [OWN; 2], "{refused:?}");
            assert_eq!(lock(&server.volumes)[&83], [VOLUME_NORM; 2], "{refused:?}");
        }
    }

    #[test]
    fn silence_left_on_a_stream_stays_known_when_a_stream_ends() {
        for relative in [false, true] {
            for ends in [80, 81] {
                let (server, mut worker) = left_silent(2, relative, &[81]);
                lock(&server.volumes).remove(&ends);
                read_again(&mut worker);
                silence(&server, &mut worker, &[80, 81]);
                lock(&server.volumes).insert(83, vec![0; 2]);
                read_again(&mut worker);
                let case = format!("{ends} ends, relative {relative}");
                lock(&server.refuses).clear();
                drop(worker);
                let before = if relative && ends == 81 {
                    OWN
                } else {
                    VOLUME_NORM
                };
                assert_eq!(lock(&server.volumes)[&83], [before; 2], "{case}");
            }
        }
    }

    #[test]
    fn silence_of_the_person_on_a_stream_the_tap_left_silent_is_the_own_volume() {
        for (relative, raised, ends) in [
            (false, 1, false),
            (false, OWN / 4, false),
            (false, OWN / 4, true),
            (false, OWN, false),
            (true, 1, false),
            (true, OWN / 4, false),
            (true, OWN / 4, true),
            (true, OWN, false),
        ] {
            let (server, mut worker) = left_silent(2, relative, &[81]);
            for volume in [raised, 0] {
                lock(&server.volumes).insert(81, vec![volume; 2]);
                read_again(&mut worker);
            }
            if ends {
                lock(&server.volumes).remove(&81);
                read_again(&mut worker);
            }
            silence(&server, &mut worker, &[80, 81]);
            let new = before_of_a_new_stream(&server, &mut worker, 0);
            let case = format!("relative {relative}, raised to {raised}, ends {ends}");
            assert_eq!(new, [0; 2], "{case}");
        }
    }

    #[test]
    fn an_older_volume_read_early_does_not_hide_the_silence_left_on_a_stream() {
        let (server, mut worker) = relative_worker(&[OWN, OWN], 0.125, &[]);
        silence(&server, &mut worker, &[]);
        lock(&server.refuses).insert(81, 111);
        worker.meter.set_level(0.125, false, 0.0);
        worker.apply_settings();
        lock(&server.volumes).insert(81, vec![raw_volume(0.125); 2]);
        read_while_settling(&mut worker);
        lock(&server.volumes).insert(81, vec![0; 2]);
        read_again(&mut worker);
        silence(&server, &mut worker, &[80, 81]);
        let new = before_of_a_new_stream(&server, &mut worker, 0);
        assert_eq!(new, [VOLUME_NORM; 2]);
    }

    #[test]
    fn silence_left_on_the_only_stream_stays_known_after_a_second_failure() {
        for relative in [false, true] {
            let (server, mut worker) = left_silent(1, relative, &[80]);
            silence(&server, &mut worker, &[80]);
            let new = before_of_a_new_stream(&server, &mut worker, 0);
            assert_eq!(new, [VOLUME_NORM; 2], "{relative}");
            assert_eq!(given_back(&server, worker), [OWN; 2], "{relative}");
        }
    }

    #[test]
    fn silence_set_although_its_answer_failed_counts_as_set() {
        for was_relative in [true, false] {
            let (server, mut worker) = relative_worker(&[OWN], 0.125, &[]);
            if !was_relative {
                worker.meter.set_level(0.125, false, 0.0);
                worker.apply_settings();
            }
            silence(&server, &mut worker, &[80]);
            lock(&server.volumes).insert(80, vec![0; 2]);
            let new = before_of_a_new_stream(&server, &mut worker, 0);
            assert_eq!(new, [VOLUME_NORM; 2], "was relative {was_relative}");
            assert_eq!(worker.streams[&80].volume, Some(Ok(())));
            assert_eq!(given_back(&server, worker), [OWN; 2]);
        }
    }

    /// Reads the streams so soon after a gain change that a read may show an older volume.
    fn read_while_settling(worker: &mut Worker) {
        worker.changed_at = Some(Instant::now() + Duration::from_secs(60));
        worker.refresh().unwrap();
    }

    #[test]
    fn a_new_stream_right_after_a_volume_whose_answer_failed_gets_the_own_volume() {
        for (was_relative, gain, now_relative, set, before) in [
            (true, 0.0, false, 0, VOLUME_NORM),
            (false, 0.0, false, 0, VOLUME_NORM),
            (true, 0.0, true, 0, OWN),
            (true, 0.421_875, true, OWN * 3 / 4, OWN),
        ] {
            let case = format!("{was_relative} to {now_relative}, gain {gain}");
            let (server, mut worker) = relative_worker(&[OWN], 0.125, &[]);
            if !was_relative {
                worker.meter.set_level(0.125, false, 0.0);
                worker.apply_settings();
            }
            lock(&server.refuses).insert(80, 111);
            worker.meter.set_level(gain, now_relative, 0.0);
            worker.apply_settings();
            lock(&server.volumes).insert(80, vec![set; 2]);
            lock(&server.volumes).insert(82, vec![set; 2]);
            read_while_settling(&mut worker);
            read_again(&mut worker);
            assert_eq!(worker.streams[&80].volume, Some(Ok(())), "{case}");
            assert_eq!(given_back(&server, worker), [OWN; 2], "{case}");
            assert_eq!(lock(&server.volumes)[&82], [before; 2], "{case}");
        }
    }

    #[test]
    fn a_new_stream_right_after_a_refused_silence_keeps_its_own_silence() {
        for relative in [true, false] {
            let (server, mut worker) = relative_worker(&[OWN], 0.125, &[]);
            lock(&server.refuses).insert(80, 111);
            worker.meter.set_level(0.0, relative, 0.0);
            worker.apply_settings();
            lock(&server.volumes).insert(82, vec![0; 2]);
            read_while_settling(&mut worker);
            assert_eq!(given_back(&server, worker), [OWN; 2], "{relative}");
            assert_eq!(lock(&server.volumes)[&82], [0; 2], "{relative}");
        }
    }

    #[test]
    fn an_older_volume_read_right_after_a_refused_one_does_not_count_as_set() {
        let (server, mut worker) = relative_worker(&[OWN], 0.125, &[]);
        change_gain(&mut worker, 0.421_875);
        lock(&server.refuses).insert(80, 111);
        worker.meter.set_level(0.125, true, 0.0);
        worker.apply_settings();
        lock(&server.volumes).insert(80, vec![OWN / 2; 2]);
        read_while_settling(&mut worker);
        lock(&server.volumes).insert(80, vec![OWN * 3 / 4; 2]);
        read_again(&mut worker);
        assert!(matches!(worker.streams[&80].volume, Some(Err(_))));

        lock(&server.volumes).clear();
        read_again(&mut worker);
        lock(&server.volumes).insert(80, vec![OWN * 3 / 4; 2]);
        read_again(&mut worker);
        assert_eq!(given_back(&server, worker), [OWN; 2], "the next stream");
    }

    #[test]
    fn the_gain_is_a_linear_factor_on_the_cubic_volume_scale() {
        assert_eq!(raw_volume(0.0), 0);
        assert_eq!(raw_volume(-0.5), 0);
        assert_eq!(raw_volume(f32::NAN), 0);
        assert_eq!(raw_volume(1e-6), 655, "a millionth is -120 dB, 1 %");
        assert_eq!(raw_volume(0.125), VOLUME_NORM / 2);
        assert_eq!(raw_volume(0.5), 52016, "-6 dB is 79 %");
        assert_eq!(raw_volume(1.0), VOLUME_NORM);
        assert_eq!(raw_volume(2.0), 82570, "+6 dB is 126 %");
        assert_eq!(raw_volume(8.0), 2 * VOLUME_NORM);
        assert_eq!(raw_volume(f32::INFINITY), VOLUME_MAX);
        assert_eq!(raw_volume(f32::MAX), VOLUME_MAX);
    }

    #[test]
    fn a_relative_volume_scales_the_volume_before_on_the_cubic_scale() {
        const THIRTY: u32 = 19661;
        assert_eq!(scaled_volume(THIRTY, 1.0), THIRTY, "gain 1 is the identity");
        assert_eq!(scaled_volume(VOLUME_MAX, 1.0), VOLUME_MAX);
        assert_eq!(scaled_volume(THIRTY, 0.0), 0);
        assert_eq!(scaled_volume(THIRTY, -1.0), 0);
        assert_eq!(scaled_volume(THIRTY, f32::NAN), 0);
        assert_eq!(scaled_volume(0, 0.5), 0, "silent before stays silent");
        assert_eq!(scaled_volume(0, f32::INFINITY), 0);
        assert_eq!(scaled_volume(VOLUME_NORM, 0.125), VOLUME_NORM / 2);
        assert_eq!(
            scaled_volume(3 * VOLUME_NORM / 2, 0.125),
            3 * VOLUME_NORM / 4
        );
        assert_eq!(
            scaled_volume(VOLUME_MAX, 8.0),
            VOLUME_MAX,
            "never above the most"
        );
        for (before, gain) in [(THIRTY, 0.04_f32), (VOLUME_NORM, 0.04), (90000, 0.5)] {
            let amplitude = (f64::from(before) / f64::from(VOLUME_NORM)).powi(3) as f32;
            let shared = raw_volume(crate::relative_level(amplitude, gain));
            assert!(
                scaled_volume(before, gain).abs_diff(shared) <= 1,
                "{before} × {gain}: the same amplitude as relative_level"
            );
        }
        assert_eq!(
            scaled_volume(VOLUME_NORM, 0.04),
            raw_volume(0.04),
            "from 100 % as an absolute tap"
        );
    }

    #[test]
    fn a_relative_tap_scales_each_channel_it_had_and_keeps_the_balance() {
        let stereo = Stream::from(stream_info(1, 53, None, &[1, 2], &[1; 2]));
        let mono = Stream::from(stream_info(2, 53, None, &[0], &[1]));
        let before = [60000, 30000];
        assert_eq!(relative_targets(&stereo, &before, 1.0, 0.0), before);
        assert_eq!(
            relative_targets(&stereo, &before, 0.125, 0.0),
            [30000, 15000]
        );
        assert_eq!(relative_targets(&stereo, &before, 0.0, 0.0), [0, 0]);
        assert_eq!(
            relative_targets(&stereo, &before, 1.0, 1.0),
            [0, 30000],
            "full right"
        );
        assert_eq!(
            relative_targets(&stereo, &[40000], 0.125, 0.0),
            [20000, 20000],
            "a layout that changed: the loudest for each"
        );
        assert_eq!(relative_targets(&mono, &[], 0.125, 0.0), [VOLUME_NORM / 2]);
        let listed = |volumes: Vec<u32>| Touched {
            owner: 1,
            pid: 53,
            volumes,
            ..Touched::default()
        };
        let before = listed(vec![60000, 30000]);
        assert_eq!(
            wanted(&stereo, Some(&before), (0.125, 0.0, true)),
            [30000, 15000]
        );
        assert_eq!(
            wanted(&stereo, Some(&before), (0.125, 0.0, false)),
            [VOLUME_NORM / 2; 2],
            "an absolute tap ignores what it had"
        );
        assert_eq!(
            wanted(&stereo, None, (0.125, 0.0, true)),
            [VOLUME_NORM / 2; 2]
        );
    }

    #[test]
    fn a_moving_gain_is_looked_for_often_and_a_still_one_rarely() {
        assert_eq!(gain_poll(None), GAIN_POLL, "never changed");
        assert_eq!(gain_poll(Some(Duration::ZERO)), MOVING_POLL);
        assert_eq!(
            gain_poll(Some(MOVING_FOR - Duration::from_millis(1))),
            MOVING_POLL
        );
        assert_eq!(gain_poll(Some(MOVING_FOR)), GAIN_POLL);
        assert_eq!(gain_poll(Some(Duration::from_secs(3600))), GAIN_POLL);
        assert!(MOVING_POLL < GAIN_POLL);
    }

    #[test]
    fn writes_settle_a_while_after_the_last_gain_change() {
        assert!(settled(None), "never changed");
        assert!(!settled(Some(Duration::ZERO)));
        assert!(!settled(Some(SETTLING - Duration::from_millis(1))));
        assert!(settled(Some(SETTLING)));
        assert!(
            SETTLING > MOVING_POLL && SETTLING < MOVING_FOR,
            "a ramp step stays unsettled; the recheck comes while polls are fast"
        );
    }

    #[test]
    fn the_balance_fades_one_side_and_leaves_other_channels_at_the_quieter_side() {
        let streams: Vec<Stream> = [
            stream_info(1, 53, None, &[1, 2, 3, 5], &[1; 4]),
            stream_info(2, 53, None, &[0], &[1]),
            stream_info(3, 53, None, &[1, 2, 3], &[1, 9]),
            stream_info(4, 53, None, &[], &[]),
        ]
        .map(Stream::from)
        .into();
        let half = raw_volume(0.5);
        assert_eq!(
            targets(&streams[0], 1.0, 0.5),
            [half, VOLUME_NORM, half, half]
        );
        assert_eq!(targets(&streams[0], 1.0, 0.0), [VOLUME_NORM; 4]);
        assert_eq!(
            targets(&streams[0], 1.0, -1.0),
            [VOLUME_NORM, 0, 0, VOLUME_NORM]
        );
        assert_eq!(targets(&streams[1], 0.5, 1.0), [half], "mono has no sides");
        assert_eq!(
            targets(&streams[2], 0.5, 1.0),
            [half],
            "no fitting map: one for all"
        );
        assert_eq!(current(&streams[2]), [9]);
        assert_eq!(targets(&streams[3], 0.5, 0.0), [half]);
        assert!(current(&streams[3]).is_empty());
    }
}
