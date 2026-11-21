//! Volume taps and meter taps over the PulseAudio protocol. A tap covers every stream (sink
//! input) of its processes, also streams that start later (`Hub::wake`, from the source's
//! `pactl subscribe` watch).
//!
//! A volume tap sets each stream's volume to the tap's gain and balance: the gain is a linear
//! factor on the samples, as on macOS, so it becomes the cubic PulseAudio volume
//! `cbrt(gain) × 100 %` (0.5 → 79 %, -6 dB). A tap towards a device other than the default
//! moves the streams there. When the tap ends every stream it changed gets back what it had
//! (`restore`). Both kinds read levels from `parec` recordings of the streams (`meter`).
//!
//! Threading: one worker thread per tap applies gain changes (polled from the `TapMeter`, as
//! the macOS audio thread reads it) and new streams; one thread per recording measures it.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::meter::{Hears, Recorder};
use super::pactl::{self, Stream, VOLUME_MAX, VOLUME_NORM};
use super::restore::{self, Ledger, StateFile};
use super::source::Pactl;
use crate::audio::{ChannelGains, TapError, TapMeter, VolumeTap};

/// How often a volume tap looks for a new gain or balance.
const GAIN_POLL: Duration = Duration::from_millis(100);
/// At most this many streams of one tap are recorded for its level.
const MAX_RECORDINGS: usize = 4;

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

fn volume_call(index: u32, volumes: &[u32]) -> Vec<String> {
    let mut call = vec!["set-sink-input-volume".to_owned(), index.to_string()];
    call.extend(volumes.iter().map(u32::to_string));
    call
}

enum Message {
    Streams,
    Stop,
}

/// What the taps of one source share: `pactl`, the list of changed streams and the wake-ups.
pub struct Hub {
    pactl: Arc<dyn Pactl>,
    ledger: Mutex<Ledger>,
    wakers: Mutex<Vec<Sender<Message>>>,
    next_owner: AtomicU64,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn run(pactl: &dyn Pactl, call: &[String]) -> anyhow::Result<String> {
    let args: Vec<&str> = call.iter().map(String::as_str).collect();
    pactl.run(&args)
}

impl Hub {
    pub fn new(pactl: Arc<dyn Pactl>, file: Box<dyn StateFile>) -> Self {
        Self {
            pactl,
            ledger: Mutex::new(Ledger::new(file)),
            wakers: Mutex::default(),
            next_owner: AtomicU64::new(1),
        }
    }

    /// Tells every tap that streams came or went.
    pub fn wake(&self) {
        lock(&self.wakers).retain(|waker| waker.send(Message::Streams).is_ok());
    }

    fn json(&self, args: &[&str]) -> anyhow::Result<String> {
        let mut argv = vec!["-f", "json"];
        argv.extend_from_slice(args);
        self.pactl.run(&argv)
    }

