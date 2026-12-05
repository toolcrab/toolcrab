//! The real [`Server`]: the PulseAudio native protocol over the local socket, with a time
//! limit on every request and connect and a pause after failed connects; a record stream per
//! level meter; the state file of the changed streams; and the probe.

use std::io::Read;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use pulse_native::{
    Connection, Event, RecordParams, RecordStream, SampleFormat, SampleSpec, SubscriptionMask,
};

use super::meter::{self, Recording};
use super::restore::StateFile;
use super::server::{
    self, Call, Recorded, Server, ServerInfo, Sink, Source, Stream, Subscription, spread_volume,
};
use super::source::{PulseAudioSource, lock};
use super::tap::Hub;
use crate::linux::restart::Backoff;
use crate::{AudioSource, Support};

/// How long one request may take; a stuck server must not stall the watcher.
const CALL_TIMEOUT: Duration = Duration::from_secs(3);
/// How long the socket connect and each read of a handshake may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// The probe's limit for the connect and per handshake read.
const PROBE_TIMEOUT: Duration = Duration::from_secs(1);
/// The probe gives up after this, so app start never waits longer for the sound server.
const PROBE_BUDGET: Duration = Duration::from_secs(2);
/// How often a level meter looks whether it was stopped while no audio comes.
const METER_WAIT: Duration = Duration::from_millis(500);
const APP_NAME: &str = "Toolcrab";

type Native = Connection<UnixStream>;

/// Shared by every connect of the process: a frozen server can leave a stuck thread and a
/// listen backlog entry behind per attempt, so attempts pause after a failure.
static GATE: Mutex<Gate> = Mutex::new(Gate::OPEN);

fn connect(timeout: Duration) -> Result<Native> {
    gated(&GATE, Instant::now, || {
        pulse_native::connect_timeout(APP_NAME, timeout)
    })
}

/// The pause after failed connects: 1 s after the first, doubling up to 10 s, gone after a
/// success.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Gate {
    failures: u32,
    retry_at: Option<Instant>,
}

impl Gate {
    const OPEN: Self = Self {
        failures: 0,
        retry_at: None,
    };
    const FIRST_PAUSE: Duration = Duration::from_secs(1);
    const MAX_PAUSE: Duration = Duration::from_secs(10);

    /// How long a connect must still wait at `now`; `None` lets it go.
    fn wait(&self, now: Instant) -> Option<Duration> {
        let left = self.retry_at?.saturating_duration_since(now);
        (!left.is_zero()).then_some(left)
    }

    fn failed(&mut self, now: Instant) {
        self.failures = self.failures.saturating_add(1);
        let doublings = (self.failures - 1).min(31);
        let pause = Self::FIRST_PAUSE
            .saturating_mul(1 << doublings)
            .min(Self::MAX_PAUSE);
        self.retry_at = now.checked_add(pause);
    }

    fn succeeded(&mut self) {
        *self = Self::OPEN;
    }
}

/// Runs `connect` unless `gate` still pauses, and records how it went. The gate is not held
/// while connecting.
fn gated<C>(
    gate: &Mutex<Gate>,
    now: impl Fn() -> Instant,
    connect: impl FnOnce() -> pulse_native::Result<C>,
) -> Result<C> {
    if let Some(wait) = lock(gate).wait(now()) {
        bail!(
            "the sound server did not answer; the next try is in {} ms",
            wait.as_millis()
        );
    }
    let result = connect();
    let mut gate = lock(gate);
    match result {
        Ok(conn) => {
            gate.succeeded();
            Ok(conn)
        }
        Err(error) => {
            gate.failed(now());
            Err(anyhow::Error::from(error).context("cannot reach the sound server"))
        }
    }
}

/// Whether the connection itself broke (the server went away, a write left it out of step),
/// so a new one may succeed.
fn broken(error: &pulse_native::Error) -> bool {
    match error {
        pulse_native::Error::Io(io) => !matches!(
            io.kind(),
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
        ),
        pulse_native::Error::Protocol(_)
        | pulse_native::Error::StreamKilled
        | pulse_native::Error::Broken(_) => true,
        _ => false,
    }
}

