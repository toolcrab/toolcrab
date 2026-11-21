//! A blocking, single-threaded connection: handshake, tagged request / reply, and a queue of
//! packets the server sends on its own.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use crate::error::{Error, Result, ServerError, invalid, protocol};
use crate::frame::{self, CONTROL_CHANNEL, Frame, FrameBuffer};
use crate::introspect::{
    self, ClientInfo, DeviceId, ServerInfo, SinkInfo, SinkInputInfo, SourceInfo, SourceOutputInfo,
    check_name,
};
use crate::subscribe::{SubscriptionEvent, SubscriptionMask};
use crate::tagstruct::{ChannelVolume, MAX_CHANNELS, Proplist, TagReader, TagWriter, Volume};

/// The protocol version this crate offers.
pub const PROTOCOL_VERSION: u16 = 35;
/// The oldest protocol version this crate accepts; every layout it decodes is complete from here on.
pub const MIN_PROTOCOL_VERSION: u16 = 32;
/// Size of the authentication cookie servers expect.
pub const COOKIE_LEN: usize = 256;
/// Most server-initiated packets kept while nobody reads them.
pub const MAX_QUEUED_EVENTS: usize = 4096;
/// Shortest wait of the `*_timeout` methods; shorter timeouts are raised to it.
pub const MIN_TIMEOUT: Duration = Duration::from_millis(1);

const MAX_ABANDONED: usize = 64;

/// Command codes used by this crate.
pub mod command {
    /// Error reply.
    pub const ERROR: u32 = 0;
    /// Successful reply.
    pub const REPLY: u32 = 2;
    /// Create a record stream.
    pub const CREATE_RECORD_STREAM: u32 = 5;
    /// Delete a record stream.
    pub const DELETE_RECORD_STREAM: u32 = 6;
    /// Authenticate and negotiate the version.
    pub const AUTH: u32 = 8;
    /// Set the client's property list.
    pub const SET_CLIENT_NAME: u32 = 9;
    /// Read the server info.
    pub const GET_SERVER_INFO: u32 = 20;
    /// Read one sink.
    pub const GET_SINK_INFO: u32 = 21;
    /// List the sinks.
    pub const GET_SINK_INFO_LIST: u32 = 22;
    /// Read one source.
    pub const GET_SOURCE_INFO: u32 = 23;
    /// List the sources.
    pub const GET_SOURCE_INFO_LIST: u32 = 24;
    /// List the clients.
    pub const GET_CLIENT_INFO_LIST: u32 = 28;
    /// Read one sink input.
    pub const GET_SINK_INPUT_INFO: u32 = 29;
    /// List the sink inputs.
    pub const GET_SINK_INPUT_INFO_LIST: u32 = 30;
    /// List the source outputs.
    pub const GET_SOURCE_OUTPUT_INFO_LIST: u32 = 32;
    /// Choose which change events to receive.
    pub const SUBSCRIBE: u32 = 35;
    /// Set a sink's volume.
    pub const SET_SINK_VOLUME: u32 = 36;
    /// Set a sink input's volume.
    pub const SET_SINK_INPUT_VOLUME: u32 = 37;
    /// Set a source's volume.
    pub const SET_SOURCE_VOLUME: u32 = 38;
    /// Mute or unmute a sink.
    pub const SET_SINK_MUTE: u32 = 39;
    /// Mute or unmute a source.
    pub const SET_SOURCE_MUTE: u32 = 40;
    /// Set the default sink.
    pub const SET_DEFAULT_SINK: u32 = 44;
    /// Set the default source.
    pub const SET_DEFAULT_SOURCE: u32 = 45;
    /// The server killed a playback stream.
    pub const PLAYBACK_STREAM_KILLED: u32 = 64;
    /// The server killed a record stream.
    pub const RECORD_STREAM_KILLED: u32 = 65;
    /// A subscription event.
    pub const SUBSCRIBE_EVENT: u32 = 66;
    /// Move a sink input to another sink.
    pub const MOVE_SINK_INPUT: u32 = 67;
    /// Mute or unmute a sink input.
    pub const SET_SINK_INPUT_MUTE: u32 = 69;
    /// A record stream's source was suspended or resumed.
    pub const RECORD_STREAM_SUSPENDED: u32 = 77;
    /// A record stream was moved to another source.
    pub const RECORD_STREAM_MOVED: u32 = 79;
    /// A playback stream started playing.
    pub const STARTED: u32 = 86;
    /// The server changed a record stream's buffering.
    pub const RECORD_BUFFER_ATTR_CHANGED: u32 = 95;
}

const FLAG_SHM: u32 = 0x8000_0000;
const FLAG_MEMFD: u32 = 0x4000_0000;
const VERSION_MASK: u32 = 0xffff;

/// A packet the server sent without being asked.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// Audio data for a stream.
    Data {
        /// Stream channel.
        channel: u32,
        /// Seek offset from the descriptor.
        offset: u64,
        /// Descriptor flags.
        flags: u32,
        /// The samples.
        payload: Vec<u8>,
    },
    /// Something changed on the server (only after [`Connection::subscribe`]).
    Subscription(SubscriptionEvent),
    /// The server killed a record stream.
    RecordStreamKilled {
        /// Stream channel.
        channel: u32,
    },
    /// A record stream's source was suspended or resumed.
    RecordStreamSuspended {
        /// Stream channel.
        channel: u32,
        /// Whether the source is now suspended.
        suspended: bool,
    },
    /// The server moved a record stream to another source.
    RecordStreamMoved {
        /// Stream channel.
        channel: u32,
        /// Index of the new source.
        source_index: u32,
        /// Name of the new source.
        source_name: Option<String>,
        /// Whether the new source is suspended.
        suspended: bool,
        /// New buffer length in bytes.
        max_length: u32,
        /// New fragment size in bytes.
        fragment_size: u32,
        /// Configured latency of the new source, in microseconds.
        latency_usec: u64,
    },
    /// The server changed a record stream's buffering.
    RecordBufferAttrChanged {
        /// Stream channel.
        channel: u32,
        /// New buffer length in bytes.
        max_length: u32,
        /// New fragment size in bytes.
        fragment_size: u32,
        /// Configured source latency, in microseconds.
        latency_usec: u64,
    },
    /// The server killed a playback stream.
    PlaybackStreamKilled {
        /// Stream channel.
        channel: u32,
    },
    /// A playback stream started playing.
    Started {
        /// Stream channel.
        channel: u32,
    },
    /// Any other command; `payload` is the tagstruct after the command code and tag.
    Other {
        /// Command code.
        command: u32,
        /// Remaining tagstruct bytes.
        payload: Vec<u8>,
    },
}

/// A stream whose blocking reads can be bounded in time, which the `*_timeout` methods need.
///
/// Implemented for `TcpStream` and, on Unix, `UnixStream`.
pub trait ReadTimeout {
    /// Sets how long one read may block; `None` blocks indefinitely.
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()>;
    /// The current read timeout.
    fn read_timeout(&self) -> io::Result<Option<Duration>>;
}

impl ReadTimeout for TcpStream {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        TcpStream::set_read_timeout(self, timeout)
    }

    fn read_timeout(&self) -> io::Result<Option<Duration>> {
        TcpStream::read_timeout(self)
    }
}

