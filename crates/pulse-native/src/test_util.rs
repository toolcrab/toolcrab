//! A scripted in-memory server and packet builders for the unit tests.

use std::io::{self, Cursor, Read, Write};

use crate::connection::{Connection, command};
use crate::frame::{self, CONTROL_CHANNEL};
use crate::tagstruct::{
    ChannelMap, ChannelVolume, FormatInfo, Proplist, SampleFormat, SampleSpec, TagReader,
    TagWriter, Volume,
};

/// Replays `input` to the client and records everything the client writes.
#[derive(Debug)]
pub struct Peer {
    input: Cursor<Vec<u8>>,
    pub output: Vec<u8>,
}

impl Peer {
    pub fn new(input: Vec<u8>) -> Self {
        Peer {
            input: Cursor::new(input),
            output: Vec::new(),
        }
    }
}

impl Read for Peer {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.input.read(buf)
    }
}

impl Write for Peer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.output.extend_from_slice(buf);
        Ok(buf.len())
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
