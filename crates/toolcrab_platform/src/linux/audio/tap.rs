//! Volume taps and meter taps over the PulseAudio protocol. A tap covers every stream (sink
//! input) of its processes, also streams that start later (`Hub::wake`, from the source's
//! event watch).
//!
//! A volume tap sets each stream's volume to the tap's gain and balance: the gain is a linear
//! factor on the samples, as on macOS, so it becomes the cubic PulseAudio volume
//! `cbrt(gain) × 100 %` (0.5 → 79 %, -6 dB). A tap keeps its streams on its output device,
//! moving them there (and back there when the server moves them, as on a new default). When
//! the tap ends every stream it changed gets back what it had (`restore`). Both kinds read
//! levels from recordings of the streams (`meter`).
//!
//! Threading: one worker thread per tap applies gain changes (polled from the `TapMeter`, as
//! the macOS audio thread reads it) and new streams; one thread per recording measures it.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use super::meter::{Hears, Recorder};
use super::restore::{self, Ledger, StateFile, Touched};
use super::server::{Call, Recorded, Server, Stream, VOLUME_MAX, VOLUME_NORM};
use crate::audio::{ChannelGains, TapError, TapMeter, VolumeTap};

/// How often a volume tap looks for a new gain or balance.
const GAIN_POLL: Duration = Duration::from_millis(100);
/// How often it looks while the gain moves (a slider drag, a ducking ramp): for `MOVING_FOR`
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

/// The volumes a stream gets for `gain` and `balance`: one per channel of its map (left
/// channels × the left gain, right ones × the right gain, others × the smaller), or one for
/// all when its map is unknown.
pub fn targets(stream: &Stream, gain: f32, balance: f32) -> Vec<u32> {
    if !stream.ordered || stream.channels.is_empty() {
        return vec![raw_volume(gain)];
    }
    let gains = ChannelGains::new(gain, balance, stream.channels.len());
    stream
        .channels
        .iter()
        .map(|channel| {
            raw_volume(if channel.position.contains("left") {
                gains.left
            } else if channel.position.contains("right") {
                gains.right
            } else {
                gains.left.min(gains.right)
            })
        })
        .collect()
}