/// A connection to a server over any blocking byte stream.
///
/// A read cut short by the stream (a read timeout you set on it, or the `*_timeout`
/// methods) loses nothing: the partial packet is kept and the next call resumes it. A failed
/// write (a write timeout too) cannot be resumed: it makes every later call return
/// [`Error::Broken`].
#[derive(Debug)]
pub struct Connection<S> {
    stream: S,
    broken: Option<io::ErrorKind>,
    rx: FrameBuffer,
    version: u16,
    server_version: u16,
    client_index: u32,
    next_tag: u32,
    events: VecDeque<Event>,
    abandoned: VecDeque<u32>,
}

impl<S: Read + Write> Connection<S> {
    /// Authenticates on `stream` and names the client `app_name` (`application.name`).
    ///
    /// `cookie` is the content of the cookie file. Exactly [`COOKIE_LEN`] bytes are always
    /// sent, as servers drop a client whose cookie has another length: the first
    /// [`COOKIE_LEN`] bytes of a longer cookie, or zeros for `None` and for a shorter one.
    /// Servers that authenticate by socket credentials accept the zeros.
    pub fn handshake(stream: S, app_name: &str, cookie: Option<&[u8]>) -> Result<Self> {
        let mut conn = Connection {
            stream,
            broken: None,
            rx: FrameBuffer::new(),
            version: PROTOCOL_VERSION,
            server_version: 0,
            client_index: 0,
            next_tag: 0,
            events: VecDeque::new(),
            abandoned: VecDeque::new(),
        };
        let offer = u32::from(PROTOCOL_VERSION) & !(FLAG_SHM | FLAG_MEMFD);
        let reply = conn.request(command::AUTH, |w| {
            w.put_u32(offer).put_arbitrary(&cookie_field(cookie));
        });
        let reply = match reply {
            Err(Error::Server(code)) => return Err(Error::Auth(code)),
            other => other?,
        };
        let server = (TagReader::new(&reply).read_u32()? & VERSION_MASK) as u16;
        conn.server_version = server;
        conn.version = server.min(PROTOCOL_VERSION);
        if conn.version < MIN_PROTOCOL_VERSION {
            return Err(Error::Version {
                server,
                minimum: MIN_PROTOCOL_VERSION,
            });
        }
        let mut props = Proplist::new();
        props.set_str(Proplist::APPLICATION_NAME, app_name);
        let reply = conn.request(command::SET_CLIENT_NAME, |w| {
            w.put_proplist(&props);
        })?;
        conn.client_index = TagReader::new(&reply).read_u32()?;
        Ok(conn)
    }

    /// Sends `command` with the body `write` builds and blocks until its reply arrives.
    ///
    /// Returns the reply's tagstruct after the command code and tag. Server-initiated packets
    /// arriving meanwhile are queued for [`Connection::next_event`]. If the stream's read
    /// timeout fires first, the error is returned and the late reply is dropped when it comes.
    /// If sending fails, the result is [`Error::Broken`] and the connection stays broken.
    pub fn request(&mut self, command: u32, write: impl FnOnce(&mut TagWriter)) -> Result<Vec<u8>> {
        self.check_broken()?;
        let tag = self.next_tag;
        self.next_tag = self.next_tag.wrapping_add(1) % u32::MAX;
        let mut w = TagWriter::new();
        w.put_u32(command).put_u32(tag);
        write(&mut w);
        match frame::write_frame(&mut self.stream, CONTROL_CHANNEL, &w.into_bytes()) {
            Ok(()) => {}
            // Even with no byte accepted it is poisoned: a server that does not take a
            // packet is stuck, and a failed flush may leave buffered bytes behind.
            Err(Error::Io(e)) => {
                self.broken = Some(e.kind());
                return Err(Error::Broken(e.kind()));
            }
            Err(e) => return Err(e),
        }
        loop {
            let packet = match self.read_packet() {
                Err(Error::Io(e)) if is_timeout(&e) => {
                    self.abandon(tag);
                    return Err(Error::Io(e));
                }
                other => other?,
            };
            match packet {
                Packet::Reply { tag: got, body } if got == tag => return Ok(body),
                Packet::Error { tag: got, code } if got == tag => return Err(Error::Server(code)),
                other => self.route(other)?,
            }
        }
    }

    /// The next server-initiated packet: a queued one first, otherwise blocks for a new one.
    pub fn next_event(&mut self) -> Result<Event> {
        self.next_event_matching(|_| true)
    }

    /// The oldest event `pred` accepts, queued or new; events it rejects stay queued in order.
    pub(crate) fn next_event_matching(&mut self, pred: impl Fn(&Event) -> bool) -> Result<Event> {
        self.check_broken()?;
        if let Some(e) = self.take_queued(&pred) {
            return Ok(e);
        }
        loop {
            match self.read_packet()? {
                Packet::Event(e) if pred(&e) => return Ok(e),
                other => self.route(other)?,
            }
        }
    }

    pub(crate) fn discard_events(&mut self, pred: impl Fn(&Event) -> bool) {
        self.events.retain(|e| !pred(e));
    }

    /// The negotiated protocol version.
    pub fn protocol_version(&self) -> u16 {
        self.version
    }

    /// The protocol version the server offered.
    pub fn server_protocol_version(&self) -> u16 {
        self.server_version
    }

    /// The index the server gave this client.
    pub fn client_index(&self) -> u32 {
        self.client_index
    }

    /// The underlying stream (to set timeouts or shut it down, for example).
    pub fn get_ref(&self) -> &S {
        &self.stream
    }

    /// The underlying stream, mutably. Reading or writing it directly breaks the framing.
    pub fn get_mut(&mut self) -> &mut S {
        &mut self.stream
    }

    /// Server name, version and defaults.
    pub fn server_info(&mut self) -> Result<ServerInfo> {
        let body = self.request(command::GET_SERVER_INFO, |_| {})?;
        introspect::parse_server_info(&mut TagReader::new(&body), self.version)
    }

    /// Every sink (output device).
    pub fn sinks(&mut self) -> Result<Vec<SinkInfo>> {
        self.list(command::GET_SINK_INFO_LIST, introspect::parse_sink_info)
    }

