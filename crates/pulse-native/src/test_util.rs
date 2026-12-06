//! A scripted in-memory server and packet builders for the unit tests.

use std::cell::RefCell;
use std::io::{self, Cursor, Read, Write};
use std::time::Duration;

use crate::connection::{Connection, ReadTimeout, command};
use crate::frame::{self, CONTROL_CHANNEL};
use crate::tagstruct::{
    ChannelMap, ChannelVolume, FormatInfo, Proplist, SampleFormat, SampleSpec, TagReader,
    TagWriter, Volume,
};

/// A timed-wait limit no test reaches: [`Peer`] answers or stalls at once, so with it only a
/// scripted stall returns `None`, however slow the machine.
pub const UNREACHED: Duration = Duration::from_secs(3600);

/// Replays `input` to the client and records everything the client writes.
///
/// A read at an offset listed in `stalls` fails once with `WouldBlock` (as a socket whose read
/// timeout fired); with `stall_at_end`, reads past the input do the same instead of hitting EOF.
/// Once `output` holds `fail_writes_at` bytes, every write fails with `write_error`.
#[derive(Debug)]
pub struct Peer {
    input: Cursor<Vec<u8>>,
    pub output: Vec<u8>,
    pub stalls: Vec<u64>,
    pub stall_at_end: bool,
    pub fail_writes_at: Option<usize>,
    pub write_error: io::ErrorKind,
    /// Every read timeout the client set, in order.
    pub timeouts: RefCell<Vec<Option<Duration>>>,
}

impl Peer {
    pub fn new(input: Vec<u8>) -> Self {
        Peer {
            input: Cursor::new(input),
            output: Vec::new(),
            stalls: Vec::new(),
            stall_at_end: false,
            fail_writes_at: None,
            write_error: io::ErrorKind::TimedOut,
            timeouts: RefCell::new(Vec::new()),
        }
    }

    /// Bytes of input so far (consumed or not).
    pub fn input_len(&self) -> usize {
        self.input.get_ref().len()
    }

    /// Bytes of input the client consumed.
    pub fn read_pos(&self) -> u64 {
        self.input.position()
    }

    /// Appends bytes the server sends later.
    pub fn push_input(&mut self, more: &[u8]) {
        self.input.get_mut().extend_from_slice(more);
    }
}

impl Read for Peer {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let pos = self.input.position();
        if let Some(i) = self.stalls.iter().position(|&s| s == pos) {
            self.stalls.remove(i);
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let len = self.input.get_ref().len() as u64;
        if pos >= len && self.stall_at_end {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let next = self.stalls.iter().copied().filter(|&s| s > pos).min();
        let room = next.map_or(buf.len() as u64, |s| (s - pos).min(buf.len() as u64));
        self.input.read(&mut buf[..room as usize])
    }
}

impl ReadTimeout for Peer {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        if timeout == Some(Duration::ZERO) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.timeouts.borrow_mut().push(timeout);
        Ok(())
    }

    fn read_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(self.timeouts.borrow().last().copied().flatten())
    }
}