/// A stream's volumes now, in the form `targets` gives.
fn current(stream: &Stream) -> Vec<u32> {
    let volumes = stream.channels.iter().map(|channel| channel.volume);
    if stream.ordered {
        volumes.collect()
    } else {
        volumes.max().into_iter().collect()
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
    wakers: Mutex<Vec<Sender<Message>>>,
    next_owner: AtomicU64,
    /// A tap's give-back outlasted `FINISH_WAIT`: the server stalls, the next ends do not wait.
    stalled: AtomicBool,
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

    /// Tells every tap that streams came or went.
    pub fn wake(&self) {
        lock(&self.wakers).retain(|waker| waker.send(Message::Streams).is_ok());
    }

    fn sink_names(&self) -> Vec<String> {
        self.server
            .sinks()
            .map(|sinks| sinks.into_iter().map(|sink| sink.name).collect())
            .unwrap_or_default()
    }

    /// Runs the give-back of stream `index`; true when every call went through.
    fn give_back(&self, index: u32, touched: &Touched, sinks: &[String]) -> bool {
        let sink_exists = touched
            .sink
            .as_ref()
            .is_some_and(|sink| sinks.contains(sink));
        restore::give_back(index, touched, sink_exists)
            .iter()
            .filter(|call| self.server.call(call).is_err())
            .count()
            == 0
    }

    /// Gives back what an earlier run left changed and what a tap failed to give back. What
    /// cannot be given back now (the server does not answer) waits for the next call. Talks to
    /// the server, so not on the main thread.
    pub fn recover(&self) {
        self.recover_unless(|| false);
    }

    /// `recover`, unless `taken` says, once it is this hub's turn, that another hub of this run
    /// keeps the file now (its live streams must not be given back as left over).
    pub fn recover_unless(&self, taken: impl FnOnce() -> bool) {
        let _turn = lock(&RECOVERING);
        if taken() {
            return;
        }
        let mut ledger = lock(&self.ledger);
        let left = ledger.left_over();
        if left.is_none() && ledger.held(restore::ORPHAN).is_empty() {
            return;
        }
        let read = || -> anyhow::Result<_> {
            let info = self.server.info()?;
            let streams = self.server.streams()?;
            Ok((info, streams))
        };
        let Ok((info, streams)) = read() else {
            return;
        };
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
            if !restore::still_there(index, &touched, &streams)
                || self.give_back(index, &touched, &sinks)
            {
                ledger.release(restore::ORPHAN, index);
            }
        }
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
}

struct Tracked {
    stream: Stream,
    recorder: Option<Recorder>,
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
    /// The gain and balance last set, as bits.
    applied: (u32, u32),
    /// When `applied` last changed.
    changed_at: Option<Instant>,
}

impl Worker {
    fn settings(&self) -> (f32, f32) {
        (self.meter.gain(), self.meter.balance())
    }

    fn holds(&self, index: u32) -> bool {
        lock(&self.hub.ledger).holds(self.owner, index)
    }

    /// Reads the streams: forgets those that ended, takes and records new ones, and puts back
    /// on the output those of its streams that left it.
    fn refresh(&mut self) -> Result<(), TapError> {
        let streams = self
            .hub
            .server
            .streams()
            .map_err(|_| TapError::ProcessesGone)?;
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
            lock(&self.hub.ledger).release(self.owner, index);
        }
        let mut new = Vec::new();
        for stream in mine {
            match self.streams.get_mut(&stream.index.unwrap_or_default()) {
                Some(tracked) => tracked.stream = stream,
                None => new.push(stream),
            }
        }
        let placed = match self.kind.clone() {
            Kind::Volume { output } => self.place_all(new, &output),
            Kind::Meter => {
                for stream in new {
                    let index = stream.index.unwrap_or_default();
                    let recorder = None;
                    self.streams.insert(index, Tracked { stream, recorder });
                }
                Ok(())
            }
        };
        self.fill_recorders();
        self.feed_spectrum();
        placed
    }

    /// Takes the new streams and moves back the held ones that play elsewhere.
    fn place_all(&mut self, new: Vec<Stream>, output: &str) -> Result<(), TapError> {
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
            if self.take(&stream, &route, output) {
                let index = stream.index.unwrap_or_default();
                let recorder = None;
                self.streams.insert(index, Tracked { stream, recorder });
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
            if tracked.recorder.is_none() {
                tracked.recorder = self
                    .hub
                    .server
                    .record(Recorded::Stream(*index))
                    .ok()
                    .and_then(|recording| Recorder::start(recording, self.meter.clone(), hears));
                free -= usize::from(tracked.recorder.is_some());
            }
        }
    }

    /// Lets the first recorded stream feed the spectrum.
    fn feed_spectrum(&self) {
        let mut first = true;
        for recorder in self.streams.values().filter_map(|t| t.recorder.as_ref()) {
            recorder.keeps.store(first, Ordering::Relaxed);
            first = false;
        }
    }

    fn recorders(&self) -> usize {
        self.streams
            .values()
            .filter(|t| t.recorder.is_some())
            .count()
    }

    fn route(&self, output: &str) -> Result<Route, TapError> {
        let read = || -> anyhow::Result<_> {
            let info = self.hub.server.info()?;
            let sinks = self.hub.server.sinks()?;
            Ok((info, sinks))
        };
        let (info, sinks) = read().map_err(|_| TapError::ProcessesGone)?;
        let Some(sink) = sinks.iter().find(|sink| sink.name == output) else {
            return Err(TapError::NoOutputDevice);
        };
        lock(&self.hub.ledger).set_server(info.identity());
        let by_index = sinks
            .iter()
            .filter_map(|sink| Some((sink.index?, sink.name.clone())))
            .collect();
        Ok(Route {
            sinks: by_index,
            output: sink.index,
        })
    }

    /// Notes a new stream as changed, puts it on the output and sets its volume; false when a
    /// newer tap holds it.
    fn take(&self, stream: &Stream, route: &Route, output: &str) -> bool {
        let (index, pid) = (stream.index.unwrap_or_default(), stream.pid().unwrap_or(0));
        let (gain, balance) = self.settings();
        let target = targets(stream, gain, balance);
        {
            let mut ledger = lock(&self.hub.ledger);
            if !ledger.claim(self.owner, index, pid, &current(stream), &target) {
                return false;
            }
            ledger.set_on(pid, &target);
        }
        self.place(stream, route, output);
        let _ = self.hub.server.call(&volume_call(index, &target));
        true
    }

    /// Moves `stream` to the output when it plays elsewhere.
    fn place(&self, stream: &Stream, route: &Route, output: &str) {
        let index = stream.index.unwrap_or_default();
        let on = stream.sink.and_then(|sink| route.sinks.get(&sink));
        if on.map(String::as_str) == Some(output) {
            return;
        }
        let home = on.and_then(|name| super::source::checked_name(name).ok());
        lock(&self.hub.ledger).moved(index, home, output);
        let _ = self.hub.server.call(&Call::MoveStream {
            index,
            sink: output.to_owned(),
        });
    }

    /// Sets the current gain and balance on every stream it holds, when they changed.
    fn apply_settings(&mut self) {
        let (gain, balance) = self.settings();
        let bits = (gain.to_bits(), balance.to_bits());
        if bits == self.applied {
            return;
        }
        self.applied = bits;
        self.changed_at = Some(Instant::now());
        for (index, tracked) in &self.streams {
            if !self.holds(*index) {
                continue;
            }
            let target = targets(&tracked.stream, gain, balance);
            lock(&self.hub.ledger).set_on(tracked.stream.pid().unwrap_or(0), &target);
            let _ = self.hub.server.call(&volume_call(*index, &target));
        }
    }

    fn run_loop(&mut self, messages: &Receiver<Message>) {
        loop {
            let message = match self.kind {
                Kind::Volume { .. } => messages
                    .recv_timeout(gain_poll(self.changed_at.map(|changed| changed.elapsed()))),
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
                Err(RecvTimeoutError::Timeout) => {}
            }
            if matches!(self.kind, Kind::Volume { .. }) {
                self.apply_settings();
            }
        }
    }

    /// Ends the recordings and gives every stream this tap still holds what it had. A stream
    /// whose give-back fails stays listed for `Hub::recover`, unless it is gone.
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
        let mut failed = Vec::new();
        for (index, touched) in held {
            if self.hub.give_back(index, &touched, &sinks) {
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
                    ledger.release(self.owner, index);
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

fn start(
    hub: &Arc<Hub>,
    pids: &[crate::Pid],
    gain: f32,
    kind: Kind,
) -> Result<Box<dyn VolumeTap>, TapError> {
    hub.recover();
    let meter = Arc::new(TapMeter::new(gain));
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
        applied: (meter.gain().to_bits(), meter.balance().to_bits()),
        changed_at: None,
    };
    // Before the first read, so a stream that starts during it wakes the worker.
    let (sender, messages) = mpsc::channel();
    lock(&hub.wakers).push(sender.clone());
    worker.refresh()?;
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
        Err(_) => Err(TapError::ProcessesGone),
    }
}

/// Starts a volume tap on `pids` towards the sink `output`, at `gain`.
pub fn start_volume(
    hub: &Arc<Hub>,
    pids: &[crate::Pid],
    gain: f32,
    output: &str,
) -> Result<Box<dyn VolumeTap>, TapError> {
    let output = super::source::checked_name(output).map_err(|_| TapError::NoOutputDevice)?;
    start(
        hub,
        pids,
        gain,
        Kind::Volume {
            output: output.to_owned(),
        },
    )
}

/// Starts a meter tap on `pids`.
pub fn start_meter(hub: &Arc<Hub>, pids: &[crate::Pid]) -> Result<Box<dyn VolumeTap>, TapError> {
    start(hub, pids, 1.0, Kind::Meter)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::audio::server::tests::stream_info;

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