/// One connection for every request, made on first use and again after it broke (a PipeWire
/// restart). The lock is held only while a request runs, never while connecting.
struct Link<C> {
    control: Mutex<Option<C>>,
}

impl<C> Default for Link<C> {
    fn default() -> Self {
        Self {
            control: Mutex::new(None),
        }
    }
}

impl<C> Link<C> {
    /// Runs `op` on the connection; a broken one is replaced once by `connect` and `op` runs
    /// again.
    fn with<T>(
        &self,
        connect: impl Fn() -> Result<C>,
        op: impl Fn(&mut C) -> pulse_native::Result<T>,
    ) -> Result<T> {
        let mut retried = false;
        loop {
            {
                let mut control = lock(&self.control);
                if let Some(conn) = control.as_mut() {
                    match op(conn) {
                        Ok(value) => return Ok(value),
                        Err(error) if broken(&error) => {
                            *control = None;
                            if retried {
                                return Err(error.into());
                            }
                        }
                        Err(error) => return Err(error.into()),
                    }
                }
            }
            let conn = connect()?;
            retried = true;
            // Another call may have connected meanwhile; then that connection is used.
            lock(&self.control).get_or_insert(conn);
        }
    }
}

fn control_connection() -> Result<Native> {
    let conn = connect(CONNECT_TIMEOUT)?;
    conn.get_ref().set_read_timeout(Some(CALL_TIMEOUT))?;
    conn.get_ref().set_write_timeout(Some(CALL_TIMEOUT))?;
    Ok(conn)
}

#[derive(Default)]
struct NativeServer {
    link: Link<Native>,
}

impl NativeServer {
    fn with<T>(&self, op: impl Fn(&mut Native) -> pulse_native::Result<T>) -> Result<T> {
        self.link.with(control_connection, op)
    }
}

impl Server for NativeServer {
    fn info(&self) -> Result<ServerInfo> {
        self.with(|conn| conn.server_info()).map(ServerInfo::from)
    }

    fn sinks(&self) -> Result<Vec<Sink>> {
        Ok(self
            .with(Native::sinks)?
            .into_iter()
            .map(Sink::from)
            .collect())
    }

    fn sources(&self) -> Result<Vec<Source>> {
        Ok(self
            .with(Native::sources)?
            .into_iter()
            .map(Source::from)
            .collect())
    }

    fn streams(&self) -> Result<Vec<Stream>> {
        let (inputs, clients) = self.with(|conn| Ok((conn.sink_inputs()?, conn.clients()?)))?;
        Ok(server::streams(inputs, &clients))
    }

    fn call(&self, call: &Call) -> Result<()> {
        self.with(|conn| match call {
            Call::StreamVolume { index, volumes } => {
                let volume = spread_volume(volumes, || {
                    conn.sink_input(*index).map(|input| input.channel_map)
                })?;
                conn.set_sink_input_volume(*index, &volume)
            }
            Call::MoveStream { index, sink } => conn.move_sink_input(*index, sink),
            Call::SinkVolume { sink, volumes } => {
                let volume =
                    spread_volume(volumes, || conn.sink(sink).map(|sink| sink.channel_map))?;
                conn.set_sink_volume(sink, &volume)
            }
            Call::SinkMute { sink, muted } => conn.set_sink_mute(sink, *muted),
            Call::SourceMute { source, muted } => conn.set_source_mute(source, *muted),
            Call::SourceVolume { source, volumes } => {
                let volume = spread_volume(volumes, || {
                    conn.source(source).map(|source| source.channel_map)
                })?;
                conn.set_source_volume(source, &volume)
            }
            Call::DefaultSink(sink) => conn.set_default_sink(sink),
            Call::DefaultSource(source) => conn.set_default_source(source),
        })
    }