    /// Gives back what an earlier run left changed (once per hub; later calls do nothing).
    /// Talks to the server, so not on the main thread.
    pub fn recover(&self) {
        let mut ledger = lock(&self.ledger);
        if ledger.recovered {
            return;
        }
        ledger.recovered = true;
        let Some(left) = ledger.take_left_over() else {
            return;
        };
        let read = || -> anyhow::Result<_> {
            let info = pactl::parse_info(&self.json(&["info"])?)?;
            let streams = pactl::parse_streams(&self.json(&["list", "sink-inputs"])?)?;
            let sinks = pactl::parse_sinks(&self.json(&["list", "sinks"])?)?;
            Ok((info, streams, sinks))
        };
        let Ok((info, streams, sinks)) = read() else {
            return;
        };
        for (index, touched) in restore::recovery(&left, info.identity().as_deref(), &streams) {
            let sink_exists = sinks
                .iter()
                .any(|sink| Some(&sink.name) == touched.sink.as_ref());
            for call in restore::give_back(index, &touched, sink_exists) {
                let _ = run(&*self.pactl, &call);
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
    /// The sink to move streams to; `None` when the tap's output is the default, so streams
    /// stay where they are.
    moves_to: Option<String>,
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
    /// The gain and balance last set, as bits.
    applied: (u32, u32),
}

impl Worker {
    fn settings(&self) -> (f32, f32) {
        (self.meter.gain(), self.meter.balance())
    }

    /// Reads the streams: forgets those that ended, changes and records new ones.
    fn refresh(&mut self) -> Result<(), TapError> {
        let pactl = self.hub.pactl.clone();
        let streams = self
            .hub
            .json(&["list", "sink-inputs"])
            .and_then(|text| pactl::parse_streams(&text))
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
        let new: Vec<Stream> = mine
            .into_iter()
            .filter(|stream| !self.streams.contains_key(&stream.index.unwrap_or_default()))
            .collect();
        if new.is_empty() {
            return Ok(());
        }
        let route = match &self.kind {
            Kind::Volume { output } => Some(self.route(output)?),
            Kind::Meter => None,
        };
        for stream in new {
            let index = stream.index.unwrap_or_default();
            if let Some(route) = &route {
                self.take(&stream, route);
            }
            let recorder = (self.recorders() < MAX_RECORDINGS)
                .then(|| pactl.record(index).ok())
                .flatten()
                .and_then(|recording| {
                    let hears = match self.kind {
                        Kind::Volume { .. } => Hears::AfterGain,
                        Kind::Meter => Hears::AsIs,
                    };
                    Recorder::start(recording, self.meter.clone(), hears)
                });
            self.streams.insert(index, Tracked { stream, recorder });
        }
        if let Some(first) = self.streams.values().find_map(|t| t.recorder.as_ref()) {
            for tracked in self.streams.values() {
                if let Some(recorder) = &tracked.recorder {
                    let keeps = Arc::ptr_eq(&recorder.keeps, &first.keeps);
                    recorder.keeps.store(keeps, Ordering::Relaxed);
                }
            }
        }
        Ok(())
    }

    fn recorders(&self) -> usize {
        self.streams
            .values()
            .filter(|t| t.recorder.is_some())
            .count()
    }

    fn route(&self, output: &str) -> Result<Route, TapError> {
        let read = || -> anyhow::Result<_> {
            let info = pactl::parse_info(&self.hub.json(&["info"])?)?;
            let sinks = pactl::parse_sinks(&self.hub.json(&["list", "sinks"])?)?;
            Ok((info, sinks))
        };
        let (info, sinks) = read().map_err(|_| TapError::ProcessesGone)?;
        let Some(sink) = sinks.iter().find(|sink| sink.name == output) else {
            return Err(TapError::NoOutputDevice);
        };
        lock(&self.hub.ledger).set_server(info.identity());
        let moves_to = (info.default_sink.as_deref() != Some(output)).then(|| sink.name.clone());
        let by_index = sinks
            .iter()
            .filter_map(|sink| Some((sink.index?, sink.name.clone())))
            .collect();
        Ok(Route {
            sinks: by_index,
            moves_to,
        })
    }

    /// Notes a new stream as changed, moves it when it must, and sets its volume.
    fn take(&self, stream: &Stream, route: &Route) {
        let (index, pid) = (stream.index.unwrap_or_default(), stream.pid().unwrap_or(0));
        let (gain, balance) = self.settings();
        let target = targets(stream, gain, balance);
        lock(&self.hub.ledger).claim(self.owner, index, pid, &current(stream), &target);
        let on = stream.sink.and_then(|sink| route.sinks.get(&sink));
        if let Some(to) = route.moves_to.as_deref()
            && on.map(String::as_str) != Some(to)
        {
            if let Some(on) = on {
                lock(&self.hub.ledger).moved(index, on.clone());
            }
            let call = [
                "move-sink-input".to_owned(),
                index.to_string(),
                to.to_owned(),
            ];
            let _ = run(&*self.hub.pactl, &call);
        }
        let _ = run(&*self.hub.pactl, &volume_call(index, &target));
    }

    /// Sets the current gain and balance on every stream, when they changed.
    fn apply_settings(&mut self) {
        let (gain, balance) = self.settings();
        let bits = (gain.to_bits(), balance.to_bits());
        if bits == self.applied {
            return;
        }
        self.applied = bits;
        for (index, tracked) in &self.streams {
            let call = volume_call(*index, &targets(&tracked.stream, gain, balance));
            let _ = run(&*self.hub.pactl, &call);
        }
    }

    fn run_loop(&mut self, messages: &Receiver<Message>) {
        loop {
            let message = match self.kind {
                Kind::Volume { .. } => messages.recv_timeout(GAIN_POLL),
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

    /// Ends the recordings and gives every stream this tap still holds what it had.
    fn finish(&mut self) {
        let streams = std::mem::take(&mut self.streams);
        let mut sinks: Option<Vec<String>> = None;
        for (index, tracked) in streams {
            drop(tracked.recorder);
            let Some(touched) = lock(&self.hub.ledger).release(self.owner, index) else {
                continue;
            };
            let sink_exists = touched.sink.as_ref().is_some_and(|wanted| {
                sinks
                    .get_or_insert_with(|| {
                        self.hub
                            .json(&["list", "sinks"])
                            .and_then(|text| pactl::parse_sinks(&text))
                            .map(|sinks| sinks.into_iter().map(|sink| sink.name).collect())
                            .unwrap_or_default()
                    })
                    .contains(wanted)
            });
            for call in restore::give_back(index, &touched, sink_exists) {
                let _ = run(&*self.hub.pactl, &call);
            }
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.finish();
    }
}

struct PactlTap {
    meter: Arc<TapMeter>,
    stop: Sender<Message>,
    thread: Option<JoinHandle<()>>,
}

impl VolumeTap for PactlTap {
    fn meter(&self) -> Arc<TapMeter> {
        self.meter.clone()
    }
}

impl Drop for PactlTap {
    fn drop(&mut self) {
        let _ = self.stop.send(Message::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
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
        applied: (meter.gain().to_bits(), meter.balance().to_bits()),
    };
    worker.refresh()?;
    if worker.streams.is_empty() {
        return Err(TapError::ProcessesGone);
    }
    let (sender, messages) = mpsc::channel();
    lock(&hub.wakers).push(sender.clone());
    let spawned = thread::Builder::new()
        .name("toolcrab-audio-tap".into())
        .spawn(move || worker.run_loop(&messages));
    match spawned {
        Ok(thread) => Ok(Box::new(PactlTap {
            meter,
            stop: sender,
            thread: Some(thread),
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

/// The error of a meter where no stream can be recorded.
pub const NO_RECORDER: TapError = TapError::Refused {
    step: "record the app's sound: parec is not installed",
    status: 0,
};

/// Starts a meter tap on `pids`; without a recorder there is no meter.
pub fn start_meter(hub: &Arc<Hub>, pids: &[crate::Pid]) -> Result<Box<dyn VolumeTap>, TapError> {
    if !hub.pactl.can_record() {
        return Err(NO_RECORDER);
    }
    start(hub, pids, 1.0, Kind::Meter)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::audio::pactl::parse_streams;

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
    fn the_balance_fades_one_side_and_leaves_other_channels_at_the_quieter_side() {
        let streams = parse_streams(
            r#"[{"channel_map":"front-left,front-right,front-center,rear-left",
                 "volume":{"front-left":{"value":1},"front-right":{"value":1},
                           "front-center":{"value":1},"rear-left":{"value":1}}},
                {"channel_map":"mono","volume":{"mono":{"value":1}}},
                {"volume":{"a":{"value":1},"b":{"value":9}}},
                {}]"#,
        )
        .unwrap();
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
            "no map: one for all"
        );
        assert_eq!(current(&streams[2]), [9]);
        assert_eq!(targets(&streams[3], 0.5, 0.0), [half]);
        assert!(current(&streams[3]).is_empty());
    }
}