    /// One sink. An unknown one fails with [`Error::Server`] ([`ServerError::NO_ENTITY`]).
    pub fn sink<'a>(&mut self, sink: impl Into<DeviceId<'a>>) -> Result<SinkInfo> {
        let (index, name) = sink.into().split()?;
        self.one(
            command::GET_SINK_INFO,
            |w| {
                w.put_index(index).put_string(name);
            },
            introspect::parse_sink_info,
        )
    }

    /// Every source (input device, including the monitors of sinks).
    pub fn sources(&mut self) -> Result<Vec<SourceInfo>> {
        self.list(command::GET_SOURCE_INFO_LIST, introspect::parse_source_info)
    }

    /// One source. An unknown one fails with [`Error::Server`] ([`ServerError::NO_ENTITY`]).
    pub fn source<'a>(&mut self, source: impl Into<DeviceId<'a>>) -> Result<SourceInfo> {
        let (index, name) = source.into().split()?;
        self.one(
            command::GET_SOURCE_INFO,
            |w| {
                w.put_index(index).put_string(name);
            },
            introspect::parse_source_info,
        )
    }

    /// Every sink input (playback stream of an application).
    pub fn sink_inputs(&mut self) -> Result<Vec<SinkInputInfo>> {
        self.list(
            command::GET_SINK_INPUT_INFO_LIST,
            introspect::parse_sink_input_info,
        )
    }

    /// One sink input. An unknown index fails with [`Error::Server`] ([`ServerError::NO_ENTITY`]).
    pub fn sink_input(&mut self, index: u32) -> Result<SinkInputInfo> {
        self.one(
            command::GET_SINK_INPUT_INFO,
            |w| {
                w.put_u32(index);
            },
            introspect::parse_sink_input_info,
        )
    }

    /// Every source output (record stream of an application).
    pub fn source_outputs(&mut self) -> Result<Vec<SourceOutputInfo>> {
        self.list(
            command::GET_SOURCE_OUTPUT_INFO_LIST,
            introspect::parse_source_output_info,
        )
    }

    /// Every connected client.
    pub fn clients(&mut self) -> Result<Vec<ClientInfo>> {
        self.list(command::GET_CLIENT_INFO_LIST, introspect::parse_client_info)
    }

    /// Sets a sink's per-channel volume (one entry per channel of its channel map).
    pub fn set_sink_volume<'a>(
        &mut self,
        sink: impl Into<DeviceId<'a>>,
        volume: &ChannelVolume,
    ) -> Result<()> {
        self.set_device_volume(command::SET_SINK_VOLUME, sink.into(), volume)
    }

    /// Mutes or unmutes a sink.
    pub fn set_sink_mute<'a>(&mut self, sink: impl Into<DeviceId<'a>>, mute: bool) -> Result<()> {
        self.set_device_mute(command::SET_SINK_MUTE, sink.into(), mute)
    }

    /// Sets a source's per-channel volume (one entry per channel of its channel map).
    pub fn set_source_volume<'a>(
        &mut self,
        source: impl Into<DeviceId<'a>>,
        volume: &ChannelVolume,
    ) -> Result<()> {
        self.set_device_volume(command::SET_SOURCE_VOLUME, source.into(), volume)
    }

    /// Mutes or unmutes a source.
    pub fn set_source_mute<'a>(
        &mut self,
        source: impl Into<DeviceId<'a>>,
        mute: bool,
    ) -> Result<()> {
        self.set_device_mute(command::SET_SOURCE_MUTE, source.into(), mute)
    }

    /// Sets a sink input's per-channel volume (one entry per channel of its channel map).
    pub fn set_sink_input_volume(&mut self, index: u32, volume: &ChannelVolume) -> Result<()> {
        check_volume(volume)?;
        self.ack(command::SET_SINK_INPUT_VOLUME, |w| {
            w.put_u32(index).put_cvolume(volume);
        })
    }

    /// Mutes or unmutes a sink input.
    pub fn set_sink_input_mute(&mut self, index: u32, mute: bool) -> Result<()> {
        self.ack(command::SET_SINK_INPUT_MUTE, |w| {
            w.put_u32(index).put_bool(mute);
        })
    }

    /// Moves the sink input `input` to another sink.
    pub fn move_sink_input<'a>(&mut self, input: u32, sink: impl Into<DeviceId<'a>>) -> Result<()> {
        let (index, name) = sink.into().split()?;
        self.ack(command::MOVE_SINK_INPUT, |w| {
            w.put_u32(input).put_index(index).put_string(name);
        })
    }

    /// Makes the sink called `name` the default.
    pub fn set_default_sink(&mut self, name: &str) -> Result<()> {
        let name = check_name(name)?;
        self.ack(command::SET_DEFAULT_SINK, |w| {
            w.put_string(Some(name));
        })
    }

    /// Makes the source called `name` the default.
    pub fn set_default_source(&mut self, name: &str) -> Result<()> {
        let name = check_name(name)?;
        self.ack(command::SET_DEFAULT_SOURCE, |w| {
            w.put_string(Some(name));
        })
    }

    /// Asks for [`Event::Subscription`] events about `mask`, replacing the previous mask
    /// ([`SubscriptionMask::NONE`] stops them).
    pub fn subscribe(&mut self, mask: SubscriptionMask) -> Result<()> {
        self.ack(command::SUBSCRIBE, |w| {
            w.put_u32(mask.0);
        })
    }

    fn set_device_volume(
        &mut self,
        cmd: u32,
        id: DeviceId<'_>,
        volume: &ChannelVolume,
    ) -> Result<()> {
        check_volume(volume)?;
        let (index, name) = id.split()?;
        self.ack(cmd, |w| {
            w.put_index(index).put_string(name).put_cvolume(volume);
        })
    }

    fn set_device_mute(&mut self, cmd: u32, id: DeviceId<'_>, mute: bool) -> Result<()> {
        let (index, name) = id.split()?;
        self.ack(cmd, |w| {
            w.put_index(index).put_string(name).put_bool(mute);
        })
    }

    fn ack(&mut self, cmd: u32, write: impl FnOnce(&mut TagWriter)) -> Result<()> {
        self.request(cmd, write).map(drop)
    }

    fn list<T>(
        &mut self,
        cmd: u32,
        parse: fn(&mut TagReader<'_>, u16) -> Result<T>,
    ) -> Result<Vec<T>> {
        let body = self.request(cmd, |_| {})?;
        let mut r = TagReader::new(&body);
        let mut out = Vec::new();
        while !r.is_empty() {
            out.push(parse(&mut r, self.version)?);
        }
        Ok(out)
    }

    fn one<T>(
        &mut self,
        cmd: u32,
        write: impl FnOnce(&mut TagWriter),
        parse: fn(&mut TagReader<'_>, u16) -> Result<T>,
    ) -> Result<T> {
        let body = self.request(cmd, write)?;
        parse(&mut TagReader::new(&body), self.version)
    }

    fn check_broken(&self) -> Result<()> {
        self.broken.map_or(Ok(()), |kind| Err(Error::Broken(kind)))
    }

    fn take_queued(&mut self, pred: impl Fn(&Event) -> bool) -> Option<Event> {
        let i = self.events.iter().position(pred)?;
        self.events.remove(i)
    }

    fn route(&mut self, packet: Packet) -> Result<()> {
        route_into(&mut self.events, &mut self.abandoned, packet)
    }

    fn abandon(&mut self, tag: u32) {
        if self.abandoned.len() >= MAX_ABANDONED {
            self.abandoned.pop_front();
        }
        self.abandoned.push_back(tag);
    }

    #[cfg(test)]
    pub(crate) fn rx_pending(&self) -> usize {
        self.rx.pending()
    }

    fn read_packet(&mut self) -> Result<Packet> {
        decode_packet(self.rx.read_frame(&mut self.stream)?)
    }
}

impl<S: Read + Write + ReadTimeout> Connection<S> {
    /// Like [`Connection::next_event`], but gives up after about `timeout` and returns
    /// `Ok(None)`. A packet half received by then is kept for the next call. Timeouts below
    /// [`MIN_TIMEOUT`] are raised to it; the stream's own read timeout is restored afterwards.
    pub fn next_event_timeout(&mut self, timeout: Duration) -> Result<Option<Event>> {
        self.next_event_matching_timeout(|_| true, timeout)
    }

    pub(crate) fn next_event_matching_timeout(
        &mut self,
        pred: impl Fn(&Event) -> bool,
        timeout: Duration,
    ) -> Result<Option<Event>> {
        self.check_broken()?;
        if let Some(e) = self.take_queued(&pred) {
            return Ok(Some(e));
        }
        let previous = self.stream.read_timeout()?;
        let mut reader = Deadline {
            stream: &mut self.stream,
            until: Instant::now().checked_add(timeout.max(MIN_TIMEOUT)),
        };
        let result = loop {
            let packet = match self.rx.read_frame(&mut reader).and_then(decode_packet) {
                Ok(p) => p,
                Err(Error::Io(e)) if is_timeout(&e) => break Ok(None),
                Err(e) => break Err(e),
            };
            match packet {
                Packet::Event(e) if pred(&e) => break Ok(Some(e)),
                other => {
                    if let Err(e) = route_into(&mut self.events, &mut self.abandoned, other) {
                        break Err(e);
                    }
                }
            }
        };
        if let Err(e) = self.stream.set_read_timeout(previous) {
            if let Ok(Some(event)) = result {
                self.events.push_front(event);
            }
            return Err(e.into());
        }
        result
    }
}

/// Queues an event, or drops the late reply of a request that timed out.
fn route_into(
    events: &mut VecDeque<Event>,
    abandoned: &mut VecDeque<u32>,
    packet: Packet,
) -> Result<()> {
    match packet {
        Packet::Event(e) => {
            if events.len() >= MAX_QUEUED_EVENTS {
                return Err(protocol(format!(
                    "more than {MAX_QUEUED_EVENTS} unread server events"
                )));
            }
            events.push_back(e);
            Ok(())
        }
        Packet::Reply { tag, .. } | Packet::Error { tag, .. } => {
            match abandoned.iter().position(|&t| t == tag) {
                Some(i) => {
                    abandoned.remove(i);
                    Ok(())
                }
                None => Err(protocol(format!(
                    "reply for tag {tag}, which nobody waits for"
                ))),
            }
        }
    }
}

fn cookie_field(cookie: Option<&[u8]>) -> [u8; COOKIE_LEN] {
    let mut field = [0; COOKIE_LEN];
    if let Some(cookie) = cookie.filter(|c| c.len() >= COOKIE_LEN) {
        field.copy_from_slice(&cookie[..COOKIE_LEN]);
    }
    field
}

fn is_timeout(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

fn check_volume(volume: &ChannelVolume) -> Result<()> {
    let n = volume.0.len();
    if n == 0 || n > usize::from(MAX_CHANNELS) {
        return Err(invalid(format!(
            "a volume needs 1 to {MAX_CHANNELS} channels, not {n}"
        )));
    }
    match volume.0.iter().find(|v| **v > Volume::MAX) {
        Some(v) => Err(invalid(format!(
            "volume {} exceeds the maximum {}",
            v.0,
            Volume::MAX.0
        ))),
        None => Ok(()),
    }
}

/// Re-arms the stream's read timeout before every read so the whole wait ends at `until`
/// (`None`: the timeout overflowed `Instant`, wait indefinitely).
struct Deadline<'a, S> {
    stream: &'a mut S,
    until: Option<Instant>,
}

impl<S: Read + ReadTimeout> Read for Deadline<'_, S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let timeout = match self.until {
            None => None,
            Some(until) => {
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                Some(left.max(MIN_TIMEOUT))
            }
        };
        self.stream.set_read_timeout(timeout)?;
        self.stream.read(buf)
    }
}

