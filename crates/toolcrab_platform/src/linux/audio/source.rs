//! The [`AudioSource`] over the PulseAudio protocol, through a [`Server`] (the real one in
//! [`super::system`], a fake in tests).
//!
//! Threading: a subscriber thread reads the server's change events and sends an empty message
//! for each event that can change the snapshot; when the subscription ends (the server went
//! away) it is started again after a growing pause. The watcher thread merges a burst of
//! messages into one and reads a fresh snapshot.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use pulse_native::Facility;

use crate::linux::restart::Backoff;

use super::balance;
use super::meter::{Hears, Recorder};
use super::restore::StateFile;
use super::server::{self, Call, Recorded, Server, Sink, Source};
use super::snapshot::{self, DesktopLookup, Lists};
use super::tap::{self, Hub};
use crate::audio::{
    AudioProcess, AudioSide, AudioSnapshot, AudioSource, AudioWatch, ControlState, MAX_MERGE,
    MERGE_WINDOW, OnAudioUpdate, TapError, TapGain, VolumeTap, control_of, find_step, output_there,
};
use crate::equalizer::EqCurve;

/// A plausible device name: not empty, not an option, no control characters.
pub fn checked_name(name: &str) -> Result<&str> {
    if name.is_empty() || name.starts_with('-') || name.chars().any(char::is_control) {
        bail!("not an audio device name: {name:?}");
    }
    Ok(name)
}

#[derive(Clone)]
struct Reader {
    server: Arc<dyn Server>,
    /// The output device names of the last read, which [`AudioSource::set_default_output`]
    /// accepts.
    known: Arc<Mutex<Vec<String>>>,
    apps: DesktopLookup,
}

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Reader {
    fn sinks(&self) -> Result<Vec<Sink>> {
        let sinks = self.server.sinks()?;
        *lock(&self.known) = sinks.iter().map(|sink| sink.name.clone()).collect();
        Ok(sinks)
    }

    fn lists(&self) -> Result<Lists> {
        Ok(Lists {
            info: self.server.info()?,
            sinks: self.sinks()?,
            sources: self.server.sources()?,
            streams: self.server.streams()?,
        })
    }

    fn snapshot(&self) -> Result<AudioSnapshot> {
        Ok(snapshot::snapshot(&self.lists()?, &*self.apps))
    }

    fn default_sink(&self) -> Result<Option<Sink>> {
        let info = self.server.info()?;
        let sinks = self.sinks()?;
        Ok(snapshot::default_sink(&info, &sinks).cloned())
    }

    fn default_input(&self) -> Result<Option<Source>> {
        let info = self.server.info()?;
        let sources = self.server.sources()?;
        Ok(snapshot::default_input(&info, &sources).cloned())
    }
}

/// The mute of the default device of `side` from what the server `answered`, as `mute` reads it;
/// the cause of a failed lookup is logged.
fn mute_in<D>(
    side: AudioSide,
    answered: Result<Option<D>>,
    mute: impl FnOnce(&D) -> Option<bool>,
) -> ControlState<bool> {
    let found = answered.map_err(|error| tap::not_started(find_step(side), &error));
    control_of(&found, |device| Ok(mute(device)))
}

/// The audio source over the PulseAudio protocol.
pub struct PulseAudioSource {
    reader: Reader,
    backoff: Backoff,
    taps: Arc<Hub>,
}

impl PulseAudioSource {
    /// `state` keeps the streams the taps changed (see [`super::restore`]); `apps` names the
    /// apps of streams without a process.
    pub fn new(
        server: Arc<dyn Server>,
        backoff: Backoff,
        state: Box<dyn StateFile>,
        apps: DesktopLookup,
    ) -> Self {
        Self {
            taps: Arc::new(Hub::new(server.clone(), state)),
            reader: Reader {
                server,
                known: Arc::default(),
                apps,
            },
            backoff,
        }
    }

    /// The taps' shared state, for giving back what a crashed run changed.
    pub fn hub(&self) -> Arc<Hub> {
        self.taps.clone()
    }

    /// The mute of the default output device.
    pub fn output_mute(&self) -> ControlState<bool> {
        mute_in(AudioSide::Output, self.reader.default_sink(), |sink| {
            sink.mute
        })
    }

    /// [`crate::headset_call_mode`]; `false` when the server does not answer.
    pub fn headset_call_mode(&self) -> bool {
        self.reader
            .server
            .info()
            .is_ok_and(|info| snapshot::headset_call_mode(&info))
    }

    /// The mute of the default input device; a monitor is no input device.
    pub fn input_mute(&self) -> ControlState<bool> {
        mute_in(AudioSide::Input, self.reader.default_input(), |source| {
            source.mute
        })
    }

    /// Records the default device of `side` for its level.
    fn record_level(&self, side: crate::AudioSide) -> Result<LevelTap> {
        if side == crate::AudioSide::Output {
            output_there(self.reader.default_sink())?;
        }
        let recording = self.reader.server.record(Recorded::Default(side))?;
        let meter = Arc::new(crate::TapMeter::new(1.0));
        let recorder = level_thread(Recorder::start(recording, meter.clone(), Hears::AsIs))?;
        Ok(LevelTap {
            meter,
            _recorder: recorder,
        })
    }
}

/// What starting the thread of a level gave, with the step it failed in.
pub(super) fn level_thread<T>(started: std::io::Result<T>) -> Result<T> {
    started.context("cannot start the thread of the level")
}

impl AudioSource for PulseAudioSource {
    fn processes(&self) -> Result<Vec<AudioProcess>> {
        let streams = self.reader.server.streams()?;
        Ok(snapshot::processes(&streams, &*self.reader.apps))
    }

    fn watch(&self, on_update: OnAudioUpdate) -> Result<Box<dyn AudioWatch>> {
        let (notify, notifications) = mpsc::channel();
        let (halt, halted) = mpsc::channel();
        let shared = Arc::new(Shared::default());
        let subscriber = {
            let (server, notify, shared, backoff, taps) = (
                self.reader.server.clone(),
                notify.clone(),
                shared.clone(),
                self.backoff,
                self.taps.clone(),
            );
            thread::Builder::new()
                .name("toolcrab-audio-events".into())
                .spawn(move || subscribe_loop(&*server, &notify, &shared, &halted, backoff, &taps))
                .context("cannot start the audio event thread")?
        };
        let (reader, watched) = (self.reader.clone(), shared.clone());
        // Built first so a failed spawn below still stops the subscriber.
        let mut watch = ServerWatch {
            wake: notify,
            halt: Some(halt),
            shared,
            threads: vec![subscriber],
        };
        let watcher = thread::Builder::new()
            .name("toolcrab-audio".into())
            .spawn(move || watch_loop(&reader, &notifications, &watched, &on_update))
            .context("cannot start the audio watcher thread")?;
        watch.threads.push(watcher);
        Ok(Box::new(watch))
    }

    fn start_tap(
        &self,
        pids: &[crate::Pid],
        level: TapGain,
        _equalizer: EqCurve,
        output: &str,
    ) -> Result<Box<dyn VolumeTap>, TapError> {
        tap::start_volume(&self.taps, pids, level, output)
    }

    fn start_meter(&self, pids: &[crate::Pid]) -> Result<Box<dyn VolumeTap>, TapError> {
        tap::start_meter(&self.taps, pids)
    }

    fn set_default_output(&self, uid: &str) -> Result<()> {
        let uid = checked_name(uid)?;
        let known = |reader: &Reader| lock(&reader.known).iter().any(|name| name == uid);
        if !known(&self.reader) {
            self.reader.sinks()?;
            if !known(&self.reader) {
                bail!("there is no output device {uid:?}");
            }
        }
        self.reader.server.call(&Call::DefaultSink(uid.to_owned()))
    }

    fn set_output_mute(&self, muted: bool) -> Result<()> {
        self.reader.server.call(&Call::SinkMute {
            sink: "@DEFAULT_SINK@".into(),
            muted,
        })
    }

    fn set_input_mute(&self, muted: bool) -> Result<()> {
        let lists = self.reader.lists()?;
        let Some(input) = snapshot::default_input(&lists.info, &lists.sources) else {
            bail!("there is no audio input device");
        };
        self.reader.server.call(&Call::SourceMute {
            source: checked_name(&input.name)?.to_owned(),
            muted,
        })
    }

    /// Decision record: `docs/adr/0008-linux-audio-streams.md`.
    fn set_volume(&self, side: crate::AudioSide, volume: f32) -> Result<()> {
        if volume.is_nan() {
            bail!("the volume is not a number");
        }
        let raw =
            (f64::from(volume.clamp(0.0, 1.0)) * f64::from(server::VOLUME_NORM)).round() as u32;
        let lists = self.reader.lists()?;
        let call = match side {
            crate::AudioSide::Output => {
                let sink = snapshot::default_sink(&lists.info, &lists.sinks)
                    .context("there is no audio output device")?;
                Call::SinkVolume {
                    sink: checked_name(&sink.name)?.to_owned(),
                    volumes: device_volumes(&sink.channels, raw),
                }
            }
            crate::AudioSide::Input => {
                let source = snapshot::default_input(&lists.info, &lists.sources)
                    .context("there is no audio input device")?;
                Call::SourceVolume {
                    source: checked_name(&source.name)?.to_owned(),
                    volumes: device_volumes(&source.channels, raw),
                }
            }
        };
        self.reader.server.call(&call)
    }

    fn set_default_input(&self, uid: &str) -> Result<()> {
        let uid = checked_name(uid)?;
        let sources = self.reader.server.sources()?;
        if !snapshot::inputs(&sources)
            .iter()
            .any(|input| input.uid == uid)
        {
            bail!("there is no input device {uid:?}");
        }
        self.reader
            .server
            .call(&Call::DefaultSource(uid.to_owned()))
    }

    fn start_level(&self, side: crate::AudioSide) -> Result<Box<dyn VolumeTap>, TapError> {
        let step = match side {
            crate::AudioSide::Output => "read the output level",
            crate::AudioSide::Input => "record the microphone",
        };
        self.record_level(side)
            .map(|tap| Box::new(tap) as Box<dyn VolumeTap>)
            .map_err(|error| tap::not_started(step, &error))
    }

    fn output_balance(&self) -> Result<Option<f32>> {
        Ok(self
            .reader
            .default_sink()?
            .filter(|sink| sink.ordered)
            .and_then(|sink| balance::balance(&sink.channels)))
    }

    fn set_output_balance(&self, value: f32) -> Result<()> {
        let Some(value) = crate::audio::checked_balance(value) else {
            bail!("the balance is not a number");
        };
        let Some(sink) = self.reader.default_sink()? else {
            bail!("there is no audio output device");
        };
        let volumes = balance::with_balance(&sink.channels, value)
            .filter(|_| sink.ordered)
            .context("the audio output device has no balance")?;
        self.reader.server.call(&Call::SinkVolume {
            sink: checked_name(&sink.name)?.to_owned(),
            volumes,
        })
    }
}

