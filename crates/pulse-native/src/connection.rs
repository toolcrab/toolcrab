//! A blocking, single-threaded connection: handshake, tagged request / reply, and a queue of
//! packets the server sends on its own.

use std::collections::VecDeque;
use std::io::{Read, Write};

use crate::error::{Error, Result, ServerError, protocol};
use crate::frame::{self, CONTROL_CHANNEL, Frame};
use crate::introspect::{self, ServerInfo, SinkInfo, SinkInputInfo};
use crate::tagstruct::{Proplist, TagReader, TagWriter};

/// The protocol version this crate offers.
pub const PROTOCOL_VERSION: u16 = 35;
/// The oldest protocol version this crate accepts; every layout it decodes is complete from here on.
pub const MIN_PROTOCOL_VERSION: u16 = 32;
/// Size of the authentication cookie servers expect.
pub const COOKIE_LEN: usize = 256;
/// Most server-initiated packets kept while nobody reads them.
pub const MAX_QUEUED_EVENTS: usize = 4096;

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
    /// List the sinks.
    pub const GET_SINK_INFO_LIST: u32 = 22;
    /// List the sink inputs.
    pub const GET_SINK_INPUT_INFO_LIST: u32 = 30;
    /// The server killed a playback stream.
    pub const PLAYBACK_STREAM_KILLED: u32 = 64;
    /// The server killed a record stream.
    pub const RECORD_STREAM_KILLED: u32 = 65;
    /// A subscription event.
    pub const SUBSCRIBE_EVENT: u32 = 66;
    /// A playback stream started playing.
    pub const STARTED: u32 = 86;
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
    /// Something changed on the server (only after subscribing).
    Subscription {
        /// Facility in the low 4 bits, change type (new / change / remove) in bits 4-5.
        event: u32,
        /// Index of the object that changed.
        index: u32,
    },
    /// The server killed a record stream.
    RecordStreamKilled {
        /// Stream channel.
        channel: u32,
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

/// A connection to a server over any blocking byte stream.
#[derive(Debug)]
pub struct Connection<S> {
    stream: S,
    version: u16,
    server_version: u16,
    client_index: u32,
    next_tag: u32,
    events: VecDeque<Event>,
}

impl<S: Read + Write> Connection<S> {
    /// Authenticates on `stream` and names the client `app_name` (`application.name`).
    ///
    /// `cookie` is the content of the cookie file ([`COOKIE_LEN`] bytes); `None` sends an
    /// empty one, which servers that authenticate by socket credentials accept.
    pub fn handshake(stream: S, app_name: &str, cookie: Option<&[u8]>) -> Result<Self> {
        let mut conn = Connection {
            stream,
            version: PROTOCOL_VERSION,
            server_version: 0,
            client_index: 0,
            next_tag: 0,
            events: VecDeque::new(),
        };
        let offer = u32::from(PROTOCOL_VERSION) & !(FLAG_SHM | FLAG_MEMFD);
        let reply = conn.request(command::AUTH, |w| {
            w.put_u32(offer).put_arbitrary(cookie.unwrap_or_default());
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
    /// arriving meanwhile are queued for [`Connection::next_event`].
    pub fn request(&mut self, command: u32, write: impl FnOnce(&mut TagWriter)) -> Result<Vec<u8>> {
        let tag = self.next_tag;
        self.next_tag = self.next_tag.wrapping_add(1) % u32::MAX;
        let mut w = TagWriter::new();
        w.put_u32(command).put_u32(tag);
        write(&mut w);
        frame::write_frame(&mut self.stream, CONTROL_CHANNEL, &w.into_bytes())?;
        loop {
            match self.read_packet()? {
                Packet::Reply { tag: got, body } if got == tag => return Ok(body),
                Packet::Error { tag: got, code } if got == tag => return Err(Error::Server(code)),
                Packet::Reply { tag: got, .. } | Packet::Error { tag: got, .. } => {
                    return Err(protocol(format!(
                        "reply for tag {got} while waiting for {tag}"
                    )));
                }
                Packet::Event(e) => self.queue(e)?,
            }
        }
    }

    /// The next server-initiated packet: a queued one first, otherwise blocks for a new one.
    pub fn next_event(&mut self) -> Result<Event> {
        self.next_event_matching(|_| true)
    }

    /// The oldest event `pred` accepts, queued or new; events it rejects stay queued in order.
    pub(crate) fn next_event_matching(&mut self, pred: impl Fn(&Event) -> bool) -> Result<Event> {
        if let Some(i) = self.events.iter().position(&pred) {
            return Ok(self.events.remove(i).expect("position is in range"));
        }
        loop {
            match self.read_packet()? {
                Packet::Event(e) if pred(&e) => return Ok(e),
                Packet::Event(e) => self.queue(e)?,
                Packet::Reply { tag, .. } | Packet::Error { tag, .. } => {
                    return Err(protocol(format!("unsolicited reply for tag {tag}")));
                }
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
        let body = self.request(command::GET_SINK_INFO_LIST, |_| {})?;
        let mut r = TagReader::new(&body);
        let mut out = Vec::new();
        while !r.is_empty() {
            out.push(introspect::parse_sink_info(&mut r, self.version)?);
        }
        Ok(out)
    }

    /// Every sink input (playback stream of an application).
    pub fn sink_inputs(&mut self) -> Result<Vec<SinkInputInfo>> {
        let body = self.request(command::GET_SINK_INPUT_INFO_LIST, |_| {})?;
        let mut r = TagReader::new(&body);
        let mut out = Vec::new();
        while !r.is_empty() {
            out.push(introspect::parse_sink_input_info(&mut r, self.version)?);
        }
        Ok(out)
    }

    fn queue(&mut self, e: Event) -> Result<()> {
        if self.events.len() >= MAX_QUEUED_EVENTS {
            return Err(protocol(format!(
                "more than {MAX_QUEUED_EVENTS} unread server events"
            )));
        }
        self.events.push_back(e);
        Ok(())
    }

    fn read_packet(&mut self) -> Result<Packet> {
        let Frame {
            channel,
            offset,
            flags,
            payload,
        } = frame::read_frame(&mut self.stream)?;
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
        Ok(match command {
            command::REPLY => Packet::Reply {
                tag,
                body: r.remaining().to_vec(),
            },
            command::ERROR => Packet::Error {
                tag,
                code: ServerError(r.read_u32()?),
            },
            command::SUBSCRIBE_EVENT => Packet::Event(Event::Subscription {
                event: r.read_u32()?,
                index: r.read_u32()?,
            }),
            command::RECORD_STREAM_KILLED => Packet::Event(Event::RecordStreamKilled {
                channel: r.read_u32()?,
            }),
            command::PLAYBACK_STREAM_KILLED => Packet::Event(Event::PlaybackStreamKilled {
                channel: r.read_u32()?,
            }),
            command::STARTED => Packet::Event(Event::Started {
                channel: r.read_u32()?,
            }),
            command => Packet::Event(Event::Other {
                command,
                payload: r.remaining().to_vec(),
            }),
        })
    }
}

enum Packet {
    Reply { tag: u32, body: Vec<u8> },
    Error { tag: u32, code: ServerError },
    Event(Event),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    #[test]
    fn handshake_sends_the_literal_auth_packet() {
        let conn = connected(35, Vec::new());
        let out = &conn.get_ref().output;
        let mut want = vec![0, 0, 0, 20, 0xff, 0xff, 0xff, 0xff];
        want.extend([0; 12]);
        want.extend([b'L', 0, 0, 0, 8, b'L', 0, 0, 0, 0, b'L', 0, 0, 0, 35]);
        want.extend([b'x', 0, 0, 0, 0]);
        assert_eq!(&out[..want.len()], &want[..]);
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
        script.extend(control(77, u32::MAX, |w| {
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
                Event::Subscription {
                    event: 0x10,
                    index: 4
                },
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
                    command: 77,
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
}