enum Packet {
    Reply { tag: u32, body: Vec<u8> },
    Error { tag: u32, code: ServerError },
    Event(Event),
}

fn decode_packet(frame: Frame) -> Result<Packet> {
    let Frame {
        channel,
        offset,
        flags,
        payload,
    } = frame;
    if channel != CONTROL_CHANNEL {
        return Ok(Packet::Event(Event::Data {
            channel,
            offset,
            flags,
            payload,
        }));
    }
    let mut r = TagReader::new(&payload);
    let command = r.read_u32()?;
    let tag = r.read_u32()?;
    let event = match command {
        command::REPLY => {
            return Ok(Packet::Reply {
                tag,
                body: r.remaining().to_vec(),
            });
        }
        command::ERROR => {
            return Ok(Packet::Error {
                tag,
                code: ServerError(r.read_u32()?),
            });
        }
        command::SUBSCRIBE_EVENT => {
            let raw = r.read_u32()?;
            Event::Subscription(SubscriptionEvent::from_raw(raw, r.read_u32()?))
        }
        command::RECORD_STREAM_KILLED => Event::RecordStreamKilled {
            channel: r.read_u32()?,
        },
        command::RECORD_STREAM_SUSPENDED => Event::RecordStreamSuspended {
            channel: r.read_u32()?,
            suspended: r.read_bool()?,
        },
        command::RECORD_STREAM_MOVED => Event::RecordStreamMoved {
            channel: r.read_u32()?,
            source_index: r.read_u32()?,
            source_name: r.read_string()?,
            suspended: r.read_bool()?,
            max_length: r.read_u32()?,
            fragment_size: r.read_u32()?,
            latency_usec: r.read_usec()?,
        },
        command::RECORD_BUFFER_ATTR_CHANGED => Event::RecordBufferAttrChanged {
            channel: r.read_u32()?,
            max_length: r.read_u32()?,
            fragment_size: r.read_u32()?,
            latency_usec: r.read_usec()?,
        },
        command::PLAYBACK_STREAM_KILLED => Event::PlaybackStreamKilled {
            channel: r.read_u32()?,
        },
        command::STARTED => Event::Started {
            channel: r.read_u32()?,
        },
        command => Event::Other {
            command,
            payload: r.remaining().to_vec(),
        },
    };
    Ok(Packet::Event(event))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;
    use std::time::Duration;

    #[test]
    fn handshake_sends_the_literal_auth_packet() {
        let conn = connected(35, Vec::new());
        let out = &conn.get_ref().output;
        let mut want = vec![0, 0, 1, 20, 0xff, 0xff, 0xff, 0xff];
        want.extend([0; 12]);
        want.extend([b'L', 0, 0, 0, 8, b'L', 0, 0, 0, 0, b'L', 0, 0, 0, 35]);
        want.extend([b'x', 0, 0, 1, 0]);
        want.extend([0; COOKIE_LEN]);
        assert_eq!(&out[..want.len()], &want[..]);
        assert_eq!(
            sent_commands(&out[..want.len()]).len(),
            1,
            "nothing after the cookie"
        );
    }

    #[test]
    fn the_cookie_field_is_always_cookie_len_bytes() {
        let long: Vec<u8> = (0..=255u8).cycle().take(COOKIE_LEN * 3 + 1).collect();
        let exact = vec![7; COOKIE_LEN];
        let cases: [(Option<&[u8]>, Vec<u8>); 7] = [
            (None, vec![0; COOKIE_LEN]),
            (Some(&[]), vec![0; COOKIE_LEN]),
            (Some(&[5]), vec![0; COOKIE_LEN]),
            (Some(&exact[..COOKIE_LEN - 1]), vec![0; COOKIE_LEN]),
            (Some(&exact), exact.clone()),
            (Some(&long[..COOKIE_LEN + 1]), long[..COOKIE_LEN].to_vec()),
            (Some(&long), long[..COOKIE_LEN].to_vec()),
        ];
        for (cookie, want) in cases {
            let mut script = auth_reply(35);
            script.extend(reply(1, |w| {
                w.put_u32(1);
            }));
            let conn = Connection::handshake(Peer::new(script), "x", cookie).unwrap();
            let sent = sent_commands(&conn.get_ref().output);
            let mut r = TagReader::new(&sent[0].2);
            r.read_u32().unwrap();
            assert_eq!(
                r.read_arbitrary().unwrap(),
                &want[..],
                "{:?}",
                cookie.map(<[u8]>::len)
            );
            assert!(r.is_empty());
        }
    }

    #[test]
    fn handshake_accepts_a_literal_auth_reply_and_sends_the_name() {
        let mut script = vec![0, 0, 0, 15, 0xff, 0xff, 0xff, 0xff];
        script.extend([0; 12]);
        script.extend([b'L', 0, 0, 0, 2, b'L', 0, 0, 0, 0, b'L', 0x80, 0, 0, 34]);
        script.extend(reply(1, |w| {
            w.put_u32(77);
        }));
        let conn = Connection::handshake(Peer::new(script), "meter", Some(&[9; 256])).unwrap();
        assert_eq!(conn.protocol_version(), 34);
        assert_eq!(conn.client_index(), 77);
        let sent = sent_commands(&conn.get_ref().output);
        assert_eq!(sent.len(), 2);
        let mut r = TagReader::new(&sent[0].2);
        r.read_u32().unwrap();
        assert_eq!(r.read_arbitrary().unwrap(), &[9; 256][..]);
        assert_eq!((sent[1].0, sent[1].1), (command::SET_CLIENT_NAME, 1));
        let props = TagReader::new(&sent[1].2).read_proplist().unwrap();
        assert_eq!(props.application_name(), Some("meter"));
    }

    #[test]
    fn version_negotiation_takes_the_lower_and_enforces_the_floor() {
        for (server, negotiated) in [(35, 35), (40, 35), (33, 33), (MIN_PROTOCOL_VERSION, 32)] {
            let conn = connected(server, Vec::new());
            assert_eq!(conn.protocol_version(), negotiated, "server {server}");
            assert_eq!(conn.server_protocol_version(), server);
        }
        for server in [MIN_PROTOCOL_VERSION - 1, 13, 0] {
            let e = Connection::handshake(Peer::new(auth_reply(server)), "x", None).unwrap_err();
            assert!(
                matches!(e, Error::Version { server: s, minimum: MIN_PROTOCOL_VERSION } if s == server),
                "{e:?}"
            );
        }
    }

    #[test]
    fn rejected_auth_is_an_auth_error() {
        let e = Connection::handshake(Peer::new(error(0, 1)), "x", None).unwrap_err();
        assert!(matches!(e, Error::Auth(ServerError(1))));
    }

    #[test]
    fn server_error_reply_is_typed() {
        let mut conn = connected(35, error(2, 5));
        let e = conn.server_info().unwrap_err();
        assert!(matches!(e, Error::Server(ServerError(5))), "{e:?}");
    }

    #[test]
    fn reply_with_another_tag_is_a_protocol_error() {
        let mut conn = connected(35, reply(9, |_| {}));
        assert!(matches!(conn.server_info(), Err(Error::Protocol(_))));
        let mut conn = connected(35, error(3, 5));
        assert!(matches!(conn.sinks(), Err(Error::Protocol(_))));
    }

    #[test]
    fn closed_connection_while_waiting_is_io() {
        let mut conn = connected(35, Vec::new());
        assert!(matches!(conn.server_info(), Err(Error::Io(_))));
    }

    #[test]
    fn events_before_the_reply_are_queued_in_order() {
        let mut script = control(command::SUBSCRIBE_EVENT, u32::MAX, |w| {
            w.put_u32(0x10).put_u32(4);
        });
        script.extend(data(3, &[1, 2]));
        script.extend(control(command::STARTED, u32::MAX, |w| {
            w.put_u32(3);
        }));
        script.extend(control(command::RECORD_STREAM_KILLED, u32::MAX, |w| {
            w.put_u32(3);
        }));
        script.extend(control(command::PLAYBACK_STREAM_KILLED, u32::MAX, |w| {
            w.put_u32(1);
        }));
        script.extend(control(200, u32::MAX, |w| {
            w.put_bool(true);
        }));
        script.extend(reply(2, |w| {
            server_info_body(w);
        }));
        script.extend(data(3, &[5]));
        let mut conn = connected(35, script);
        conn.server_info().unwrap();
        let mut got = Vec::new();
        for _ in 0..7 {
            got.push(conn.next_event().unwrap());
        }
        assert_eq!(
            got,
            vec![
                Event::Subscription(SubscriptionEvent::from_raw(0x10, 4)),
                Event::Data {
                    channel: 3,
                    offset: 0,
                    flags: 0,
                    payload: vec![1, 2]
                },
                Event::Started { channel: 3 },
                Event::RecordStreamKilled { channel: 3 },
                Event::PlaybackStreamKilled { channel: 1 },
                Event::Other {
                    command: 200,
                    payload: vec![b'1']
                },
                Event::Data {
                    channel: 3,
                    offset: 0,
                    flags: 0,
                    payload: vec![5]
                },
            ]
        );
        assert!(matches!(conn.next_event(), Err(Error::Io(_))));
    }

    #[test]
    fn unsolicited_reply_while_reading_events_is_a_protocol_error() {
        let mut conn = connected(35, reply(5, |_| {}));
        assert!(matches!(conn.next_event(), Err(Error::Protocol(_))));
    }

    #[test]
    fn malformed_known_event_is_a_protocol_error() {
        let script = control(command::SUBSCRIBE_EVENT, u32::MAX, |w| {
            w.put_u32(1);
        });
        let mut conn = connected(35, script);
        assert!(matches!(conn.next_event(), Err(Error::Protocol(_))));
    }

    #[test]
    fn event_queue_is_bounded() {
        let mut script = Vec::new();
        for _ in 0..=MAX_QUEUED_EVENTS {
            script.extend(data(1, &[]));
        }
        script.extend(reply(2, server_info_body));
        let mut conn = connected(35, script);
        assert!(matches!(conn.server_info(), Err(Error::Protocol(_))));
    }

    #[test]
    fn tags_increase_per_request() {
        let mut script = reply(2, server_info_body);
        script.extend(reply(3, |_| {}));
        script.extend(reply(4, |_| {}));
        let mut conn = connected(35, script);
        conn.server_info().unwrap();
        assert!(conn.sinks().unwrap().is_empty());
        assert!(conn.sink_inputs().unwrap().is_empty());
        let sent = sent_commands(&conn.get_ref().output);
        let tags: Vec<_> = sent.iter().map(|c| (c.0, c.1)).collect();
        assert_eq!(
            tags,
            [
                (command::AUTH, 0),
                (command::SET_CLIENT_NAME, 1),
                (command::GET_SERVER_INFO, 2),
                (command::GET_SINK_INFO_LIST, 3),
                (command::GET_SINK_INPUT_INFO_LIST, 4)
            ]
        );
    }

    fn descriptor(len: u32) -> Vec<u8> {
        let mut d = len.to_be_bytes().to_vec();
        d.extend([0xff; 4]);
        d.extend([0; 12]);
        d
    }

    fn sent_since(conn: &Connection<Peer>, start: usize) -> Vec<u8> {
        conn.get_ref().output[start..].to_vec()
    }

    #[test]
    fn set_sink_mute_by_index_sends_the_literal_packet() {
        let mut conn = connected(35, reply(2, |_| {}));
        let start = conn.get_ref().output.len();
        conn.set_sink_mute(3, true).unwrap();
        let mut want = descriptor(17);
        want.extend([
            b'L', 0, 0, 0, 39, b'L', 0, 0, 0, 2, b'L', 0, 0, 0, 3, b'N', b'1',
        ]);
        assert_eq!(sent_since(&conn, start), want);
    }

    #[test]
    fn set_sink_input_volume_sends_the_literal_packet() {
        let mut conn = connected(35, reply(2, |_| {}));
        let start = conn.get_ref().output.len();
        let v = ChannelVolume(vec![Volume::NORM, Volume(0x8000)]);
        conn.set_sink_input_volume(12, &v).unwrap();
        let mut want = descriptor(25);
        want.extend([b'L', 0, 0, 0, 37, b'L', 0, 0, 0, 2, b'L', 0, 0, 0, 12]);
        want.extend([b'v', 2, 0, 1, 0, 0, 0, 0, 0x80, 0]);
        assert_eq!(sent_since(&conn, start), want);
    }

    #[test]
    fn set_sink_volume_by_name_sends_the_literal_packet() {
        let mut conn = connected(35, reply(2, |_| {}));
        let start = conn.get_ref().output.len();
        // 10 % on the left (raw 6554 = 0x199a), 50 % on the right.
        let v = ChannelVolume(vec![Volume(0x199a), Volume(0x8000)]);
        conn.set_sink_volume("out", &v).unwrap();
        let mut want = descriptor(30);
        want.extend([
            b'L', 0, 0, 0, 36, b'L', 0, 0, 0, 2, b'L', 0xff, 0xff, 0xff, 0xff,
        ]);
        want.extend([b't', b'o', b'u', b't', 0]);
        want.extend([b'v', 2, 0, 0, 0x19, 0x9a, 0, 0, 0x80, 0]);
        assert_eq!(sent_since(&conn, start), want);
    }

    #[test]
    fn subscribe_sends_the_literal_mask() {
        let mut conn = connected(35, reply(2, |_| {}));
        let start = conn.get_ref().output.len();
        conn.subscribe(SubscriptionMask::ALL).unwrap();
        let mut want = descriptor(15);
        want.extend([b'L', 0, 0, 0, 35, b'L', 0, 0, 0, 2, b'L', 0, 0, 0x02, 0xff]);
        assert_eq!(sent_since(&conn, start), want);
    }

    #[test]
    fn device_setters_address_by_index_or_by_name() {
        let script = (2..10).flat_map(|tag| reply(tag, |_| {})).collect();
        let mut conn = connected(35, script);
        let v = ChannelVolume::uniform(2, Volume(0x1234));
        conn.set_sink_volume(1, &v).unwrap();
        conn.set_sink_volume("speakers", &v).unwrap();
        conn.set_sink_mute("speakers", false).unwrap();
        conn.set_source_volume(70, &v).unwrap();
        conn.set_source_volume("mic", &v).unwrap();
        conn.set_source_mute(70, true).unwrap();
        conn.set_source_mute("mic", false).unwrap();
        conn.set_sink_mute(1, false).unwrap();
        let sent = sent_commands(&conn.get_ref().output);
        let decode = |i: usize| {
            let mut r = TagReader::new(&sent[i].2);
            let id = (r.read_index().unwrap(), r.read_string().unwrap());
            (sent[i].0, id, r)
        };
        let name = |n: &str| (None, Some(n.to_string()));
        let index = |i: u32| (Some(i), None);
        let expect_volume = |mut r: TagReader<'_>| {
            assert_eq!(
                r.read_cvolume().unwrap(),
                ChannelVolume::uniform(2, Volume(0x1234))
            );
            assert!(r.is_empty());
        };
        let expect_mute = |mut r: TagReader<'_>, want: bool| {
            assert_eq!(r.read_bool().unwrap(), want);
            assert!(r.is_empty());
        };
        let (c, id, r) = decode(2);
        assert_eq!((c, id), (command::SET_SINK_VOLUME, index(1)));
        expect_volume(r);
        let (c, id, r) = decode(3);
        assert_eq!((c, id), (command::SET_SINK_VOLUME, name("speakers")));
        expect_volume(r);
        let (c, id, r) = decode(4);
        assert_eq!((c, id), (command::SET_SINK_MUTE, name("speakers")));
        expect_mute(r, false);
        let (c, id, r) = decode(5);
        assert_eq!((c, id), (command::SET_SOURCE_VOLUME, index(70)));
        expect_volume(r);
        let (c, id, r) = decode(6);
        assert_eq!((c, id), (command::SET_SOURCE_VOLUME, name("mic")));
        expect_volume(r);
        let (c, id, r) = decode(7);
        assert_eq!((c, id), (command::SET_SOURCE_MUTE, index(70)));
        expect_mute(r, true);
        let (c, id, r) = decode(8);
        assert_eq!((c, id), (command::SET_SOURCE_MUTE, name("mic")));
        expect_mute(r, false);
        let (c, id, r) = decode(9);
        assert_eq!((c, id), (command::SET_SINK_MUTE, index(1)));
        expect_mute(r, false);
    }

    #[test]
    fn stream_setters_move_and_defaults_send_their_fields() {
        let script = (2..8).flat_map(|tag| reply(tag, |_| {})).collect();
        let mut conn = connected(35, script);
        conn.set_sink_input_mute(12, true).unwrap();
        conn.move_sink_input(12, 7).unwrap();
        conn.move_sink_input(12, "headphones").unwrap();
        conn.set_default_sink("speakers").unwrap();
        conn.set_default_source("mic").unwrap();
        conn.subscribe(SubscriptionMask::SINK | SubscriptionMask::SINK_INPUT)
            .unwrap();
        let sent = sent_commands(&conn.get_ref().output);
        let mut r = TagReader::new(&sent[2].2);
        assert_eq!(sent[2].0, command::SET_SINK_INPUT_MUTE);
        assert_eq!((r.read_u32().unwrap(), r.read_bool().unwrap()), (12, true));
        assert!(r.is_empty());
        for (i, want) in [
            (3, (Some(7), None)),
            (4, (None, Some("headphones".to_string()))),
        ] {
            let mut r = TagReader::new(&sent[i].2);
            assert_eq!(sent[i].0, command::MOVE_SINK_INPUT);
            assert_eq!(r.read_u32().unwrap(), 12);
            assert_eq!((r.read_index().unwrap(), r.read_string().unwrap()), want);
            assert!(r.is_empty());
        }
        for (i, cmd, name) in [
            (5, command::SET_DEFAULT_SINK, "speakers"),
            (6, command::SET_DEFAULT_SOURCE, "mic"),
        ] {
            let mut r = TagReader::new(&sent[i].2);
            assert_eq!(sent[i].0, cmd);
            assert_eq!(r.read_string().unwrap().as_deref(), Some(name));
            assert!(r.is_empty());
        }
        let mut r = TagReader::new(&sent[7].2);
        assert_eq!(
            (sent[7].0, r.read_u32().unwrap()),
            (command::SUBSCRIBE, 0x5)
        );
    }

    #[test]
    fn setter_error_replies_are_server_errors() {
        let mut script = error(2, 5);
        script.extend(error(3, 3));
        script.extend(error(4, 1));
        script.extend(error(5, 99));
        let mut conn = connected(35, script);
        let v = ChannelVolume::uniform(1, Volume::NORM);
        assert!(matches!(
            conn.set_sink_volume("gone", &v),
            Err(Error::Server(ServerError::NO_ENTITY))
        ));
        assert!(matches!(
            conn.move_sink_input(1, 2),
            Err(Error::Server(ServerError(3)))
        ));
        assert!(matches!(
            conn.set_default_sink("x"),
            Err(Error::Server(ServerError(1)))
        ));
        assert!(matches!(
            conn.subscribe(SubscriptionMask::ALL),
            Err(Error::Server(ServerError(99)))
        ));
    }

    #[test]
    fn volume_channel_count_and_level_are_checked_before_sending() {
        let script = (2..6).flat_map(|tag| reply(tag, |_| {})).collect();
        let mut conn = connected(35, script);
        let invalid = |r: Result<()>| matches!(r, Err(Error::InvalidArgument(_)));
        assert!(invalid(conn.set_sink_volume(1, &ChannelVolume(vec![]))));
        assert!(invalid(conn.set_sink_input_volume(
            1,
            &ChannelVolume::uniform(33, Volume::NORM)
        )));
        assert!(invalid(conn.set_source_volume(
            1,
            &ChannelVolume::uniform(255, Volume::NORM)
        )));
        let over = ChannelVolume(vec![Volume::NORM, Volume(Volume::MAX.0 + 1)]);
        assert!(invalid(conn.set_sink_volume(1, &over)));
        assert!(invalid(conn.set_sink_volume(
            "a\0b",
            &ChannelVolume::uniform(1, Volume::NORM)
        )));
        assert!(invalid(conn.set_sink_mute("a\0", true)));
        assert!(invalid(conn.move_sink_input(1, "\0")));
        assert!(invalid(conn.set_default_sink("x\0y")));
        assert!(invalid(conn.set_default_source("\0")));
        assert_eq!(
            sent_commands(&conn.get_ref().output).len(),
            2,
            "nothing sent"
        );

        conn.set_sink_volume(1, &ChannelVolume::uniform(1, Volume::MUTED))
            .unwrap();
        conn.set_sink_volume(1, &ChannelVolume::uniform(MAX_CHANNELS, Volume::MAX))
            .unwrap();
        conn.set_sink_input_volume(1, &ChannelVolume::uniform(32, Volume::NORM))
            .unwrap();
        conn.set_default_sink("").unwrap();
        let sent = sent_commands(&conn.get_ref().output);
        let mut r = TagReader::new(&sent[3].2);
        r.read_index().unwrap();
        r.read_string().unwrap();
        assert_eq!(r.read_cvolume().unwrap().0.len(), 32);
    }

    #[test]
    fn subscription_events_arrive_typed_and_interleave_with_replies_in_order() {
        use crate::{ChangeKind, Facility};
        let event = |raw: u32, index: u32| {
            control(command::SUBSCRIBE_EVENT, u32::MAX, |w| {
                w.put_u32(raw).put_u32(index);
            })
        };
        let mut script = event(0x00, 1);
        script.extend(reply(2, |_| {}));
        script.extend(event(0x12, 7));
        script.extend(event(0x27, u32::MAX));
        script.extend(reply(3, |w| sink_body(w, 1, 0, 35)));
        script.extend(event(0x3e, 9));
        let mut conn = connected(35, script);
        conn.subscribe(SubscriptionMask::ALL).unwrap();
        assert_eq!(conn.sinks().unwrap().len(), 1);
        let got: Vec<_> = (0..4)
            .map(|_| match conn.next_event().unwrap() {
                Event::Subscription(e) => (e.facility, e.kind, e.index, e.raw),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            got,
            [
                (Facility::Sink, ChangeKind::New, 1, 0x00),
                (Facility::SinkInput, ChangeKind::Change, 7, 0x12),
                (Facility::Server, ChangeKind::Remove, u32::MAX, 0x27),
                (Facility::Unknown(14), ChangeKind::Unknown(3), 9, 0x3e),
            ]
        );
    }

    #[test]
    fn record_stream_notifications_decode() {
        let mut script = control(command::RECORD_STREAM_SUSPENDED, u32::MAX, |w| {
            w.put_u32(4).put_bool(true);
        });
        script.extend(control(command::RECORD_STREAM_MOVED, u32::MAX, |w| {
            w.put_u32(4)
                .put_u32(71)
                .put_string(Some("other.monitor"))
                .put_bool(false)
                .put_u32(1000)
                .put_u32(200)
                .put_usec(5000);
        }));
        script.extend(control(
            command::RECORD_BUFFER_ATTR_CHANGED,
            u32::MAX,
            |w| {
                w.put_u32(4).put_u32(2000).put_u32(400).put_usec(6000);
            },
        ));
        script.extend(control(command::RECORD_STREAM_SUSPENDED, u32::MAX, |w| {
            w.put_u32(4);
        }));
        let mut conn = connected(35, script);
        assert_eq!(
            conn.next_event().unwrap(),
            Event::RecordStreamSuspended {
                channel: 4,
                suspended: true
            }
        );
        assert_eq!(
            conn.next_event().unwrap(),
            Event::RecordStreamMoved {
                channel: 4,
                source_index: 71,
                source_name: Some("other.monitor".into()),
                suspended: false,
                max_length: 1000,
                fragment_size: 200,
                latency_usec: 5000
            }
        );
        assert_eq!(
            conn.next_event().unwrap(),
            Event::RecordBufferAttrChanged {
                channel: 4,
                max_length: 2000,
                fragment_size: 400,
                latency_usec: 6000
            }
        );
        assert!(
            matches!(conn.next_event(), Err(Error::Protocol(_))),
            "truncated event"
        );
    }

    #[test]
    fn timeout_with_nothing_pending_returns_none_and_restores_the_timeout() {
        let mut conn = connected(35, Vec::new());
        conn.get_mut().stall_at_end = true;
        conn.get_ref()
            .timeouts
            .borrow_mut()
            .push(Some(Duration::from_secs(3)));
        assert_eq!(
            conn.next_event_timeout(Duration::from_millis(50)).unwrap(),
            None
        );
        assert_eq!(conn.next_event_timeout(Duration::ZERO).unwrap(), None);
        assert_eq!(conn.next_event_timeout(Duration::MAX).unwrap(), None);
        let set = conn.get_ref().timeouts.borrow().clone();
        assert_eq!(set.last(), Some(&Some(Duration::from_secs(3))));
        assert!(set.iter().all(|t| *t != Some(Duration::ZERO)));
        assert!(
            set.iter()
                .flatten()
                .all(|t| *t >= MIN_TIMEOUT && *t <= Duration::from_secs(3))
        );
        assert!(
            set.contains(&None),
            "an unrepresentable deadline waits without a timeout"
        );
    }

    #[test]
    fn queued_events_are_returned_without_reading() {
        let mut script = data(1, &[1]);
        script.extend(reply(2, server_info_body));
        let mut conn = connected(35, script);
        conn.server_info().unwrap();
        let before = conn.get_ref().timeouts.borrow().len();
        assert!(matches!(
            conn.next_event_timeout(Duration::ZERO).unwrap(),
            Some(Event::Data { channel: 1, .. })
        ));
        assert_eq!(conn.get_ref().timeouts.borrow().len(), before);
    }

    #[test]
    fn a_timeout_at_any_byte_of_a_frame_resumes_on_the_next_call() {
        let packets = [
            data(3, &[1, 2, 3]),
            control(command::STARTED, u32::MAX, |w| {
                w.put_u32(3);
            }),
        ];
        let len: usize = packets.iter().map(Vec::len).sum();
        for stall in 0..=len {
            let mut conn = connected(35, Vec::new());
            let base = conn.get_ref().input_len();
            for p in &packets {
                conn.get_mut().push_input(p);
            }
            conn.get_mut().stalls = vec![(base + stall) as u64];
            conn.get_mut().stall_at_end = true;
            let mut got = Vec::new();
            let mut nones = 0;
            while got.len() < 2 {
                match conn.next_event_timeout(Duration::from_millis(1)).unwrap() {
                    Some(e) => got.push(e),
                    None => nones += 1,
                }
                assert!(nones <= 1, "stall {stall}: timed out twice");
            }
            assert_eq!(nones, usize::from(stall < len), "stall {stall}");
            assert!(
                matches!(&got[0], Event::Data { channel: 3, payload, .. } if payload == &[1, 2, 3])
            );
            assert_eq!(got[1], Event::Started { channel: 3 });
            assert_eq!(
                conn.next_event_timeout(Duration::from_millis(1)).unwrap(),
                None
            );
        }
    }

    #[test]
    fn a_timed_out_request_drops_its_late_reply() {
        let mut conn = connected(35, Vec::new());
        conn.get_mut().stall_at_end = true;
        let e = conn.server_info().unwrap_err();
        assert!(matches!(e, Error::Io(ref io) if io.kind() == io::ErrorKind::WouldBlock));
        conn.get_mut().stall_at_end = false;
        conn.get_mut().push_input(&reply(2, server_info_body));
        conn.get_mut().push_input(&data(5, &[1]));
        conn.get_mut().push_input(&reply(3, |_| {}));
        assert!(conn.sinks().unwrap().is_empty());
        assert!(matches!(
            conn.next_event().unwrap(),
            Event::Data { channel: 5, .. }
        ));
        conn.get_mut().push_input(&reply(2, |_| {}));
        assert!(
            matches!(conn.next_event(), Err(Error::Protocol(_))),
            "only dropped once"
        );
    }

    /// Every call after the failed write fails the same way and leaves the stream alone.
    fn assert_stays_broken(conn: &mut Connection<Peer>, kind: io::ErrorKind) {
        let (written, read) = (conn.get_ref().output.len(), conn.get_ref().read_pos());
        let timeouts = conn.get_ref().timeouts.borrow().len();
        let broken = |e: Error| matches!(e, Error::Broken(k) if k == kind);
        assert!(broken(conn.server_info().unwrap_err()));
        assert!(broken(conn.subscribe(SubscriptionMask::ALL).unwrap_err()));
        assert!(broken(conn.next_event().unwrap_err()));
        assert!(broken(conn.next_event_timeout(Duration::ZERO).unwrap_err()));
        assert_eq!(conn.get_ref().output.len(), written);
        assert_eq!(conn.get_ref().read_pos(), read);
        assert_eq!(conn.get_ref().timeouts.borrow().len(), timeouts);
    }

    #[test]
    fn a_write_failing_after_any_number_of_bytes_breaks_the_connection() {
        let frame_len = control(command::SUBSCRIBE, 2, |w| {
            w.put_u32(0);
        })
        .len();
        for kind in [
            io::ErrorKind::TimedOut,
            io::ErrorKind::WouldBlock,
            io::ErrorKind::BrokenPipe,
        ] {
            for accepted in 0..=frame_len {
                let mut script = data(4, &[1]);
                script.extend(reply(2, |_| {}));
                let mut conn = connected(35, script);
                let start = conn.get_ref().output.len();
                conn.get_mut().fail_writes_at = Some(start + accepted);
                conn.get_mut().write_error = kind;
                let result = conn.subscribe(SubscriptionMask::NONE);
                assert_eq!(conn.get_ref().output.len() - start, accepted);
                if accepted == frame_len {
                    result.unwrap();
                    assert!(matches!(
                        conn.next_event(),
                        Ok(Event::Data { channel: 4, .. })
                    ));
                    continue;
                }
                let e = result.unwrap_err();
                assert!(
                    matches!(e, Error::Broken(k) if k == kind),
                    "{kind:?} after {accepted}: {e:?}"
                );
                assert_stays_broken(&mut conn, kind);
            }
        }
    }

    #[test]
    fn a_write_timeout_is_told_apart_from_a_read_timeout() {
        let mut conn = connected(35, Vec::new());
        conn.get_mut().stall_at_end = true;
        let read = conn.server_info().unwrap_err();
        assert!(
            matches!(read, Error::Io(ref e) if is_timeout(e)),
            "{read:?}"
        );
        conn.get_mut().stall_at_end = false;
        conn.get_mut().push_input(&reply(3, |_| {}));
        conn.subscribe(SubscriptionMask::ALL).unwrap();

        conn.get_mut().fail_writes_at = Some(conn.get_ref().output.len() + 3);
        let write = conn.server_info().unwrap_err();
        assert!(
            matches!(write, Error::Broken(io::ErrorKind::TimedOut)),
            "{write:?}"
        );
        assert_stays_broken(&mut conn, io::ErrorKind::TimedOut);
    }

    #[test]
    fn a_failed_handshake_write_is_broken_and_an_oversized_packet_is_not() {
        let mut peer = Peer::new(auth_reply(35));
        peer.fail_writes_at = Some(0);
        let e = Connection::handshake(peer, "x", None).unwrap_err();
        assert!(matches!(e, Error::Broken(io::ErrorKind::TimedOut)), "{e:?}");

        let mut conn = connected(35, reply(3, |_| {}));
        let start = conn.get_ref().output.len();
        let huge = vec![0; frame::MAX_FRAME_LEN as usize];
        let e = conn
            .request(command::GET_SERVER_INFO, |w| {
                w.put_arbitrary(&huge);
            })
            .unwrap_err();
        assert!(matches!(e, Error::Protocol(_)), "{e:?}");
        assert_eq!(conn.get_ref().output.len(), start, "nothing sent");
        conn.request(command::GET_SERVER_INFO, |_| {}).unwrap();
    }

    #[test]
    fn an_unsolicited_reply_during_a_timed_wait_is_a_protocol_error() {
        let mut conn = connected(35, reply(40, |_| {}));
        assert!(matches!(
            conn.next_event_timeout(Duration::from_secs(1)),
            Err(Error::Protocol(_))
        ));
    }
}