/// A device's volume at `raw`, one value per channel, keeping its balance: the loudest channel
/// gets `raw`, the others their share of it (all `raw` from silence). Unknown channels give one
/// value, which the server call spreads over the device's channel map.
fn device_volumes(channels: &[server::Channel], raw: u32) -> Vec<u32> {
    let loudest = channels.iter().map(|channel| channel.volume).max();
    match loudest {
        None => vec![raw],
        Some(0) => vec![raw; channels.len()],
        Some(loudest) => channels
            .iter()
            .map(|channel| (u64::from(channel.volume) * u64::from(raw) / u64::from(loudest)) as u32)
            .collect(),
    }
}

/// The level of a default device; dropping it ends the recording.
struct LevelTap {
    meter: Arc<crate::TapMeter>,
    _recorder: Recorder,
}

impl VolumeTap for LevelTap {
    fn meter(&self) -> Arc<crate::TapMeter> {
        self.meter.clone()
    }
}

/// State the watch shares with its threads.
#[derive(Default)]
struct Shared {
    stopping: AtomicBool,
    /// Stops the running subscription.
    stop: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

struct ServerWatch {
    wake: Sender<()>,
    /// Dropped to end the subscriber's pause.
    halt: Option<Sender<()>>,
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl AudioWatch for ServerWatch {}

impl Drop for ServerWatch {
    fn drop(&mut self) {
        self.shared.stopping.store(true, Ordering::SeqCst);
        let stop = lock(&self.shared.stop).take();
        if let Some(stop) = stop {
            stop();
        }
        self.halt.take();
        let _ = self.wake.send(());
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// Decision record: `docs/adr/0008-linux-audio-streams.md`.
fn subscribe_loop(
    server: &dyn Server,
    notify: &Sender<()>,
    shared: &Shared,
    halted: &Receiver<()>,
    backoff: Backoff,
    taps: &Hub,
) {
    let mut pause = None;
    loop {
        let started = Instant::now();
        if let Ok(subscription) = server.subscribe() {
            {
                let mut stop = lock(&shared.stop);
                if shared.stopping.load(Ordering::SeqCst) {
                    drop(stop);
                    (subscription.stop)();
                    return;
                }
                *stop = Some(subscription.stop);
            }
            taps.wake();
            if notify.send(()).is_err() {
                return;
            }
            for facility in subscription.events {
                if facility == Facility::SinkInput {
                    taps.wake();
                }
                if server::wakes_watch(facility) && notify.send(()).is_err() {
                    break;
                }
            }
            let stop = lock(&shared.stop).take();
            if let Some(stop) = stop {
                stop();
            }
        }
        let wait = backoff.next(pause, started.elapsed());
        pause = Some(wait);
        if shared.stopping.load(Ordering::SeqCst)
            || !matches!(halted.recv_timeout(wait), Err(RecvTimeoutError::Timeout))
        {
            return;
        }
    }
}

fn watch_loop(
    reader: &Reader,
    notifications: &Receiver<()>,
    shared: &Shared,
    on_update: &OnAudioUpdate,
) {
    loop {
        on_update(reader.snapshot());
        if notifications.recv().is_err() || shared.stopping.load(Ordering::SeqCst) {
            return;
        }
        if !crate::audio::merge_burst(notifications, MERGE_WINDOW, MAX_MERGE)
            || shared.stopping.load(Ordering::SeqCst)
        {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    use super::*;
    use crate::linux::audio::meter::Recording;
    use crate::linux::audio::restore::tests::MemoryFile;
    use crate::linux::audio::server::tests::{
        HEADPHONES_SINK as HEADPHONES, SPEAKERS, pipewire_sinks, props, sink_info, source_info,
        stream_info,
    };
    use crate::linux::audio::server::{ServerInfo, Stream, Subscription};
    use crate::{Transport, VolumesBack};

    fn info_with(default_sink: &str, default_source: &str) -> ServerInfo {
        ServerInfo {
            default_sink: Some(default_sink.into()),
            default_source: Some(default_source.into()),
            cookie: Some("1:2".into()),
            server_name: Some("pw".into()),
        }
    }

    fn info() -> ServerInfo {
        info_with(SPEAKERS, "mic")
    }

    fn sources() -> Vec<Source> {
        [
            source_info("mic", false, None),
            source_info(&format!("{SPEAKERS}.monitor"), false, Some(53)),
        ]
        .map(Source::from)
        .into()
    }

    /// A stream of `pid` on `sink` with raw `volumes` on `positions`.
    fn on(index: u32, sink: u32, pid: u32, positions: &[u8], volumes: &[u32]) -> Stream {
        stream_info(index, sink, Some(&pid.to_string()), positions, volumes).into()
    }

    fn streams() -> Vec<Stream> {
        let mut info = stream_info(1, 53, None, &[], &[]);
        info.properties = props(&[
            ("application.process.id", "42"),
            ("application.process.binary", "mpv"),
        ]);
        vec![info.into()]
    }

    /// What a fake read or call answers.
    #[derive(Clone)]
    enum Answer {
        Info(ServerInfo),
        Sinks(Vec<Sink>),
        Sources(Vec<Source>),
        Streams(Vec<Stream>),
        Done,
    }

    /// The key a call is recorded and answered under, in the words of the protocol commands.
    fn key(call: &Call) -> String {
        let raw = |volumes: &[u32]| {
            volumes
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(" ")
        };
        let flag = |muted: bool| if muted { 1 } else { 0 };
        match call {
            Call::StreamVolume { index, volumes } => {
                format!("set-sink-input-volume {index} {}", raw(volumes))
            }
            Call::MoveStream { index, sink } => format!("move-sink-input {index} {sink}"),
            Call::SinkVolume { sink, volumes } => {
                format!("set-sink-volume {sink} {}", raw(volumes))
            }
            Call::SinkMute { sink, muted } => format!("set-sink-mute {sink} {}", flag(*muted)),
            Call::SourceMute { source, muted } => {
                format!("set-source-mute {source} {}", flag(*muted))
            }
            Call::SourceVolume { source, volumes } => {
                format!("set-source-volume {source} {}", raw(volumes))
            }
            Call::DefaultSink(sink) => format!("set-default-sink {sink}"),
            Call::DefaultSource(source) => format!("set-default-source {source}"),
        }
    }

    type Events = Arc<Mutex<Option<Sender<Facility>>>>;

    /// The feeds of the default devices' recordings, apart from any stream index.
    const DEFAULT_OUTPUT_FEED: u32 = u32::MAX;
    const DEFAULT_INPUT_FEED: u32 = u32::MAX - 1;

    /// Answers reads from a table and records every read and call; nothing real is reached.
    #[derive(Default)]
    struct FakeServer {
        answers: Mutex<HashMap<String, Result<Answer, String>>>,
        calls: Mutex<Vec<String>>,
        /// Each read with the name of the thread that made it.
        readers: Mutex<Vec<(String, Option<String>)>>,
        subscribes: AtomicUsize,
        subscribe_fails: AtomicBool,
        /// The event feed of the current subscription.
        events: Events,
        stops: Arc<AtomicUsize>,
        record_fails: AtomicBool,
        /// The PCM feeds of the running recordings, by stream.
        feeds: Arc<Mutex<HashMap<u32, Sender<Vec<u8>>>>>,
        recorded: Mutex<Vec<u32>>,
        /// Holds every call while set, as a stalled server does.
        hang: AtomicBool,
        /// Runs once after the next `streams` answer.
        after_list: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        /// While set, a stream volume call announces itself, and the streams show the volume
        /// written the time before (a server that applies writes late).
        lags: AtomicBool,
        written: Mutex<HashMap<u32, Vec<u32>>>,
    }

    impl FakeServer {
        fn standard() -> Arc<Self> {
            let fake = Arc::new(Self::default());
            fake.answer("info", Answer::Info(info()));
            fake.answer("sinks", Answer::Sinks(pipewire_sinks()));
            fake.answer("sources", Answer::Sources(sources()));
            fake.answer("streams", Answer::Streams(streams()));
            fake
        }

        fn answer(&self, key: &str, answer: Answer) {
            lock(&self.answers).insert(key.into(), Ok(answer));
        }

        fn fail(&self, key: &str, message: &str) {
            lock(&self.answers).insert(key.into(), Err(message.into()));
        }

        fn calls(&self) -> Vec<String> {
            lock(&self.calls).clone()
        }

        fn setters(&self) -> Vec<String> {
            self.calls()
                .into_iter()
                .filter(|call| call.starts_with("set-"))
                .collect()
        }

        /// How many `key` reads the thread named `thread` made.
        fn reads_on(&self, key: &str, thread: &str) -> usize {
            lock(&self.readers)
                .iter()
                .filter(|(read, by)| read == key && by.as_deref() == Some(thread))
                .count()
        }

        fn send(&self, facility: Facility) -> bool {
            lock(&self.events)
                .as_ref()
                .is_some_and(|events| events.send(facility).is_ok())
        }

        /// Shows the volumes written before `volumes` on stream `index` (see `lags`).
        fn lag(&self, index: u32, volumes: &[u32]) {
            let shown = lock(&self.written).insert(index, volumes.to_vec());
            if let Some(shown) = shown
                && let Some(Ok(Answer::Streams(streams))) = lock(&self.answers).get_mut("streams")
            {
                for stream in streams.iter_mut().filter(|s| s.index == Some(index)) {
                    for (channel, volume) in stream.channels.iter_mut().zip(shown.iter().cycle()) {
                        channel.volume = *volume;
                    }
                }
            }
            self.send(Facility::SinkInput);
        }

        /// Ends the current subscription as if the server went away.
        fn end_subscription(&self) {
            lock(&self.events).take();
        }

        fn read(&self, key: &str) -> Result<Answer> {
            lock(&self.calls).push(key.into());
            lock(&self.readers).push((key.into(), thread::current().name().map(String::from)));
            let answer = lock(&self.answers).get(key).cloned();
            if key == "streams"
                && let Some(hook) = lock(&self.after_list).take()
            {
                hook();
            }
            match answer {
                Some(Ok(answer)) => Ok(answer),
                Some(Err(message)) => bail!("{message}"),
                None => bail!("unexpected read {key}"),
            }
        }
    }

    impl Server for FakeServer {
        fn info(&self) -> Result<ServerInfo> {
            match self.read("info")? {
                Answer::Info(info) => Ok(info),
                _ => bail!("not an info"),
            }
        }

        fn sinks(&self) -> Result<Vec<Sink>> {
            match self.read("sinks")? {
                Answer::Sinks(sinks) => Ok(sinks),
                _ => bail!("not sinks"),
            }
        }

        fn sources(&self) -> Result<Vec<Source>> {
            match self.read("sources")? {
                Answer::Sources(sources) => Ok(sources),
                _ => bail!("not sources"),
            }
        }

        fn streams(&self) -> Result<Vec<Stream>> {
            match self.read("streams")? {
                Answer::Streams(streams) => Ok(streams),
                _ => bail!("not streams"),
            }
        }

        fn call(&self, call: &Call) -> Result<()> {
            let key = key(call);
            let started = Instant::now();
            while self.hang.load(Ordering::SeqCst) && started.elapsed() < Duration::from_secs(10) {
                thread::sleep(Duration::from_millis(2));
            }
            lock(&self.calls).push(key.clone());
            if let Some(Err(message)) = lock(&self.answers).get(&key) {
                bail!("{message}");
            }
            if let Call::StreamVolume { index, volumes } = call
                && self.lags.load(Ordering::SeqCst)
            {
                self.lag(*index, volumes);
            }
            Ok(())
        }

        fn record(&self, what: Recorded) -> Result<Recording> {
            let index = match what {
                Recorded::Stream(index) => index,
                Recorded::Default(crate::AudioSide::Output) => DEFAULT_OUTPUT_FEED,
                Recorded::Default(crate::AudioSide::Input) => DEFAULT_INPUT_FEED,
            };
            if self.record_fails.load(Ordering::SeqCst) {
                bail!("the server refused the record stream");
            }
            lock(&self.recorded).push(index);
            let (sender, receiver) = mpsc::channel();
            lock(&self.feeds).insert(index, sender);
            let feeds = self.feeds.clone();
            Ok(Recording {
                pcm: Box::new(Feed(receiver, Vec::new())),
                stop: Box::new(move || {
                    lock(&feeds).remove(&index);
                }),
            })
        }

        fn subscribe(&self) -> Result<Subscription> {
            self.subscribes.fetch_add(1, Ordering::SeqCst);
            if self.subscribe_fails.load(Ordering::SeqCst) {
                bail!("no sound server");
            }
            let (sender, receiver) = mpsc::channel();
            *lock(&self.events) = Some(sender);
            let (events, stops) = (self.events.clone(), self.stops.clone());
            Ok(Subscription {
                events: Box::new(receiver.into_iter()),
                stop: Box::new(move || {
                    lock(&events).take();
                    stops.fetch_add(1, Ordering::SeqCst);
                }),
            })
        }
    }

    /// PCM bytes handed over chunk by chunk; it ends when its sender goes.
    struct Feed(Receiver<Vec<u8>>, Vec<u8>);

    impl std::io::Read for Feed {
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

    fn source(fake: &Arc<FakeServer>) -> PulseAudioSource {
        source_with(fake, MemoryFile::default())
    }

    fn source_with(fake: &Arc<FakeServer>, file: MemoryFile) -> PulseAudioSource {
        PulseAudioSource::new(
            fake.clone(),
            Backoff {
                first: Duration::from_millis(20),
                max: Duration::from_millis(40),
                healthy: Duration::from_secs(10),
            },
            Box::new(file),
            Arc::new(|_: &str| None),
        )
    }

    #[test]
    fn device_names_are_checked() {
        assert!(checked_name("alsa_output.pci-0000_00_1f.3.analog-stereo").is_ok());
        assert!(checked_name("@DEFAULT_SINK@").is_ok());
        for bad in ["", "-h", "--server=evil", "a\nb", "a\0b", "\u{7f}"] {
            assert!(checked_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn processes_reads_only_the_streams() {
        let fake = FakeServer::standard();
        let processes = source(&fake).processes().unwrap();
        assert_eq!(processes.len(), 1);
        assert_eq!(processes[0].pid, crate::Pid(42));
        assert!(processes[0].is_playing);
        assert_eq!(fake.calls(), ["streams"]);
    }

    #[test]
    fn a_server_that_is_down_is_an_error_not_a_panic() {
        let fake = FakeServer::standard();
        fake.fail("info", "Connection refused");
        let source = source(&fake);
        assert!(source.output_balance().is_err());
        fake.fail("streams", "Connection reset by peer");
        assert!(source.processes().is_err());
        assert!(fake.setters().is_empty());
    }

    #[test]
    fn a_mute_that_cannot_be_looked_up_is_not_an_absent_one() {
        let failed = |side| {
            ControlState::Failed(TapError::Failed {
                step: find_step(side),
                status: 0,
            })
        };
        for (read, output_fails, input_fails) in [
            ("info", true, true),
            ("sinks", true, false),
            ("sources", false, true),
            ("streams", false, false),
        ] {
            let fake = FakeServer::standard();
            fake.fail(read, "Connection refused");
            let source = source(&fake);
            let told = |side, fails: bool| match fails {
                true => failed(side),
                false => ControlState::Present(false),
            };
            let output = told(AudioSide::Output, output_fails);
            let input = told(AudioSide::Input, input_fails);
            assert_eq!(source.output_mute(), output, "{read}");
            assert_eq!(source.input_mute(), input, "{read}");
        }
    }

    #[test]
    fn a_mute_keeps_the_systems_code_and_is_absent_only_when_the_server_said_so() {
        const REFUSED: i32 = 111;
        for side in [AudioSide::Output, AudioSide::Input] {
            let told = |answered| mute_in(side, answered, |mute: &Option<bool>| *mute);
            assert_eq!(told(Ok(Some(Some(true)))), ControlState::Present(true));
            assert_eq!(told(Ok(Some(Some(false)))), ControlState::Present(false));
            assert_eq!(told(Ok(Some(None))), ControlState::Absent, "no control");
            assert_eq!(told(Ok(None)), ControlState::Absent, "no device");
            let refused = std::io::Error::from_raw_os_error(REFUSED);
            for (error, status) in [
                (anyhow::Error::from(refused).context("no server"), REFUSED),
                (anyhow::anyhow!("no answer"), 0),
            ] {
                let step = find_step(side);
                let failed = ControlState::Failed(TapError::Failed { step, status });
                assert_eq!(told(Err(error)), failed);
            }
        }
    }

    #[test]
    fn without_a_default_device_there_is_no_mute() {
        let fake = FakeServer::standard();
        fake.answer("sinks", Answer::Sinks(Vec::new()));
        fake.answer("sources", Answer::Sources(Vec::new()));
        let source = source(&fake);
        assert_eq!(source.output_mute(), ControlState::Absent);
        assert_eq!(source.input_mute(), ControlState::Absent);
    }

    #[test]
    fn the_default_output_must_come_from_the_server() {
        let fake = FakeServer::standard();
        let source = source(&fake);
        source
            .set_default_output("bluez_output.00_1B_66_AA_BB_CC.1")
            .unwrap();
        assert!(source.set_default_output("not-there").is_err());
        assert!(source.set_default_output("--help").is_err());
        assert!(source.set_default_output("").is_err());
        assert_eq!(
            fake.setters(),
            ["set-default-sink bluez_output.00_1B_66_AA_BB_CC.1"]
        );
        let reads = fake.calls().iter().filter(|call| *call == "sinks").count();
        assert_eq!(
            reads, 2,
            "one read for the first name, one for the unknown one"
        );
    }

    #[test]
    fn device_volumes_go_to_the_default_devices_linearly_and_keep_the_balance() {
        let fake = FakeServer::standard();
        let source = source(&fake);
        source.set_volume(crate::AudioSide::Input, 0.5).unwrap();
        source.set_volume(crate::AudioSide::Input, 7.0).unwrap();
        source.set_volume(crate::AudioSide::Input, -1.0).unwrap();
        assert!(
            source
                .set_volume(crate::AudioSide::Input, f32::NAN)
                .is_err()
        );
        source.set_volume(crate::AudioSide::Output, 0.25).unwrap();
        let setters = fake.setters();
        assert_eq!(
            setters[..3],
            [
                "set-source-volume mic 32768 32768",
                "set-source-volume mic 65536 65536",
                "set-source-volume mic 0 0",
            ]
        );
        assert!(setters[3].starts_with(&format!("set-sink-volume {SPEAKERS} ")));
        assert_eq!(setters.len(), 4, "NaN changes nothing");

        let channel = |volume| server::Channel {
            position: String::new(),
            volume,
        };
        assert_eq!(device_volumes(&[], 100), [100], "unknown map: one for all");
        assert_eq!(
            device_volumes(&[channel(0), channel(0)], 100),
            [100, 100],
            "from silence: one per channel, never one for a stereo device"
        );
        assert_eq!(device_volumes(&[channel(0)], 100), [100]);
        assert_eq!(device_volumes(&vec![channel(0); 6], 7), [7; 6]);
        assert_eq!(
            device_volumes(&[channel(65536), channel(32768)], 1000),
            [1000, 500],
            "the quieter side keeps its share"
        );
        assert_eq!(device_volumes(&[channel(65536), channel(0)], 0), [0, 0]);
    }

    /// The raw volumes of the one setter `set_volume(side, volume)` sends.
    fn set_and_read(fake: &Arc<FakeServer>, side: crate::AudioSide, volume: f32) -> String {
        lock(&fake.calls).clear();
        source(fake).set_volume(side, volume).unwrap();
        let setters = fake.setters();
        assert_eq!(setters.len(), 1, "{setters:?}");
        setters[0].clone()
    }

    #[test]
    fn the_speakers_volume_is_the_raw_percent_on_every_channel() {
        let fake = FakeServer::standard();
        let stereo = |volumes: &[u32]| {
            Answer::Sinks(vec![Sink::from(sink_info(53, SPEAKERS, &[1, 2], volumes))])
        };
        let output = crate::AudioSide::Output;
        for (asked, raw) in [
            (0.0, "0 0"),
            (0.1, "6554 6554"),
            (0.5, "32768 32768"),
            (1.0, "65536 65536"),
            (1.5, "65536 65536"),
            (-0.5, "0 0"),
        ] {
            fake.answer("sinks", stereo(&[65536, 65536]));
            assert_eq!(
                set_and_read(&fake, output, asked),
                format!("set-sink-volume {SPEAKERS} {raw}"),
                "{asked}"
            );
        }
        fake.answer("sinks", stereo(&[0, 0]));
        assert_eq!(
            set_and_read(&fake, output, 0.1),
            format!("set-sink-volume {SPEAKERS} 6554 6554"),
            "up from 0 keeps both channels"
        );
        fake.answer("sinks", stereo(&[65536, 32768]));
        assert_eq!(
            set_and_read(&fake, output, 0.5),
            format!("set-sink-volume {SPEAKERS} 32768 16384"),
        );
        fake.answer(
            "sinks",
            Answer::Sinks(vec![Sink::from(sink_info(53, SPEAKERS, &[0], &[0]))]),
        );
        assert_eq!(
            set_and_read(&fake, output, 0.5),
            format!("set-sink-volume {SPEAKERS} 32768"),
            "mono"
        );
    }

    #[test]
    fn a_refused_device_volume_is_an_error() {
        let fake = FakeServer::standard();
        let source = source(&fake);
        fake.fail("set-source-volume mic 32768 32768", "Invalid argument");
        let error = source.set_volume(crate::AudioSide::Input, 0.5).unwrap_err();
        assert!(
            format!("{error:#}").contains("Invalid argument"),
            "{error:#}"
        );
        fake.answer("sinks", Answer::Sinks(Vec::new()));
        assert!(source.set_volume(crate::AudioSide::Output, 0.5).is_err());
    }

    #[test]
    fn only_a_listed_input_becomes_the_default() {
        let fake = FakeServer::standard();
        let source = source(&fake);
        source.set_default_input("mic").unwrap();
        assert!(
            source
                .set_default_input(&format!("{SPEAKERS}.monitor"))
                .is_err()
        );
        assert!(source.set_default_input("gone").is_err());
        assert_eq!(fake.setters(), ["set-default-source mic"]);
    }

    #[test]
    fn a_device_level_records_its_default_and_stops_when_dropped() {
        let fake = FakeServer::standard();
        let source = source(&fake);
        let speakers = source.start_level(crate::AudioSide::Output).unwrap();
        let mic = source.start_level(crate::AudioSide::Input).unwrap();
        assert_eq!(
            *lock(&fake.recorded),
            [DEFAULT_OUTPUT_FEED, DEFAULT_INPUT_FEED]
        );
        let feed = lock(&fake.feeds).get(&DEFAULT_INPUT_FEED).cloned().unwrap();
        feed.send(vec![0x00, 0x40]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while mic.meter().take_display_peak() == 0.0 {
            assert!(Instant::now() < deadline, "no level");
            thread::sleep(Duration::from_millis(2));
        }
        drop(feed);
        drop(mic);
        assert!(
            !lock(&fake.feeds).contains_key(&DEFAULT_INPUT_FEED),
            "mic closed"
        );
        assert!(lock(&fake.feeds).contains_key(&DEFAULT_OUTPUT_FEED));
        drop(speakers);
        assert!(lock(&fake.feeds).is_empty());
    }

    #[test]
    fn a_level_has_no_output_device_only_when_the_server_answers_with_none() {
        let sink = pipewire_sinks().remove(0);
        let name = sink.name.clone();
        let told = |answered: Result<Option<Sink>>| {
            output_there(answered)
                .map(|sink| sink.name)
                .map_err(|error| tap::not_started("read the output level", &error))
        };
        assert_eq!(told(Ok(Some(sink))), Ok(name));
        assert_eq!(told(Ok(None)), Err(TapError::NoOutputDevice));
        let refused = std::io::Error::from_raw_os_error(111);
        for (error, status) in [
            (anyhow::anyhow!("no answer"), 0),
            (anyhow::Error::from(refused).context("cannot connect"), 111),
        ] {
            let step = "read the output level";
            assert_eq!(told(Err(error)), Err(TapError::Failed { step, status }));
        }
    }

    #[test]
    fn a_level_without_a_thread_fails_with_the_systems_error() {
        let step = "read the output level";
        let told = |started| level_thread(started).map_err(|error| tap::not_started(step, &error));
        assert_eq!(told(Ok(7)), Ok(7));
        for (error, status) in [
            (std::io::Error::from_raw_os_error(11), 11),
            (std::io::Error::from_raw_os_error(12), 12),
            (std::io::ErrorKind::WouldBlock.into(), 0),
        ] {
            assert_eq!(told(Err(error)), Err(TapError::Failed { step, status }));
        }
    }

    #[test]
    fn a_level_that_cannot_reach_the_server_fails_and_starts_once_it_answers() {
        use crate::AudioSide::{Input, Output};
        let failed = |step| Some(TapError::Failed { step, status: 0 });
        let fake = FakeServer::standard();
        let source = source(&fake);
        for read in ["info", "sinks"] {
            let answer = lock(&fake.answers)[read].clone();
            fake.fail(read, "Connection refused");
            let error = source.start_level(Output).err();
            assert_eq!(error, failed("read the output level"), "{read}");
            lock(&fake.answers).insert(read.into(), answer);
            assert!(source.start_level(Output).is_ok(), "{read}");
        }
        fake.record_fails.store(true, Ordering::SeqCst);
        let error = source.start_level(Output).err();
        assert_eq!(error, failed("read the output level"));
        let error = source.start_level(Input).err();
        assert_eq!(error, failed("record the microphone"));
        fake.answer("sinks", Answer::Sinks(Vec::new()));
        let error = source.start_level(Output).err();
        assert_eq!(error, Some(TapError::NoOutputDevice));
    }

    #[test]
    fn mutes_go_to_the_default_devices() {
        let fake = FakeServer::standard();
        let source = source(&fake);
        source.set_output_mute(true).unwrap();
        source.set_output_mute(false).unwrap();
        source.set_input_mute(true).unwrap();
        assert_eq!(
            fake.setters(),
            [
                "set-sink-mute @DEFAULT_SINK@ 1",
                "set-sink-mute @DEFAULT_SINK@ 0",
                "set-source-mute mic 1"
            ]
        );
        assert_eq!(source.output_mute(), ControlState::Present(false));
        assert_eq!(source.input_mute(), ControlState::Present(false));
    }

    #[test]
    fn a_monitor_as_the_default_source_is_no_microphone() {
        let fake = FakeServer::standard();
        fake.answer(
            "info",
            Answer::Info(info_with("x", &format!("{SPEAKERS}.monitor"))),
        );
        let source = source(&fake);
        assert!(source.set_input_mute(true).is_err());
        assert_eq!(source.input_mute(), ControlState::Absent);
        assert!(fake.setters().is_empty());
    }

    #[test]
    fn balance_is_read_and_set_on_the_default_output() {
        let fake = FakeServer::standard();
        let source = source(&fake);
        let balance = source.output_balance().unwrap().unwrap();
        assert!((balance - 0.25).abs() < 1e-4);
        source.set_output_balance(0.5).unwrap();
        source.set_output_balance(0.0).unwrap();
        source.set_output_balance(9.0).unwrap();
        assert!(source.set_output_balance(f32::NAN).is_err());
        assert_eq!(
            fake.setters(),
            [
                "set-sink-volume alsa_output.pci-0000_00_1f.3.analog-stereo 32768 32768",
                "set-sink-volume alsa_output.pci-0000_00_1f.3.analog-stereo 32768 0",
                "set-sink-volume alsa_output.pci-0000_00_1f.3.analog-stereo 0 32768",
            ]
        );
    }

    #[test]
    fn mono_unordered_or_missing_outputs_have_no_balance() {
        let fake = FakeServer::standard();
        let source = source(&fake);
        let only = |sink| Answer::Sinks(vec![Sink::from(sink)]);
        fake.answer("sinks", only(sink_info(53, SPEAKERS, &[0], &[65536])));
        assert_eq!(source.output_balance().unwrap(), None);
        assert!(source.set_output_balance(0.5).is_err());
        fake.answer("sinks", only(sink_info(53, SPEAKERS, &[1, 2, 3], &[1, 2])));
        assert_eq!(source.output_balance().unwrap(), None);
        assert!(source.set_output_balance(0.5).is_err());
        fake.answer("sinks", Answer::Sinks(Vec::new()));
        assert_eq!(source.output_balance().unwrap(), None);
        assert!(source.set_output_balance(0.5).is_err());
        assert!(fake.setters().is_empty());
    }

    const FL_FR: &[u8] = &[1, 2];

    /// Two streams of pid 42 (80 stereo, 81 mono and paused) and one of pid 7, on `sink`.
    fn tap_streams_on(sink: u32) -> Vec<Stream> {
        let mut paused = on(81, sink, 42, &[0], &[50000]);
        paused.corked = true;
        vec![
            on(80, sink, 42, FL_FR, &[65536, 60000]),
            paused,
            on(90, sink, 7, FL_FR, &[65536, 65536]),
        ]
    }

    fn tap_streams() -> Answer {
        Answer::Streams(tap_streams_on(53))
    }

    /// The tap streams with a third stream of pid 42 and without stream 81.
    fn later_streams() -> Answer {
        Answer::Streams(vec![
            on(80, 53, 42, FL_FR, &[52016, 52016]),
            on(82, 53, 42, FL_FR, &[40000, 40000]),
        ])
    }

    fn tap_fake() -> Arc<FakeServer> {
        let fake = FakeServer::standard();
        fake.answer("streams", tap_streams());
        fake
    }

    fn wait_for_setter(fake: &FakeServer, call: &str) {
        wait_for(|| fake.setters().iter().any(|setter| setter == call));
    }

    #[test]
    fn a_tap_sets_every_stream_of_its_process_and_gives_them_back() {
        let fake = tap_fake();
        let source = source(&fake);
        let tap = source
            .start_tap(
                &[crate::Pid(42)],
                TapGain::centred(0.5),
                EqCurve::flat(),
                SPEAKERS,
            )
            .unwrap();
        assert_eq!(
            fake.setters(),
            [
                "set-sink-input-volume 80 52016 52016",
                "set-sink-input-volume 81 52016"
            ],
            "half the amplitude on both streams of 42, none on 7's"
        );
        assert_eq!(*lock(&fake.recorded), [80, 81]);
        drop(tap);
        assert_eq!(
            fake.setters()[2..],
            [
                "set-sink-input-volume 80 65536 60000",
                "set-sink-input-volume 81 50000"
            ]
        );
        assert!(lock(&fake.feeds).is_empty(), "the recordings ended");
    }

    /// A level that scales the streams' own volume, in the centre.
    fn relative(gain: f32) -> TapGain {
        TapGain {
            relative: true,
            ..TapGain::centred(gain)
        }
    }

    #[test]
    fn a_tap_starts_its_streams_with_its_balance() {
        for (relative, volumes) in [(false, "0 65536"), (true, "0 60000")] {
            for (balance, volumes) in [(1.0, volumes.to_owned()), (-1.0, "65536 0".to_owned())] {
                let fake = tap_fake();
                let source = source(&fake);
                let level = TapGain {
                    gain: 1.0,
                    relative,
                    balance,
                };
                let _tap = source
                    .start_tap(&[crate::Pid(42)], level, EqCurve::flat(), SPEAKERS)
                    .unwrap();
                assert_eq!(
                    fake.setters().first(),
                    Some(&format!("set-sink-input-volume 80 {volumes}")),
                    "{level:?}: the first write has the balance"
                );
            }
        }
    }

    #[test]
    fn a_new_gain_or_balance_reaches_the_streams() {
        let fake = tap_fake();
        let source = source(&fake);
        let tap = source
            .start_tap(
                &[crate::Pid(42)],
                TapGain::centred(0.5),
                EqCurve::flat(),
                SPEAKERS,
            )
            .unwrap();
        let meter = tap.meter();
        meter.set_level(2.0, false, 0.0);
        wait_for_setter(&fake, "set-sink-input-volume 80 82570 82570");
        wait_for_setter(&fake, "set-sink-input-volume 81 82570");
        meter.set_level(1.0, false, 1.0);
        wait_for_setter(&fake, "set-sink-input-volume 80 0 65536");
        wait_for_setter(&fake, "set-sink-input-volume 81 65536");
        let before = fake.setters().len();
        thread::sleep(Duration::from_millis(250));
        assert_eq!(
            fake.setters().len(),
            before,
            "nothing changed: nothing sent"
        );
    }

    #[test]
    fn a_relative_tap_scales_each_stream_from_its_own_volume_and_can_turn_absolute() {
        let fake = tap_fake();
        let source = source(&fake);
        let tap = source
            .start_tap(
                &[crate::Pid(42)],
                relative(0.125),
                EqCurve::flat(),
                SPEAKERS,
            )
            .unwrap();
        assert_eq!(
            fake.setters(),
            [
                "set-sink-input-volume 80 32768 30000",
                "set-sink-input-volume 81 25000"
            ],
            "half of each stream's own volume, never 100 % first"
        );
        let meter = tap.meter();
        assert!(meter.level().relative);
        meter.set_level(0.125, false, 0.0);
        wait_for_setter(&fake, "set-sink-input-volume 80 32768 32768");
        wait_for_setter(&fake, "set-sink-input-volume 81 32768");
        meter.set_level(1.0, true, 0.0);
        wait_for_setter(&fake, "set-sink-input-volume 81 50000");
        wait_for_setter(&fake, "set-sink-input-volume 80 65536 60000");
        drop(tap);
        assert_eq!(
            fake.setters()[fake.setters().len() - 2..],
            [
                "set-sink-input-volume 80 65536 60000",
                "set-sink-input-volume 81 50000"
            ]
        );
    }

    /// The volumes before of stream `index` in `file`.
    fn listed_before(file: &MemoryFile, index: u32) -> Option<Vec<u32>> {
        let left = crate::linux::audio::restore::decode(&file.read()?)?;
        Some(left.streams.get(&index)?.volumes.clone())
    }

    /// A tap on pid 42 at `gain`, relative or not, whose stream 81 the user then sets to
    /// `volume` in the mixer (80 keeps what the tap set); the setters from then on, through
    /// the tap's end, and what 81 was listed with meanwhile.
    fn changed_in_the_mixer(gain: f32, relative: bool, volume: u32) -> (Vec<String>, Vec<u32>) {
        let fake = tap_fake();
        let file = MemoryFile::default();
        let source = source_with(&fake, file.clone());
        let (on_update, _updates) = collect_updates();
        let _watch = source.watch(on_update).unwrap();
        wait_for(|| fake.subscribes.load(Ordering::SeqCst) == 1);
        let level = TapGain {
            relative,
            ..TapGain::centred(gain)
        };
        let tap = source
            .start_tap(&[crate::Pid(42)], level, EqCurve::flat(), SPEAKERS)
            .unwrap();
        let set = fake.setters();
        let volumes = |setter: &str| -> Vec<u32> {
            setter
                .split(' ')
                .skip(2)
                .map(|volume| volume.parse().unwrap())
                .collect()
        };
        let mut streams = tap_streams_on(53);
        streams[0] = on(80, 53, 42, FL_FR, &volumes(&set[0]));
        streams[1].channels[0].volume = volume;
        fake.answer("streams", Answer::Streams(streams));
        let reads = || fake.reads_on("streams", "toolcrab-audio-tap");
        let before = reads();
        assert!(fake.send(Facility::SinkInput));
        wait_for(|| reads() > before);
        // The tap handles one message at a time: its next read comes after it handled the
        // change, and reading the same streams again changes nothing.
        source.hub().wake();
        wait_for(|| reads() > before + 1);
        let listed = listed_before(&file, 81).unwrap();
        drop(tap);
        (fake.setters()[set.len()..].to_vec(), listed)
    }

    #[test]
    fn a_volume_set_in_the_mixer_under_a_relative_tap_is_kept_and_given_back() {
        let (setters, listed) = changed_in_the_mixer(0.125, true, 20000);
        assert_eq!(listed, [40000], "20000 at half: 40000 its own, in the file");
        assert_eq!(
            setters,
            [
                "set-sink-input-volume 80 65536 60000",
                "set-sink-input-volume 81 40000"
            ],
            "nothing set meanwhile (still lowered from it), then given back"
        );
        let (setters, listed) = changed_in_the_mixer(0.125, true, 25100);
        assert_eq!(listed, [50000], "a rounding difference is no change");
        assert_eq!(setters[1], "set-sink-input-volume 81 50000");
        let (setters, listed) = changed_in_the_mixer(0.125, true, 60000);
        assert_eq!(listed, [65536], "no louder than 100 % (it had less)");
        assert_eq!(
            [setters[0].as_str(), setters[2].as_str()],
            [
                "set-sink-input-volume 81 32768",
                "set-sink-input-volume 81 65536"
            ],
            "lowered from that"
        );
        let (setters, listed) = changed_in_the_mixer(0.0, true, 30000);
        assert_eq!(listed, [30000], "silenced: taken as is");
        assert_eq!(
            setters,
            [
                "set-sink-input-volume 81 0",
                "set-sink-input-volume 80 65536 60000",
                "set-sink-input-volume 81 30000"
            ],
            "silenced again, then given the new volume back"
        );
    }

    #[test]
    fn a_volume_set_in_the_mixer_under_an_absolute_tap_is_not_its_own() {
        let (setters, listed) = changed_in_the_mixer(0.125, false, 20000);
        assert_eq!(listed, [50000]);
        assert_eq!(setters[1], "set-sink-input-volume 81 50000");
    }

    #[test]
    fn a_ramp_on_a_server_that_shows_its_writes_late_is_not_taken_for_the_mixer() {
        let fake = tap_fake();
        fake.lags.store(true, Ordering::SeqCst);
        let source = source(&fake);
        let (on_update, _updates) = collect_updates();
        let _watch = source.watch(on_update).unwrap();
        wait_for(|| fake.subscribes.load(Ordering::SeqCst) == 1);
        let taps = [crate::Pid(42), crate::Pid(7)].map(|pid| {
            source
                .start_tap(&[pid], relative(1.0), EqCurve::flat(), SPEAKERS)
                .unwrap()
        });
        for step in 1..=12 {
            for tap in &taps {
                tap.meter().set_level(1.0 - step as f32 * 0.07, true, 0.0);
            }
            thread::sleep(Duration::from_millis(25));
        }
        thread::sleep(Duration::from_millis(400));
        let given = fake.setters().len();
        drop(taps);
        let mut back = fake.setters()[given..].to_vec();
        back.sort();
        assert_eq!(
            back,
            [
                "set-sink-input-volume 80 65536 60000",
                "set-sink-input-volume 81 50000",
                "set-sink-input-volume 90 65536 65536"
            ],
            "each stream gets exactly what it had"
        );
    }

    /// `stream` of the app named Player.
    fn player(mut stream: Stream) -> Stream {
        stream
            .properties
            .insert("application.name".into(), "Player".into());
        stream
    }

    #[test]
    fn a_stream_that_ends_lowered_gives_its_volume_back_to_the_apps_next_stream() {
        let fake = FakeServer::standard();
        fake.answer(
            "streams",
            Answer::Streams(vec![
                player(on(80, 53, 42, FL_FR, &[65536, 60000])),
                player(on(81, 53, 42, &[0], &[50000])),
            ]),
        );
        let source = source(&fake);
        let (on_update, _updates) = collect_updates();
        let _watch = source.watch(on_update).unwrap();
        wait_for(|| fake.subscribes.load(Ordering::SeqCst) == 1);
        let tap = source
            .start_tap(
                &[crate::Pid(42)],
                relative(0.125),
                EqCurve::flat(),
                SPEAKERS,
            )
            .unwrap();
        fake.answer(
            "streams",
            Answer::Streams(vec![player(on(80, 53, 42, FL_FR, &[32768, 30000]))]),
        );
        assert!(fake.send(Facility::SinkInput));
        wait_for(|| !lock(&fake.feeds).contains_key(&81));
        drop(tap);
        let given = fake.setters().len();
        fake.answer(
            "streams",
            Answer::Streams(vec![
                player(on(80, 53, 42, FL_FR, &[65536, 60000])),
                player(on(95, 53, 7, &[0], &[25000])),
            ]),
        );
        assert!(fake.send(Facility::SinkInput));
        wait_for_setter(&fake, "set-sink-input-volume 95 50000");
        assert_eq!(fake.setters()[given..], ["set-sink-input-volume 95 50000"]);
        fake.answer(
            "streams",
            Answer::Streams(vec![player(on(96, 53, 7, &[0], &[25000]))]),
        );
        assert!(fake.send(Facility::SinkInput));
        thread::sleep(Duration::from_millis(100));
        assert_eq!(
            fake.setters().len(),
            given + 1,
            "given back once, then forgotten"
        );
    }

    #[test]
    fn a_new_stream_of_a_tapped_process_gets_the_volume_and_an_ended_one_is_let_go() {
        let fake = tap_fake();
        let source = source(&fake);
        let (on_update, _updates) = collect_updates();
        let _watch = source.watch(on_update).unwrap();
        wait_for(|| fake.subscribes.load(Ordering::SeqCst) == 1);
        let tap = source
            .start_tap(
                &[crate::Pid(42)],
                TapGain::centred(0.5),
                EqCurve::flat(),
                SPEAKERS,
            )
            .unwrap();
        fake.answer("streams", later_streams());
        assert!(fake.send(Facility::SinkInput));
        wait_for_setter(&fake, "set-sink-input-volume 82 52016 52016");
        wait_for(|| !lock(&fake.feeds).contains_key(&81));
        drop(tap);
        assert_eq!(
            fake.setters()[3..],
            [
                "set-sink-input-volume 80 65536 60000",
                "set-sink-input-volume 82 40000 40000"
            ],
            "81 ended before: nothing to give back"
        );
    }

    #[test]
    fn a_stream_that_is_gone_at_the_end_does_not_stop_the_others_from_being_given_back() {
        let fake = tap_fake();
        let source = source(&fake);
        let tap = source
            .start_tap(
                &[crate::Pid(42)],
                TapGain::centred(0.5),
                EqCurve::flat(),
                SPEAKERS,
            )
            .unwrap();
        fake.fail("set-sink-input-volume 80 65536 60000", "No such entity");
        drop(tap);
        assert_eq!(
            fake.setters().last().unwrap(),
            "set-sink-input-volume 81 50000"
        );
    }

    #[test]
    fn a_tap_towards_another_device_moves_the_streams_there_and_back() {
        let fake = tap_fake();
        let source = source(&fake);
        let changes = |calls: &[String]| -> Vec<String> {
            calls
                .iter()
                .filter(|call| call.starts_with("move-") || call.starts_with("set-"))
                .cloned()
                .collect()
        };
        let tap = source
            .start_tap(
                &[crate::Pid(42)],
                TapGain::centred(1.0),
                EqCurve::flat(),
                "bluez_output.00_1B_66_AA_BB_CC.1",
            )
            .unwrap();
        assert_eq!(
            changes(&fake.calls()),
            [
                "move-sink-input 80 bluez_output.00_1B_66_AA_BB_CC.1",
                "set-sink-input-volume 80 65536 65536",
                "move-sink-input 81 bluez_output.00_1B_66_AA_BB_CC.1",
                "set-sink-input-volume 81 65536",
            ]
        );
        let before = fake.calls().len();
        drop(tap);
        assert_eq!(
            changes(&fake.calls()[before..]),
            [
                "move-sink-input 80 alsa_output.pci-0000_00_1f.3.analog-stereo",
                "set-sink-input-volume 80 65536 60000",
                "move-sink-input 81 alsa_output.pci-0000_00_1f.3.analog-stereo",
                "set-sink-input-volume 81 50000",
            ]
        );
    }

    #[test]
    fn a_tap_fails_without_streams_device_or_server_and_changes_nothing() {
        let fake = tap_fake();
        let source = source(&fake);
        let error = |result: Result<Box<dyn VolumeTap>, TapError>| result.err().unwrap();
        assert_eq!(
            error(source.start_tap(
                &[crate::Pid(5)],
                TapGain::centred(0.5),
                EqCurve::flat(),
                SPEAKERS
            )),
            TapError::ProcessesGone
        );
        assert_eq!(
            error(source.start_tap(&[], TapGain::centred(0.5), EqCurve::flat(), SPEAKERS)),
            TapError::ProcessesGone
        );
        for output in ["not-there", "--server=x", ""] {
            assert_eq!(
                error(source.start_tap(
                    &[crate::Pid(42)],
                    TapGain::centred(0.5),
                    EqCurve::flat(),
                    output
                )),
                TapError::NoOutputDevice
            );
        }
        fake.answer("streams", Answer::Streams(Vec::new()));
        let gone = Some(TapError::ProcessesGone);
        assert_eq!(source.start_meter(&[crate::Pid(42)]).err(), gone);
        assert!(fake.setters().is_empty());
        assert!(lock(&fake.feeds).is_empty());
    }

    #[test]
    fn a_tap_that_cannot_read_the_server_fails_and_starts_once_it_answers() {
        for read in ["streams", "info", "sinks"] {
            let fake = tap_fake();
            let source = source(&fake);
            let start = || {
                source.start_tap(
                    &[crate::Pid(42)],
                    TapGain::centred(0.5),
                    EqCurve::flat(),
                    SPEAKERS,
                )
            };
            let failed = TapError::Failed {
                step: "read the app's streams",
                status: 0,
            };
            let answer = lock(&fake.answers)[read].clone();
            fake.fail(read, "Connection refused");
            assert_eq!(start().err(), Some(failed.clone()), "{read}");
            let meter = source.start_meter(&[crate::Pid(42)]).err();
            assert_eq!(meter, (read == "streams").then_some(failed), "{read}");
            assert!(fake.setters().is_empty(), "{read}");
            lock(&fake.answers).insert(read.into(), answer);
            assert!(start().is_ok(), "{read}");
        }
    }

    #[test]
    fn a_tap_whose_recordings_fail_still_sets_the_volume() {
        let fake = tap_fake();
        fake.record_fails.store(true, Ordering::SeqCst);
        let source = source(&fake);
        let tap = source
            .start_tap(
                &[crate::Pid(42)],
                TapGain::centred(0.0),
                EqCurve::flat(),
                SPEAKERS,
            )
            .unwrap();
        assert_eq!(fake.setters()[0], "set-sink-input-volume 80 0 0");
        assert!(lock(&fake.recorded).is_empty());
        drop(tap);
    }

    #[test]
    fn the_changed_streams_are_in_the_state_file_while_a_tap_runs() {
        let fake = tap_fake();
        let file = MemoryFile::default();
        let source = source_with(&fake, file.clone());
        let tap = source
            .start_tap(
                &[crate::Pid(42)],
                TapGain::centred(0.5),
                EqCurve::flat(),
                SPEAKERS,
            )
            .unwrap();
        let left = crate::linux::audio::restore::decode(&file.read().unwrap()).unwrap();
        assert_eq!(left.server, "pw|1:2");
        assert_eq!(left.streams.keys().copied().collect::<Vec<_>>(), [80, 81]);
        drop(tap);
        assert_eq!(file.read(), None);
    }

    #[test]
    fn a_stream_without_a_process_is_tapped_listed_and_given_back_by_its_identity_pid() {
        let id = "io.github.celluloid_player.Celluloid";
        let mut pidless: Stream = stream_info(95, 53, None, FL_FR, &[65536, 65536]).into();
        pidless.properties = [("application.name".to_string(), id.to_string())].into();
        let mut streams = tap_streams_on(53);
        streams.push(pidless);
        let fake = FakeServer::standard();
        fake.answer("streams", Answer::Streams(streams));
        let file = MemoryFile::default();
        let source = source_with(&fake, file.clone());
        let pid = crate::linux::audio::server::identity_pid(id);
        let processes = source.processes().unwrap();
        let row = processes
            .iter()
            .find(|process| process.pid.0 == pid)
            .unwrap();
        assert_eq!(
            row.app.as_ref().unwrap().name,
            id,
            "no desktop entry: the raw name"
        );
        let tap = source
            .start_tap(
                &[crate::Pid(pid)],
                TapGain::centred(0.5),
                EqCurve::flat(),
                SPEAKERS,
            )
            .unwrap();
        assert_eq!(fake.setters(), ["set-sink-input-volume 95 52016 52016"]);
        let left = crate::linux::audio::restore::decode(&file.read().unwrap()).unwrap();
        assert_eq!(
            left.streams[&95].pid, pid,
            "the ledger keeps the identity pid"
        );
        drop(tap);
        assert_eq!(
            fake.setters()[1..],
            ["set-sink-input-volume 95 65536 65536"]
        );
        let crashed = MemoryFile::default();
        *lock(&crashed.text) = Some(format!(
            r#"{{"server":"pw|1:2","streams":[{{"index":95,"pid":{pid},"volumes":[1000,2000]}}]}}"#
        ));
        source_with(&fake, crashed).hub().recover();
        assert_eq!(
            fake.setters()[2..],
            ["set-sink-input-volume 95 1000 2000"],
            "a crashed run's change is given back to the same pid-less stream"
        );
    }

    fn crashed(server: &str) -> MemoryFile {
        let file = MemoryFile::default();
        *lock(&file.text) = Some(format!(
            r#"{{"server":"{server}","streams":[
                {{"index":80,"pid":42,"volumes":[1000,2000],"sink":null}},
                {{"index":90,"pid":99,"volumes":[3000,3000],"sink":null}}]}}"#
        ));
        file
    }

    #[test]
    fn what_a_crashed_run_changed_is_given_back_once_on_the_same_server() {
        let fake = tap_fake();
        let file = crashed("pw|1:2");
        let source = source_with(&fake, file.clone());
        source.hub().recover();
        source.hub().recover();
        assert_eq!(
            fake.setters(),
            ["set-sink-input-volume 80 1000 2000"],
            "90 belongs to another process now"
        );
        assert_eq!(file.read(), None);
    }

    #[test]
    fn a_remembered_app_from_an_earlier_server_run_gets_its_volume_back_at_the_next_start() {
        let fake = FakeServer::standard();
        fake.answer(
            "streams",
            Answer::Streams(vec![
                player(on(95, 53, 7, &[0], &[25000])),
                player(on(96, 53, 8, &[0], &[30000])),
            ]),
        );
        let file = MemoryFile::default();
        *lock(&file.text) = Some(
            r#"{"server":"pw|9:9","streams":[],"remembered":[
                {"app":"Player","before":[50000],"lowered":[25000]}]}"#
                .into(),
        );
        source_with(&fake, file.clone()).hub().recover();
        assert_eq!(fake.setters(), ["set-sink-input-volume 95 50000"]);
        assert_eq!(file.read(), None, "given back: nothing left");
    }

    #[test]
    fn a_stream_a_crash_left_lowered_that_ended_gives_its_volume_to_the_apps_next_stream() {
        let fake = FakeServer::standard();
        fake.answer(
            "streams",
            Answer::Streams(vec![player(on(95, 53, 7, &[0], &[25000]))]),
        );
        let file = MemoryFile::default();
        *lock(&file.text) = Some(
            r#"{"server":"pw|1:2","streams":[
                {"index":81,"pid":42,"volumes":[50000],"keys":["Player"],"lowered":[25000]}]}"#
                .into(),
        );
        source_with(&fake, file.clone()).hub().recover();
        assert_eq!(fake.setters(), ["set-sink-input-volume 95 50000"]);
        assert_eq!(file.read(), None);
    }

    #[test]
    fn what_a_crashed_run_changed_on_another_server_run_is_dropped() {
        let fake = tap_fake();
        let file = crashed("pw|9:9");
        let source = source_with(&fake, file.clone());
        let tap = source
            .start_tap(
                &[crate::Pid(7)],
                TapGain::centred(1.0),
                EqCurve::flat(),
                SPEAKERS,
            )
            .unwrap();
        assert_eq!(fake.setters(), ["set-sink-input-volume 90 65536 65536"]);
        drop(tap);
        let file = MemoryFile::default();
        *lock(&file.text) = Some("{not json".into());
        source_with(&fake, file.clone()).hub().recover();
        assert_eq!(file.read(), None, "a corrupt file is removed");
    }

    #[test]
    fn a_meter_measures_its_streams_and_never_changes_them() {
        let fake = tap_fake();
        let source = source(&fake);
        let meter_tap = source.start_meter(&[crate::Pid(42)]).unwrap();
        let meter = meter_tap.meter();
        assert_eq!(meter.sample_rate(), Some(32_000.0));
        assert_eq!(*lock(&fake.recorded), [80, 81]);
        let full: Vec<u8> = [i16::MIN, 0, 0]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        lock(&fake.feeds)[&80].send(full).unwrap();
        wait_for(|| meter.take_display_peak() == 1.0);
        lock(&fake.feeds).remove(&80);
        lock(&fake.feeds)[&81].send(vec![0, 0, 0]).unwrap();
        drop(meter_tap);
        assert!(fake.setters().is_empty());
        assert!(lock(&fake.feeds).is_empty());
    }

    #[test]
    fn a_meter_needs_streams_but_not_recordings() {
        let fake = tap_fake();
        let source = source(&fake);
        assert_eq!(
            source.start_meter(&[crate::Pid(5)]).err(),
            Some(TapError::ProcessesGone)
        );
        fake.record_fails.store(true, Ordering::SeqCst);
        let tap = source.start_meter(&[crate::Pid(42)]).unwrap();
        assert!(lock(&fake.recorded).is_empty());
        drop(tap);
        assert!(fake.setters().is_empty(), "a meter never changes a stream");
    }

    fn changes(calls: &[String]) -> Vec<String> {
        calls
            .iter()
            .filter(|call| call.starts_with("move-") || call.starts_with("set-"))
            .cloned()
            .collect()
    }

    #[test]
    fn a_tap_rebuilt_towards_the_default_brings_the_streams_back_from_the_routed_device() {
        let fake = tap_fake();
        let file = MemoryFile::default();
        let source = source_with(&fake, file.clone());
        let routed = source
            .start_tap(
                &[crate::Pid(42)],
                TapGain::centred(0.5),
                EqCurve::flat(),
                HEADPHONES,
            )
            .unwrap();
        fake.answer("streams", Answer::Streams(tap_streams_on(61)));
        let before = fake.calls().len();
        let back = source
            .start_tap(
                &[crate::Pid(42)],
                TapGain::centred(0.5),
                EqCurve::flat(),
                SPEAKERS,
            )
            .unwrap();
        drop(routed);
        assert_eq!(
            changes(&fake.calls()[before..]),
            [
                format!("move-sink-input 80 {SPEAKERS}"),
                "set-sink-input-volume 80 52016 52016".into(),
                format!("move-sink-input 81 {SPEAKERS}"),
                "set-sink-input-volume 81 52016".into(),
            ],
            "the old tap gives nothing back: the new one holds the streams"
        );
        fake.answer("streams", tap_streams());
        let before = fake.calls().len();
        drop(back);
        assert_eq!(
            changes(&fake.calls()[before..]),
            [
                "set-sink-input-volume 80 65536 60000",
                "set-sink-input-volume 81 50000"
            ],
            "the first volumes; back home already: no move"
        );
        assert_eq!(file.read(), None);
    }

    #[test]
    fn a_tap_on_the_default_device_keeps_its_streams_there_when_the_default_changes() {
        let fake = tap_fake();
        fake.answer("info", Answer::Info(info_with(HEADPHONES, "mic")));
        fake.answer("streams", Answer::Streams(tap_streams_on(61)));
        let source = source(&fake);
        let (on_update, _updates) = collect_updates();
        let _watch = source.watch(on_update).unwrap();
        wait_for(|| fake.subscribes.load(Ordering::SeqCst) == 1);
        let tap = source
            .start_tap(
                &[crate::Pid(42)],
                TapGain::centred(0.5),
                EqCurve::flat(),
                HEADPHONES,
            )
            .unwrap();
        assert!(!fake.calls().iter().any(|call| call.starts_with("move-")));
        fake.answer("info", Answer::Info(info()));
        fake.answer("streams", tap_streams());
        assert!(fake.send(Facility::SinkInput));
        wait_for(|| {
            let calls = fake.calls();
            [80, 81]
                .iter()
                .all(|index| calls.contains(&format!("move-sink-input {index} {HEADPHONES}")))
        });
        fake.answer("streams", Answer::Streams(tap_streams_on(61)));
        let before = fake.calls().len();
        drop(tap);
        assert_eq!(
            changes(&fake.calls()[before..])
                .iter()
                .filter(|call| call.starts_with("move-"))
                .count(),
            2,
            "they go back where the server put them: the new default"
        );
    }

    fn moves(calls: &[String]) -> Vec<String> {
        let mut moves = changes(calls);
        moves.retain(|call| call.starts_with("move-"));
        moves
    }

    /// The moves of the two streams of pid 42 to `sink`.
    fn both_to(sink: &str) -> [String; 2] {
        [80, 81].map(|index| format!("move-sink-input {index} {sink}"))
    }

    /// Where the streams of pid 42, on the speakers, go when a tap towards the headphones ends:
    /// the default was `first` when it started and is `last` (none: not readable) at its end.
    fn moves_at_the_end(first: &str, last: Option<&str>) -> Vec<String> {
        let fake = tap_fake();
        fake.answer("info", Answer::Info(info_with(first, "mic")));
        let file = MemoryFile::default();
        let source = source_with(&fake, file.clone());
        let level = TapGain::centred(1.0);
        let tap = source
            .start_tap(&[crate::Pid(42)], level, EqCurve::flat(), HEADPHONES)
            .unwrap();
        assert_eq!(moves(&fake.calls()), both_to(HEADPHONES));
        fake.answer("streams", Answer::Streams(tap_streams_on(61)));
        match last {
            Some(last) => fake.answer("info", Answer::Info(info_with(last, "mic"))),
            None => fake.fail("info", "Timeout"),
        }
        let before = fake.calls().len();
        drop(tap);
        assert_eq!(file.read(), None, "given back");
        moves(&fake.calls()[before..])
    }

    #[test]
    fn a_routed_app_goes_back_to_the_default_device_of_now() {
        assert_eq!(
            moves_at_the_end(SPEAKERS, Some(HEADPHONES)),
            both_to(HEADPHONES)
        );
        assert_eq!(
            moves_at_the_end(SPEAKERS, Some(SPEAKERS)),
            both_to(SPEAKERS)
        );
    }

    #[test]
    fn a_routed_app_goes_back_to_its_noted_device_without_a_default_to_go_to() {
        for last in [None, Some("gone"), Some("--server=evil")] {
            assert_eq!(
                moves_at_the_end(SPEAKERS, last),
                both_to(SPEAKERS),
                "{last:?}"
            );
        }
    }

    #[test]
    fn a_routed_app_that_was_not_on_the_default_device_goes_back_to_its_own() {
        for last in [HEADPHONES, SPEAKERS] {
            assert_eq!(
                moves_at_the_end(HEADPHONES, Some(last)),
                both_to(SPEAKERS),
                "{last}"
            );
        }
    }

    #[test]
    fn an_app_routed_to_the_old_default_device_goes_back_to_the_default_of_now() {
        let fake = tap_fake();
        let source = source(&fake);
        let start = |output| {
            let level = TapGain::centred(1.0);
            source
                .start_tap(&[crate::Pid(42)], level, EqCurve::flat(), output)
                .unwrap()
        };
        let first = start(HEADPHONES);
        fake.answer("streams", Answer::Streams(tap_streams_on(61)));
        fake.answer("info", Answer::Info(info_with(HEADPHONES, "mic")));
        let second = start(SPEAKERS);
        drop(first);
        fake.answer("streams", tap_streams());
        let before = fake.calls().len();
        drop(second);
        assert_eq!(moves(&fake.calls()[before..]), both_to(HEADPHONES));
    }

    #[test]
    fn a_crashed_route_goes_back_to_the_default_device_of_now_when_its_home_was_the_default() {
        for (noted, back) in [
            (r#","home_was_default":true"#, HEADPHONES),
            (r#","home_was_default":false"#, SPEAKERS),
            (r#","home_was_default":"yes""#, SPEAKERS),
            ("", SPEAKERS),
        ] {
            let fake = tap_fake();
            fake.answer("info", Answer::Info(info_with(HEADPHONES, "mic")));
            fake.answer("streams", Answer::Streams(tap_streams_on(61)));
            let file = MemoryFile::default();
            *lock(&file.text) = Some(format!(
                r#"{{"server":"pw|1:2","streams":[
                    {{"index":80,"pid":42,"volumes":[1000,2000],"sink":"{SPEAKERS}"{noted}}}]}}"#
            ));
            source_with(&fake, file.clone()).hub().recover();
            assert_eq!(
                changes(&fake.calls()),
                [
                    format!("move-sink-input 80 {back}"),
                    "set-sink-input-volume 80 1000 2000".into(),
                ],
                "{noted:?}"
            );
            assert_eq!(file.read(), None);
        }
    }

    #[test]
    fn a_failed_give_back_stays_listed_and_is_retried_at_the_next_start() {
        let fake = tap_fake();
        let file = MemoryFile::default();
        let source = source_with(&fake, file.clone());
        let tap = source
            .start_tap(
                &[crate::Pid(42)],
                TapGain::centred(0.5),
                EqCurve::flat(),
                SPEAKERS,
            )
            .unwrap();
        fake.fail("set-sink-input-volume 80 65536 60000", "Timeout");
        drop(tap);
        let left = crate::linux::audio::restore::decode(&file.read().unwrap()).unwrap();
        assert_eq!(left.streams.keys().copied().collect::<Vec<_>>(), [80]);
        source.hub().recover();
        assert!(file.read().is_some(), "still failing: still listed");
        fake.answer("set-sink-input-volume 80 65536 60000", Answer::Done);
        let tap = source
            .start_tap(
                &[crate::Pid(7)],
                TapGain::centred(1.0),
                EqCurve::flat(),
                SPEAKERS,
            )
            .unwrap();
        let retries = fake
            .setters()
            .iter()
            .filter(|call| *call == "set-sink-input-volume 80 65536 60000")
            .count();
        assert_eq!(
            retries, 3,
            "at the end, at the failed recovery, at the next start"
        );
        drop(tap);
        assert_eq!(file.read(), None);
    }

    #[test]
    fn a_failed_give_back_of_a_stream_that_ended_is_forgotten() {
        let fake = tap_fake();
        let file = MemoryFile::default();
        let source = source_with(&fake, file.clone());
        let tap = source
            .start_tap(
                &[crate::Pid(42)],
                TapGain::centred(0.5),
                EqCurve::flat(),
                SPEAKERS,
            )
            .unwrap();
        fake.fail("set-sink-input-volume 80 65536 60000", "No such entity");
        fake.answer("streams", Answer::Streams(Vec::new()));
        drop(tap);
        assert_eq!(file.read(), None);
    }

    #[test]
    fn a_hub_that_finds_the_file_taken_gives_nothing_back() {
        let fake = tap_fake();
        let file = crashed("pw|1:2");
        let hub = crate::linux::audio::tap::Hub::new(fake.clone(), Box::new(file.clone()));
        assert_eq!(
            hub.recover_unless(|| true).unwrap(),
            VolumesBack::NothingLeft
        );
        assert!(fake.setters().is_empty());
        assert!(file.read().is_some(), "kept for the hub that has it");
        assert_eq!(
            hub.recover_unless(|| false).unwrap(),
            VolumesBack::Except(vec!["process 99".into()]),
            "its stream is another process's now"
        );
        assert_eq!(fake.setters(), ["set-sink-input-volume 80 1000 2000"]);
        assert_eq!(file.read(), None);
    }

    /// What [`Hub::recover_all`] tells for the list `text` and the streams of `fake`, with
    /// `meanwhile` run in its pause, and whether the list is still there.
    fn recovered(
        fake: &Arc<FakeServer>,
        text: &str,
        meanwhile: impl FnOnce(),
    ) -> (Result<VolumesBack>, bool) {
        let file = MemoryFile::default();
        *lock(&file.text) = Some(text.into());
        let hub = Hub::new(fake.clone(), Box::new(file.clone()));
        let back = hub.recover_all(
            || false,
            |time| {
                meanwhile();
                std::thread::sleep(time);
            },
        );
        (back, file.read().is_some())
    }

    const LOWERED: &str = r#"{"server":"pw|1:2","streams":[
        {"index":80,"pid":42,"volumes":[65536,65536],"keys":["media.role=music","Player"],
         "lowered":[30000,30000]}]}"#;