    fn subscribe(&self) -> Result<Subscription> {
        let mut conn = connect(CONNECT_TIMEOUT)?;
        conn.get_ref().set_read_timeout(Some(CALL_TIMEOUT))?;
        conn.subscribe(
            SubscriptionMask::SINK
                | SubscriptionMask::SOURCE
                | SubscriptionMask::SINK_INPUT
                | SubscriptionMask::SERVER
                | SubscriptionMask::CARD,
        )?;
        // Events may be hours apart; the stop below wakes the blocked read.
        conn.get_ref().set_read_timeout(None)?;
        let handle = conn.shutdown_handle()?;
        let events = std::iter::from_fn(move || {
            loop {
                match conn.next_event() {
                    Ok(Event::Subscription(event)) => return Some(event.facility),
                    Ok(_) => {}
                    Err(_) => return None,
                }
            }
        });
        Ok(Subscription {
            events: Box::new(events),
            stop: Box::new(move || {
                let _ = handle.shutdown();
            }),
        })
    }

    fn record(&self, what: Recorded) -> Result<Recording> {
        // Monitors go by name, which pipewire-pulse maps to the sink's monitor explicitly.
        let (source, direct) = match what {
            Recorded::Stream(index) => {
                let monitor = self
                    .with(|conn| {
                        let sink = conn.sink_input(index)?.sink;
                        Ok(conn.sink(sink)?.monitor_source_name)
                    })?
                    .context("the stream's output has no monitor")?;
                (pulse_native::Source::Name(monitor), Some(index))
            }
            Recorded::Default(crate::AudioSide::Output) => {
                let monitor = self
                    .with(|conn| Ok(conn.sink(DEFAULT_SINK)?.monitor_source_name))?
                    .context("the output device has no monitor")?;
                (pulse_native::Source::Name(monitor), None)
            }
            Recorded::Default(crate::AudioSide::Input) => {
                let (info, sources) = (self.info()?, self.sources()?);
                let input = super::snapshot::default_input(&info, &sources)
                    .context("there is no audio input device")?;
                (pulse_native::Source::Name(input.name.clone()), None)
            }
        };
        let params = record_params(source, direct);
        let conn = connect(CONNECT_TIMEOUT)?;
        conn.get_ref().set_read_timeout(Some(CALL_TIMEOUT))?;
        let mut stream = RecordStream::open(conn, &params)?;
        let handle = stream.connection().shutdown_handle()?;
        let stopped = Arc::new(AtomicBool::new(false));
        let stop = stopped.clone();
        Ok(Recording {
            pcm: Box::new(Pcm {
                stream,
                chunk: Vec::new(),
                at: 0,
                stopped,
            }),
            stop: Box::new(move || {
                stop.store(true, Ordering::SeqCst);
                let _ = handle.shutdown();
            }),
        })
    }
}

const DEFAULT_SINK: &str = "@DEFAULT_SINK@";

/// A meter's record stream on `source`: mono s16le at `meter::RATE` in fragments of
/// `meter::LATENCY_MSEC`, only the sink input `direct` when given, named as a level meter.
fn record_params(source: pulse_native::Source, direct: Option<u32>) -> RecordParams {
    let spec = SampleSpec {
        format: SampleFormat::S16Le,
        channels: 1,
        rate: meter::RATE,
    };
    let mut params = RecordParams::new(source, spec);
    params.direct_on_input = direct;
    params.fragment_size = meter::FRAGMENT_BYTES;
    params.adjust_latency = true;
    params.properties = meter::stream_properties(APP_NAME);
    params
}

/// The samples of a record stream; they end when it is stopped, killed or the server goes.
struct Pcm {
    stream: RecordStream<UnixStream>,
    chunk: Vec<u8>,
    at: usize,
    stopped: Arc<AtomicBool>,
}

impl Read for Pcm {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.at >= self.chunk.len() {
            if self.stopped.load(Ordering::SeqCst) {
                return Ok(0);
            }
            match self.stream.read_timeout(METER_WAIT) {
                Ok(Some(chunk)) => (self.chunk, self.at) = (chunk, 0),
                Ok(None) => {}
                Err(_) => return Ok(0),
            }
        }
        let count = out.len().min(self.chunk.len() - self.at);
        out[..count].copy_from_slice(&self.chunk[self.at..self.at + count]);
        self.at += count;
        Ok(count)
    }
}