impl Write for Peer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let room = self
            .fail_writes_at
            .map_or(buf.len(), |at| at.saturating_sub(self.output.len()));
        if room == 0 && !buf.is_empty() {
            return Err(self.write_error.into());
        }
        let n = room.min(buf.len());
        self.output.extend_from_slice(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub fn control(cmd: u32, tag: u32, body: impl FnOnce(&mut TagWriter)) -> Vec<u8> {
    let mut w = TagWriter::new();
    w.put_u32(cmd).put_u32(tag);
    body(&mut w);
    let mut out = Vec::new();
    frame::write_frame(&mut out, CONTROL_CHANNEL, &w.into_bytes()).unwrap();
    out
}

pub fn reply(tag: u32, body: impl FnOnce(&mut TagWriter)) -> Vec<u8> {
    control(command::REPLY, tag, body)
}

pub fn error(tag: u32, code: u32) -> Vec<u8> {
    control(command::ERROR, tag, |w| {
        w.put_u32(code);
    })
}

pub fn data(channel: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    frame::write_frame(&mut out, channel, payload).unwrap();
    out
}

pub fn auth_reply(server_version: u16) -> Vec<u8> {
    reply(0, |w| {
        w.put_u32(server_version.into());
    })
}

/// A connection that completed the handshake, with `rest` queued after it; requests start at tag 2.
pub fn connected(server_version: u16, rest: Vec<u8>) -> Connection<Peer> {
    let mut script = auth_reply(server_version);
    script.extend(reply(1, |w| {
        w.put_u32(5);
    }));
    script.extend(rest);
    Connection::handshake(Peer::new(script), "test", None).unwrap()
}

/// Every control packet the client sent, as (command, tag, rest of the tagstruct).
pub fn sent_commands(mut out: &[u8]) -> Vec<(u32, u32, Vec<u8>)> {
    let mut sent = Vec::new();
    while !out.is_empty() {
        let f = frame::read_frame(&mut out).unwrap();
        let mut r = TagReader::new(&f.payload);
        let cmd = r.read_u32().unwrap();
        let tag = r.read_u32().unwrap();
        sent.push((cmd, tag, r.remaining().to_vec()));
    }
    sent
}

fn props(pairs: &[(&str, &str)]) -> Proplist {
    let mut p = Proplist::new();
    for (k, v) in pairs {
        p.set_str(k, v);
    }
    p
}

pub fn server_info_body(w: &mut TagWriter) {
    w.put_string(Some("PulseAudio (on PipeWire 1.2.7)"))
        .put_string(Some("15.0.0"))
        .put_string(None)
        .put_string(Some("box"))
        .put_sample_spec(&SampleSpec {
            format: SampleFormat::F32Le,
            channels: 2,
            rate: 48000,
        })
        .put_string(Some("speakers"))
        .put_string(Some("mic"))
        .put_u32(0xdead_beef)
        .put_channel_map(&ChannelMap::stereo());
}

pub fn sink_body(w: &mut TagWriter, index: u32, state: u32, version: u16) {
    w.put_u32(index)
        .put_string(Some(&format!("sink{index}")))
        .put_string(Some("Speakers"))
        .put_sample_spec(&SampleSpec {
            format: SampleFormat::S16Le,
            channels: 2,
            rate: 44100,
        })
        .put_channel_map(&ChannelMap::stereo())
        .put_index(None)
        .put_cvolume(&ChannelVolume(vec![Volume::NORM, Volume(0x8000)]))
        .put_bool(index != 0)
        .put_index(Some(index * 10))
        .put_string(Some(&format!("sink{index}.monitor")))
        .put_usec(1234)
        .put_string(Some("driver.c"))
        .put_u32(0x1)
        .put_proplist(&props(&[("device.class", "sound")]))
        .put_usec(5678)
        .put_volume(Volume::NORM)
        .put_u32(state)
        .put_u32(65537)
        .put_index(Some(3))
        .put_u32(2);
    for (name, available) in [("headphones", 99), ("speaker", 2)] {
        w.put_string(Some(name))
            .put_string(Some("Port"))
            .put_u32(100)
            .put_u32(available);
        if version >= 34 {
            w.put_string(Some("jack")).put_u32(9);
        }
    }
    w.put_string(Some("speaker"))
        .put_u8(1)
        .put_format_info(&FormatInfo {
            encoding: 1,
            properties: Proplist::new(),
        });
}

pub fn sink_input_body(w: &mut TagWriter, index: u32, app: &str, pid: Option<&str>) {
    let mut p = props(&[
        ("application.name", app),
        ("application.process.binary", &app.to_lowercase()),
        ("media.name", "Video"),
    ]);
    if let Some(pid) = pid {
        p.set_str("application.process.id", pid);
    }
    w.put_u32(index)
        .put_string(Some("Playback"))
        .put_index(None)
        .put_index(Some(30))
        .put_u32(1)
        .put_sample_spec(&SampleSpec {
            format: SampleFormat::F32Le,
            channels: 2,
            rate: 48000,
        })
        .put_channel_map(&ChannelMap::stereo())
        .put_cvolume(&ChannelVolume(vec![Volume::NORM; 2]))
        .put_usec(1000)
        .put_usec(2000)
        .put_string(Some("speex-float-1"))
        .put_string(Some("protocol-native.c"))
        .put_bool(false)
        .put_proplist(&p)
        .put_bool(true)
        .put_bool(true)
        .put_bool(false)
        .put_format_info(&FormatInfo {
            encoding: 1,
            properties: Proplist::new(),
        });
}

pub fn source_body(w: &mut TagWriter, index: u32, state: u32, monitor_of: Option<u32>) {
    source_body_v(w, index, state, monitor_of, 35);
}

pub fn source_body_v(
    w: &mut TagWriter,
    index: u32,
    state: u32,
    monitor_of: Option<u32>,
    version: u16,
) {
    w.put_u32(index)
        .put_string(Some(&format!("source{index}")))
        .put_string(Some("Microphone"))
        .put_sample_spec(&SampleSpec {
            format: SampleFormat::S16Le,
            channels: 1,
            rate: 48000,
        })
        .put_channel_map(&ChannelMap::mono())
        .put_index(Some(2))
        .put_cvolume(&ChannelVolume(vec![Volume(0x8000)]))
        .put_bool(true)
        .put_index(monitor_of)
        .put_string(monitor_of.map(|_| "sink.name"))
        .put_usec(11)
        .put_string(Some("alsa"))
        .put_u32(0x22)
        .put_proplist(&props(&[("device.class", "monitor")]))
        .put_usec(22)
        .put_volume(Volume(0x9000))
        .put_u32(state)
        .put_u32(0)
        .put_index(None)
        .put_u32(1)
        .put_string(Some("mic"))
        .put_string(None)
        .put_u32(5)
        .put_u32(1);
    if version >= 34 {
        w.put_string(None).put_u32(0);
    }
    w.put_string(Some("mic")).put_u8(0);
}

pub fn source_output_body(w: &mut TagWriter, index: u32, app: &str) {
    w.put_u32(index)
        .put_string(Some("Recording"))
        .put_index(None)
        .put_index(Some(31))
        .put_u32(4)
        .put_sample_spec(&SampleSpec {
            format: SampleFormat::S16Le,
            channels: 1,
            rate: 16000,
        })
        .put_channel_map(&ChannelMap::mono())
        .put_usec(10)
        .put_usec(20)
        .put_string(None)
        .put_string(Some("protocol-native.c"))
        .put_proplist(&props(&[("application.name", app)]))
        .put_bool(false)
        .put_cvolume(&ChannelVolume(vec![Volume(0x4000)]))
        .put_bool(true)
        .put_bool(true)
        .put_bool(true)
        .put_format_info(&FormatInfo {
            encoding: 1,
            properties: Proplist::new(),
        });
}

pub fn client_body(w: &mut TagWriter, index: u32, app: &str) {
    w.put_u32(index)
        .put_string(Some(app))
        .put_index(Some(1))
        .put_string(Some("protocol-native.c"))
        .put_proplist(&props(&[("application.process.id", "77")]));
}