    #[test]
    fn a_recovery_names_the_apps_that_wait_for_their_volume() {
        let except = |name: &str| VolumesBack::Except(vec![name.into()]);
        let set = LOWERED.replace("[30000,30000]", "[]");
        let other = |text: &str| text.replace("pw|1:2", "pw|9:9");
        let role_only = LOWERED.replace(r#","Player""#, "");
        let unnamed = set.replace(r#""media.role=music","Player""#, "");
        for (text, closed, back, stays) in [
            (LOWERED.to_string(), false, VolumesBack::All, false),
            (set.clone(), false, VolumesBack::All, false),
            (LOWERED.to_string(), true, except("Player"), true),
            (set.clone(), true, except("Player"), false),
            (other(LOWERED), true, except("Player"), true),
            (other(&set), true, except("Player"), false),
            (role_only, true, except("an app that plays music"), true),
            (unnamed, true, except("process 42"), false),
            (
                LOWERED.replace("65536,65536", "30000,30000"),
                true,
                VolumesBack::All,
                false,
            ),
        ] {
            let fake = tap_fake();
            if closed {
                fake.answer("streams", Answer::Streams(Vec::new()));
            }
            let (told, left) = recovered(&fake, &text, || ());
            assert_eq!((told.unwrap(), left), (back, stays), "{closed} {text}");
        }
        assert_eq!(
            recovered(&tap_fake(), "{not json", || ()).0.unwrap(),
            VolumesBack::NothingLeft
        );
    }

    #[test]
    fn a_recovery_looks_again_before_it_names_an_app() {
        let open = |volume| {
            let mut stream = player(on(95, 53, 7, FL_FR, &[volume; 2]));
            let role = ("media.role".to_owned(), "music".to_owned());
            stream.properties.extend([role]);
            Answer::Streams(vec![stream])
        };
        let own = tap_fake();
        own.answer("streams", open(50000));
        let (told, left) = recovered(&own, LOWERED, || ());
        assert_eq!((told.unwrap(), left), (VolumesBack::All, false));
        assert!(own.setters().is_empty(), "it plays at its own volume");

        let late = tap_fake();
        late.answer("streams", open(50000));
        let restored = late.clone();
        let (told, left) = recovered(&late, LOWERED, || restored.answer("streams", open(30000)));
        assert_eq!((told.unwrap(), left), (VolumesBack::All, false));
        assert_eq!(late.setters(), ["set-sink-input-volume 95 65536 65536"]);

        let refused = tap_fake();
        refused.fail("set-sink-input-volume 80 65536 65536", "Timeout");
        let (told, left) = recovered(&refused, LOWERED, || ());
        let waits = VolumesBack::Except(vec!["Player".into()]);
        assert_eq!((told.unwrap(), left), (waits, true));
        assert_eq!(refused.setters().len(), 2);

        let silent = tap_fake();
        silent.fail("info", "Connection refused");
        let (told, left) = recovered(&silent, LOWERED, || ());
        assert!(told.is_err() && left, "the list waits for the server");
    }

    #[test]
    fn a_crash_list_is_kept_while_the_server_does_not_answer() {
        let fake = tap_fake();
        let file = crashed("pw|1:2");
        let source = source_with(&fake, file.clone());
        fake.fail("info", "Connection refused");
        source.hub().recover();
        assert!(file.read().is_some());
        assert!(fake.setters().is_empty());
        fake.answer("info", Answer::Info(info()));
        source.hub().recover();
        assert_eq!(fake.setters(), ["set-sink-input-volume 80 1000 2000"]);
        assert_eq!(file.read(), None);
    }

    #[test]
    fn a_stream_that_starts_while_a_tap_starts_is_taken() {
        let fake = tap_fake();
        let source = source(&fake);
        let (hub, late) = (source.hub(), fake.clone());
        *lock(&fake.after_list) = Some(Box::new(move || {
            late.answer("streams", later_streams());
            hub.wake();
        }));
        let tap = source
            .start_tap(
                &[crate::Pid(42)],
                TapGain::centred(0.5),
                EqCurve::flat(),
                SPEAKERS,
            )
            .unwrap();
        wait_for_setter(&fake, "set-sink-input-volume 82 52016 52016");
        drop(tap);
    }

    #[test]
    fn a_restarted_subscription_lets_the_taps_look_for_new_streams() {
        let fake = tap_fake();
        let source = source(&fake);
        let (on_update, _updates) = collect_updates();
        let _watch = source.watch(on_update).unwrap();
        wait_for(|| fake.subscribes.load(Ordering::SeqCst) == 1);
        let tap = source
            .start_tap(
                &[crate::Pid(42)],
                TapGain::centred(0.5),
                EqCurve::flat(),
                SPEAKERS,
            )
            .unwrap();
        fake.end_subscription();
        fake.answer("streams", later_streams());
        wait_for(|| fake.subscribes.load(Ordering::SeqCst) == 2);
        wait_for_setter(&fake, "set-sink-input-volume 82 52016 52016");
        drop(tap);
    }

    #[test]
    fn the_spectrum_moves_to_another_recorded_stream_when_its_stream_ends() {
        let fake = tap_fake();
        let source = source(&fake);
        let tap = source.start_meter(&[crate::Pid(42)]).unwrap();
        let meter = tap.meter();
        meter.want_samples(Instant::now() + Duration::from_secs(30));
        fake.answer("streams", Answer::Streams(vec![on(81, 53, 42, &[0], &[1])]));
        source.hub().wake();
        wait_for(|| !lock(&fake.feeds).contains_key(&80));
        let loud: Vec<u8> = [i16::MAX; 64]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        wait_for(|| {
            let _ = lock(&fake.feeds)[&81].send(loud.clone());
            meter.latest_samples(&mut [0.0; 8], Instant::now(), Duration::from_secs(1))
        });
        drop(tap);
    }

    #[test]
    fn a_running_tap_records_a_refused_stream_once_the_server_allows_it() {
        let fake = tap_fake();
        fake.record_fails.store(true, Ordering::SeqCst);
        let source = source(&fake);
        let tap = source.start_meter(&[crate::Pid(42)]).unwrap();
        assert!(lock(&fake.recorded).is_empty());
        fake.record_fails.store(false, Ordering::SeqCst);
        source.hub().wake();
        wait_for(|| *lock(&fake.recorded) == [80, 81]);
        source.hub().wake();
        fake.answer("streams", later_streams());
        source.hub().wake();
        wait_for(|| *lock(&fake.recorded) == [80, 81, 82]);
        drop(tap);
    }

    #[test]
    fn a_free_recording_slot_goes_to_a_stream_that_had_none() {
        let fake = tap_fake();
        let five = |indexes: &[u32]| {
            Answer::Streams(
                indexes
                    .iter()
                    .map(|index| on(*index, 53, 42, &[], &[]))
                    .collect(),
            )
        };
        fake.answer("streams", five(&[1, 2, 3, 4, 5]));
        let source = source(&fake);
        let tap = source.start_meter(&[crate::Pid(42)]).unwrap();
        assert_eq!(*lock(&fake.recorded), [1, 2, 3, 4]);
        fake.answer("streams", five(&[5]));
        source.hub().wake();
        wait_for(|| lock(&fake.recorded).contains(&5));
        drop(tap);
    }

    #[test]
    fn ending_a_tap_on_a_stalled_server_does_not_wait_for_it_and_finishes_later() {
        let fake = tap_fake();
        let file = MemoryFile::default();
        let source = source_with(&fake, file.clone());
        let first = source
            .start_tap(
                &[crate::Pid(42)],
                TapGain::centred(0.5),
                EqCurve::flat(),
                SPEAKERS,
            )
            .unwrap();
        let second = source
            .start_tap(
                &[crate::Pid(7)],
                TapGain::centred(0.5),
                EqCurve::flat(),
                SPEAKERS,
            )
            .unwrap();
        fake.hang.store(true, Ordering::SeqCst);
        let dropped = Instant::now();
        drop(first);
        drop(second);
        assert!(
            dropped.elapsed() < Duration::from_millis(900),
            "one short wait, then none while the server stalls"
        );
        assert!(file.read().is_some(), "listed until given back");
        fake.hang.store(false, Ordering::SeqCst);
        wait_for(|| file.read().is_none());
        for call in [
            "set-sink-input-volume 80 65536 60000",
            "set-sink-input-volume 81 50000",
            "set-sink-input-volume 90 65536 65536",
        ] {
            assert!(fake.setters().iter().any(|setter| setter == call), "{call}");
        }
    }

    fn collect_updates() -> (OnAudioUpdate, Receiver<Result<AudioSnapshot, String>>) {
        let (sender, receiver) = mpsc::channel();
        let sender = Mutex::new(sender);
        let on_update: OnAudioUpdate = Box::new(move |update| {
            let _ = lock(&sender).send(update.map_err(|error| error.to_string()));
        });
        (on_update, receiver)
    }

    fn wait_for(what: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !what() {
            assert!(Instant::now() < deadline, "timed out");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn snapshots_until_quiet(updates: &Receiver<Result<AudioSnapshot, String>>) -> usize {
        let mut count = 0;
        while updates.recv_timeout(MERGE_WINDOW * 3).is_ok() {
            count += 1;
        }
        count
    }

    #[test]
    fn the_watch_sends_a_snapshot_then_one_per_burst_of_relevant_events() {
        let fake = FakeServer::standard();
        let (on_update, updates) = collect_updates();
        let watch = source(&fake).watch(on_update).unwrap();
        let first = updates
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert_eq!(first.outputs.len(), 3);
        assert_eq!(first.outputs[0].transport, Transport::BuiltInSpeakers);
        assert_eq!(first.processes.len(), 1);
        wait_for(|| fake.subscribes.load(Ordering::SeqCst) == 1);
        snapshots_until_quiet(&updates);
        for facility in [Facility::Client, Facility::Client, Facility::Unknown(99)] {
            assert!(fake.send(facility));
        }
        assert_eq!(snapshots_until_quiet(&updates), 0, "clients do not wake it");
        for _ in 0..20 {
            assert!(fake.send(Facility::SinkInput));
        }
        assert!(fake.send(Facility::Server));
        assert_eq!(snapshots_until_quiet(&updates), 1, "a burst is one update");
        drop(watch);
        assert_eq!(
            fake.stops.load(Ordering::SeqCst),
            1,
            "the connection is ended"
        );
        assert!(!fake.send(Facility::Sink));
    }

    #[test]
    fn a_failed_read_is_reported_through_the_watch() {
        let fake = FakeServer::standard();
        fake.fail("info", "the server did not answer in time");
        let (on_update, updates) = collect_updates();
        let _watch = source(&fake).watch(on_update).unwrap();
        let first = updates.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(first.unwrap_err().contains("did not answer"));
    }

    #[test]
    fn an_ended_subscription_is_started_again_after_a_pause() {
        let fake = FakeServer::standard();
        let (on_update, updates) = collect_updates();
        let watch = source(&fake).watch(on_update).unwrap();
        wait_for(|| fake.subscribes.load(Ordering::SeqCst) == 1);
        snapshots_until_quiet(&updates);
        fake.end_subscription();
        wait_for(|| fake.subscribes.load(Ordering::SeqCst) == 2);
        assert!(
            updates.recv_timeout(Duration::from_secs(5)).is_ok(),
            "a restart reads again"
        );
        drop(watch);
        assert_eq!(fake.stops.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_missing_server_is_retried_slowly_and_the_watch_still_stops() {
        let fake = FakeServer::standard();
        fake.subscribe_fails.store(true, Ordering::SeqCst);
        let (on_update, _updates) = collect_updates();
        let watch = source(&fake).watch(on_update).unwrap();
        thread::sleep(Duration::from_millis(200));
        let tries = fake.subscribes.load(Ordering::SeqCst);
        // 20 ms, then 40 ms pauses: about 6 tries in 200 ms, never a spin.
        assert!((2..=10).contains(&tries), "{tries} tries");
        let dropped = Instant::now();
        drop(watch);
        assert!(dropped.elapsed() < Duration::from_secs(2));
        let after = fake.subscribes.load(Ordering::SeqCst);
        thread::sleep(Duration::from_millis(100));
        assert_eq!(fake.subscribes.load(Ordering::SeqCst), after);
    }
}