/// The list of changed streams, in the app's state folder.
struct ChangedStreamsFile(Option<PathBuf>);

impl StateFile for ChangedStreamsFile {
    fn read(&self) -> Option<String> {
        std::fs::read_to_string(self.0.as_ref()?).ok()
    }

    fn write(&self, text: &str) -> Result<()> {
        let path = self.0.as_ref().context("there is no state folder")?;
        crate::owner_only::write_atomically(path, text.as_bytes())
    }

    fn remove(&self) {
        if let Some(path) = &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn native_source(state: Option<PathBuf>) -> PulseAudioSource {
    PulseAudioSource::new(
        Arc::new(NativeServer::default()),
        Backoff::SERVER,
        Box::new(ChangedStreamsFile(state)),
        Arc::new(crate::linux::app_system::desktop_entry),
    )
}

/// Where the changed streams are listed.
fn changed_streams_file() -> Option<PathBuf> {
    crate::app_dirs()
        .ok()
        .map(|dirs| dirs.state.join("audio").join("changed-streams.json"))
}

/// A source was made in this run: its hub keeps the changed-streams file from then on.
static SOURCE_MADE: AtomicBool = AtomicBool::new(false);

/// The source of the audio feature. What a crashed run left changed is given back on a
/// thread of its own, as it talks to the server.
pub(crate) fn source() -> Box<dyn AudioSource> {
    SOURCE_MADE.store(true, Ordering::SeqCst);
    let source = native_source(changed_streams_file());
    let hub = source.hub();
    let _ = std::thread::Builder::new()
        .name("toolcrab-audio-restore".into())
        .spawn(move || hub.recover());
    Box::new(source)
}

/// Gives back what an earlier run left changed though no source is made (the module is off),
/// on a thread of its own; nothing when no list was left or a source has the file.
pub(crate) fn give_back_at_start() {
    let Some(file) = changed_streams_file().filter(|file| file.exists()) else {
        return;
    };
    if SOURCE_MADE.load(Ordering::SeqCst) {
        return;
    }
    let hub = Hub::new(
        Arc::new(NativeServer::default()),
        Box::new(ChangedStreamsFile(Some(file))),
    );
    let _ = std::thread::Builder::new()
        .name("toolcrab-audio-restore".into())
        .spawn(move || hub.recover_unless(|| SOURCE_MADE.load(Ordering::SeqCst)));
}

/// Whether the audio feature can work: the sound server finishes a handshake in time.
pub(crate) fn support() -> Support {
    let answers = crate::linux::PROBES_TOUCH_SYSTEM
        && answers_within(PROBE_BUDGET, || connect(PROBE_TIMEOUT).is_ok());
    super::support(answers)
}

/// Runs `probe` on a thread of its own; `false` when it has not answered within `budget`.
fn answers_within(budget: Duration, probe: impl FnOnce() -> bool + Send + 'static) -> bool {
    let (done, answer) = mpsc::sync_channel(1);
    let spawned = std::thread::Builder::new()
        .name("toolcrab-audio-probe".into())
        .spawn(move || {
            let _ = done.send(probe());
        });
    spawned.is_ok() && answer.recv_timeout(budget).unwrap_or(false)
}

pub(crate) fn output_mute() -> Option<bool> {
    native_source(None).output_mute()
}

pub(crate) fn input_mute() -> Option<bool> {
    native_source(None).input_mute()
}

pub(crate) fn headset_call_mode() -> bool {
    native_source(None).headset_call_mode()
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::io::ErrorKind;

    use super::*;

    fn io(kind: ErrorKind) -> pulse_native::Error {
        pulse_native::Error::Io(kind.into())
    }

    #[test]
    fn a_stream_meter_records_its_input_and_a_device_meter_the_whole_source() {
        let stream = record_params(pulse_native::Source::Index(7), Some(42));
        assert_eq!(stream.direct_on_input, Some(42));
        assert!(matches!(stream.source, pulse_native::Source::Index(7)));
        let device = record_params(pulse_native::Source::Name("mic".into()), None);
        assert_eq!(
            device.direct_on_input, None,
            "the whole source, not one stream"
        );
        assert!(matches!(&device.source, pulse_native::Source::Name(name) if name == "mic"));
        for params in [stream, device] {
            assert_eq!(params.sample_spec.format, SampleFormat::S16Le);
            assert_eq!(params.sample_spec.channels, 1);
            assert_eq!(params.sample_spec.rate, 32_000);
            assert_eq!(params.fragment_size, meter::FRAGMENT_BYTES);
            assert!(params.adjust_latency);
        }
    }

    #[test]
    fn the_gate_pauses_1_s_doubling_to_10_s_and_opens_on_success() {
        let t0 = Instant::now();
        let mut gate = Gate::OPEN;
        assert_eq!(gate.wait(t0), None);
        let secs = Duration::from_secs;
        for (failure, pause) in [(1, 1), (2, 2), (3, 4), (4, 8), (5, 10), (6, 10)] {
            gate.failed(t0);
            assert_eq!(gate.wait(t0), Some(secs(pause)), "failure {failure}");
        }
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        assert_eq!(gate.wait(at(9_999)), Some(Duration::from_millis(1)));
        assert_eq!(gate.wait(at(10_000)), None);
        assert_eq!(gate.wait(at(60_000)), None);
        gate.succeeded();
        assert_eq!(gate, Gate::OPEN);
        gate.failed(t0);
        assert_eq!(gate.wait(t0), Some(secs(1)), "a success starts over");
    }

    #[test]
    fn the_gate_survives_endless_failures() {
        let t0 = Instant::now();
        let mut gate = Gate {
            failures: u32::MAX - 1,
            retry_at: None,
        };
        gate.failed(t0);
        gate.failed(t0);
        assert_eq!(gate.failures, u32::MAX);
        assert_eq!(gate.wait(t0), Some(Gate::MAX_PAUSE));
    }

    #[test]
    fn a_paused_gate_refuses_without_connecting_and_a_success_reopens_it() {
        let gate = Mutex::new(Gate::OPEN);
        let t0 = Instant::now();
        let clock = Cell::new(t0);
        let now = || clock.get();
        let attempts = Cell::new(0);
        let failing = || {
            attempts.set(attempts.get() + 1);
            Err::<(), _>(io(ErrorKind::ConnectionRefused))
        };
        let e = gated(&gate, now, failing).unwrap_err();
        assert!(
            format!("{e:#}").contains("cannot reach the sound server"),
            "{e:#}"
        );
        assert_eq!(attempts.get(), 1);

        clock.set(t0 + Duration::from_millis(999));
        let e = gated(&gate, now, failing).unwrap_err();
        assert!(e.to_string().contains("next try is in 1 ms"), "{e}");
        assert_eq!(attempts.get(), 1, "no attempt while paused");

        clock.set(t0 + Duration::from_secs(1));
        assert!(gated(&gate, now, failing).is_err());
        assert_eq!(attempts.get(), 2);
        assert_eq!(lock(&gate).wait(clock.get()), Some(Duration::from_secs(2)));

        clock.set(t0 + Duration::from_secs(3));
        assert_eq!(gated(&gate, now, || Ok(7)).unwrap(), 7);
        assert_eq!(*lock(&gate), Gate::OPEN);
        assert!(gated(&gate, now, failing).is_err());
        assert_eq!(attempts.get(), 3);
    }

    #[test]
    fn the_gate_is_not_held_while_connecting() {
        let gate = Mutex::new(Gate::OPEN);
        let connect = || {
            assert!(gate.try_lock().is_ok(), "the gate is free");
            Ok(())
        };
        gated(&gate, Instant::now, connect).unwrap();
    }

    #[test]
    fn broken_means_replace_the_connection() {
        use pulse_native::{Error, ServerError};
        for kind in [ErrorKind::UnexpectedEof, ErrorKind::BrokenPipe] {
            assert!(broken(&io(kind)), "{kind:?}");
        }
        for kind in [ErrorKind::WouldBlock, ErrorKind::TimedOut] {
            assert!(!broken(&io(kind)), "a read timeout keeps it: {kind:?}");
            assert!(
                broken(&Error::Broken(kind)),
                "a write timeout does not: {kind:?}"
            );
        }
        assert!(broken(&Error::Protocol("x".into())));
        assert!(broken(&Error::StreamKilled));
        assert!(!broken(&Error::Server(ServerError::NO_ENTITY)));
        assert!(!broken(&Error::Auth(ServerError(1))));
        assert!(!broken(&Error::InvalidArgument("x".into())));
    }

    /// A link whose connections are numbered from 1, counting the connects.
    fn numbered(link: &Link<u32>, made: &Cell<u32>) -> impl Fn() -> Result<u32> {
        move || {
            assert!(
                link.control.try_lock().is_ok(),
                "the lock is free while connecting"
            );
            made.set(made.get() + 1);
            Ok(made.get())
        }
    }

    #[test]
    fn the_link_connects_once_and_reuses_the_connection() {
        let (link, made) = (Link::default(), Cell::new(0));
        let seen: Vec<u32> = (0..3)
            .map(|_| link.with(numbered(&link, &made), |c| Ok(*c)).unwrap())
            .collect();
        assert_eq!(seen, [1, 1, 1]);
        assert_eq!(made.get(), 1);
    }

    #[test]
    fn a_broken_connection_is_replaced_once_then_the_error_is_returned() {
        let (link, made) = (Link::default(), Cell::new(0));
        link.with(numbered(&link, &made), |_| Ok(())).unwrap();
        let healed = link.with(numbered(&link, &made), |c| match *c {
            1 => Err(pulse_native::Error::Broken(ErrorKind::TimedOut)),
            c => Ok(c),
        });
        assert_eq!(healed.unwrap(), 2);

        let calls = Cell::new(0);
        let e = link
            .with(numbered(&link, &made), |_| {
                calls.set(calls.get() + 1);
                Err::<(), _>(io(ErrorKind::BrokenPipe))
            })
            .unwrap_err();
        assert!(e.to_string().contains("i/o error"), "{e}");
        assert_eq!((calls.get(), made.get()), (2, 3), "one fresh try, no more");
        assert!(lock(&link.control).is_none(), "the broken one is dropped");

        let calls = Cell::new(0);
        assert!(
            link.with(numbered(&link, &made), |_| {
                calls.set(calls.get() + 1);
                Err::<(), _>(io(ErrorKind::BrokenPipe))
            })
            .is_err()
        );
        assert_eq!(
            (calls.get(), made.get()),
            (1, 4),
            "a fresh one is not retried"
        );
    }

    #[test]
    fn other_errors_keep_the_connection_and_a_failed_connect_runs_nothing() {
        let (link, made) = (Link::default(), Cell::new(0));
        for error in [
            io(ErrorKind::TimedOut),
            pulse_native::Error::Server(pulse_native::ServerError::NO_ENTITY),
        ] {
            let error = std::cell::RefCell::new(Some(error));
            let result = link.with(numbered(&link, &made), |_| {
                Err::<(), _>(error.borrow_mut().take().unwrap())
            });
            assert!(result.is_err());
        }
        assert_eq!(made.get(), 1);
        assert_eq!(*lock(&link.control), Some(1));

        let empty: Link<u32> = Link::default();
        let ran = Cell::new(false);
        let e = empty
            .with(
                || bail!("no server"),
                |_| {
                    ran.set(true);
                    Ok(())
                },
            )
            .unwrap_err();
        assert_eq!(e.to_string(), "no server");
        assert!(!ran.get());
        assert!(lock(&empty.control).is_none());
    }

    #[test]
    fn the_probe_answers_within_its_budget_in_every_case() {
        assert!(answers_within(Duration::from_secs(5), || true));
        assert!(!answers_within(Duration::from_secs(5), || false));
        let started = Instant::now();
        assert!(!answers_within(Duration::from_millis(20), || {
            std::thread::sleep(Duration::from_millis(500));
            true
        }));
        assert!(started.elapsed() < Duration::from_millis(400));
        assert!(!answers_within(Duration::from_secs(5), || panic!(
            "probe failed"
        )));
    }
}
