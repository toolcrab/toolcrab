//! The real [`Server`]: the PulseAudio native protocol over the local socket, with a time
//! limit on every request; a record stream per level meter; the state file of the changed
//! streams; and the probe.

use std::io::Read;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use pulse_native::{
    Connection, Event, RecordParams, RecordStream, SampleFormat, SampleSpec, SubscriptionMask,
};

use super::meter::{self, Recording};
use super::restore::StateFile;
use super::server::{self, Call, Server, ServerInfo, Sink, Source, Stream, Subscription};
use super::source::{Backoff, PulseAudioSource};
use crate::{AudioSource, Support};

/// How long one request may take; a stuck server must not stall the watcher.
const CALL_TIMEOUT: Duration = Duration::from_secs(3);
/// How long each read of a handshake may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// The probe's limit per handshake read: two reads keep app start within about 2 s.
const PROBE_TIMEOUT: Duration = Duration::from_secs(1);
/// How often a level meter looks whether it was stopped while no audio comes.
const METER_WAIT: Duration = Duration::from_millis(500);
const APP_NAME: &str = "Toolcrab";

type Native = Connection<UnixStream>;

fn connect(timeout: Duration) -> pulse_native::Result<Native> {
    pulse_native::connect_timeout(APP_NAME, timeout)
}

/// Whether the connection itself broke (the server went away), so a new one may succeed.
fn broken(error: &pulse_native::Error) -> bool {
    match error {
        pulse_native::Error::Io(io) => !matches!(
            io.kind(),
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
        ),
        pulse_native::Error::Protocol(_) | pulse_native::Error::StreamKilled => true,
        _ => false,
    }
}

/// One control connection for every request, made on first use and again after the server
/// went away (a PipeWire restart).
#[derive(Default)]
struct NativeServer {
    control: Mutex<Option<Native>>,
}

impl NativeServer {
    fn with<T>(&self, op: impl Fn(&mut Native) -> pulse_native::Result<T>) -> Result<T> {
        let mut control = self
            .control
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut fresh = false;
        loop {
            let conn = match control.as_mut() {
                Some(conn) => conn,
                None => {
                    let conn = connect(CONNECT_TIMEOUT).context("cannot reach the sound server")?;
                    conn.get_ref().set_read_timeout(Some(CALL_TIMEOUT))?;
                    conn.get_ref().set_write_timeout(Some(CALL_TIMEOUT))?;
                    fresh = true;
                    control.insert(conn)
                }
            };
            match op(conn) {
                Ok(value) => return Ok(value),
                Err(error) if broken(&error) => {
                    *control = None;
                    if fresh {
                        return Err(error.into());
                    }
                    fresh = true;
                }
                Err(error) => return Err(error.into()),
            }
        }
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
        Ok(self
            .with(Native::sink_inputs)?
            .into_iter()
            .map(Stream::from)
            .collect())
    }

    fn call(&self, call: &Call) -> Result<()> {
        self.with(|conn| match call {
            Call::StreamVolume { index, volumes } => {
                let channels = match volumes.len() {
                    1 => conn.sink_input(*index)?.channel_map.0.len(),
                    count => count,
                };
                conn.set_sink_input_volume(*index, &server::channel_volume(volumes, channels))
            }
            Call::MoveStream { index, sink } => conn.move_sink_input(*index, sink),
            Call::SinkVolume { sink, volumes } => {
                conn.set_sink_volume(sink, &server::channel_volume(volumes, volumes.len()))
            }
            Call::SinkMute { sink, muted } => conn.set_sink_mute(sink, *muted),
            Call::SourceMute { source, muted } => conn.set_source_mute(source, *muted),
            Call::DefaultSink(sink) => conn.set_default_sink(sink),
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

    fn record(&self, index: u32) -> Result<Recording> {
        let monitor = self
            .with(|conn| {
                let sink = conn.sink_input(index)?.sink;
                Ok(conn.sink(sink)?.monitor_source)
            })?
            .context("the stream's output has no monitor")?;
        let spec = SampleSpec {
            format: SampleFormat::S16Le,
            channels: 1,
            rate: meter::RATE,
        };
        let mut params = RecordParams::new(pulse_native::Source::Index(monitor), spec);
        params.direct_on_input = Some(index);
        params.fragment_size = meter::FRAGMENT_BYTES;
        params.adjust_latency = true;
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
    )
}

/// The source of the audio feature. What a crashed run left changed is given back on a
/// thread of its own, as it talks to the server.
pub(crate) fn source() -> Box<dyn AudioSource> {
    let state = crate::app_dirs()
        .ok()
        .map(|dirs| dirs.state.join("audio").join("changed-streams.json"));
    let source = native_source(state);
    let hub = source.hub();
    let _ = std::thread::Builder::new()
        .name("toolcrab-audio-restore".into())
        .spawn(move || hub.recover());
    Box::new(source)
}

/// Whether the audio feature can work: the sound server finishes a handshake in time.
pub(crate) fn support() -> Support {
    let answers = crate::linux::PROBES_TOUCH_SYSTEM && connect(PROBE_TIMEOUT).is_ok();
    super::support(answers)
}

pub(crate) fn output_mute() -> Option<bool> {
    native_source(None).output_mute()
}

pub(crate) fn input_mute() -> Option<bool> {
    native_source(None).input_mute()
}
