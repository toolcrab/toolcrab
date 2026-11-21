//! Packet framing: a 20-byte descriptor followed by the payload.
//!
//! The descriptor holds five big-endian `u32`s: payload length, channel, offset (high, low)
//! and flags. Control packets (tagstructs) travel on [`CONTROL_CHANNEL`]; audio data
//! ("memblocks") travels on the channel of its stream.

use std::io::{self, Read, Write};

use crate::error::{Result, protocol};

/// Size of the descriptor in bytes.
pub const DESCRIPTOR_LEN: usize = 20;
/// Channel of control packets.
pub const CONTROL_CHANNEL: u32 = u32::MAX;
/// Largest payload accepted from the server, in bytes.
pub const MAX_FRAME_LEN: u32 = 16 * 1024 * 1024;

/// One packet as read from the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// [`CONTROL_CHANNEL`] or a stream channel.
    pub channel: u32,
    /// Seek offset of a memblock (0 for control packets).
    pub offset: u64,
    /// Descriptor flags (seek mode in the low byte for memblocks).
    pub flags: u32,
    /// The payload.
    pub payload: Vec<u8>,
}

impl Frame {
    /// Whether this is a control packet.
    pub fn is_control(&self) -> bool {
        self.channel == CONTROL_CHANNEL
    }
}

/// Reads exactly one packet. A payload longer than [`MAX_FRAME_LEN`] is rejected before any
/// of it is allocated, and memory grows only with bytes actually received.
///
/// Bytes of a packet cut short by an error are lost; use a [`FrameBuffer`] on streams with a
/// read timeout or in non-blocking mode.
pub fn read_frame<R: Read>(r: &mut R) -> Result<Frame> {
    FrameBuffer::new().read_frame(r)
}

/// Reassembles packets from a stream that may stop in the middle of one.
///
/// When the stream fails (a read timeout, `WouldBlock` on a non-blocking socket), every byte
/// received so far stays here and the next [`FrameBuffer::read_frame`] resumes where it stopped.
/// It never reads past the end of the current packet.
#[derive(Debug, Clone, Default)]
pub struct FrameBuffer {
    descriptor: [u8; DESCRIPTOR_LEN],
    descriptor_len: usize,
    payload: Vec<u8>,
}

impl FrameBuffer {
    /// An empty buffer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Bytes of an incomplete packet held so far (0 between packets).
    pub fn pending(&self) -> usize {
        self.descriptor_len + self.payload.len()
    }

    /// Reads from `r` until one packet is complete and returns it.
    ///
    /// `Interrupted` is retried. Any other error from `r` is returned as [`crate::Error::Io`]
    /// with the partial packet kept; a stream that ends (reads 0 bytes) is `UnexpectedEof`.
    /// An oversized length is a [`crate::Error::Protocol`]; the stream is unusable after it.
    pub fn read_frame<R: Read>(&mut self, r: &mut R) -> Result<Frame> {
        loop {
            let n = if self.descriptor_len < DESCRIPTOR_LEN {
                let n = retry(|| r.read(&mut self.descriptor[self.descriptor_len..]))?;
                self.descriptor_len += n;
                n
            } else {
                let length = self.length();
                if length > MAX_FRAME_LEN {
                    return Err(protocol(format!(
                        "packet of {length} bytes exceeds the limit of {MAX_FRAME_LEN}"
                    )));
                }
                let have = self.payload.len();
                let missing = length as usize - have;
                if missing == 0 {
                    return Ok(self.take());
                }
                self.payload.resize(have + missing.min(READ_CHUNK), 0);
                let read = retry(|| r.read(&mut self.payload[have..]));
                self.payload.truncate(have + *read.as_ref().unwrap_or(&0));
                read?
            };
            if n == 0 {
                let msg = if self.pending() == 0 {
                    "connection closed"
                } else {
                    "connection closed mid-packet"
                };
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, msg).into());
            }
        }
    }

    fn word(&self, i: usize) -> u32 {
        let d = &self.descriptor;
        u32::from_be_bytes([d[i * 4], d[i * 4 + 1], d[i * 4 + 2], d[i * 4 + 3]])
    }

    fn length(&self) -> u32 {
        self.word(0)
    }

    fn take(&mut self) -> Frame {
        let frame = Frame {
            channel: self.word(1),
            offset: (u64::from(self.word(2)) << 32) | u64::from(self.word(3)),
            flags: self.word(4),
            payload: std::mem::take(&mut self.payload),
        };
        self.descriptor_len = 0;
        frame
    }
}

/// Bytes asked of the stream per read call while receiving a payload.
const READ_CHUNK: usize = 64 * 1024;

fn retry(mut read: impl FnMut() -> io::Result<usize>) -> io::Result<usize> {
    loop {
        match read() {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            other => return other,
        }
    }
}

/// Writes one packet in a single `write_all` and flushes.
///
/// A payload over [`MAX_FRAME_LEN`] is a [`crate::Error::Protocol`] before anything is
/// written. An [`crate::Error::Io`] (a write timeout too) may come after part of the packet
/// went out, which leaves the stream out of step; [`crate::Connection`] then refuses further
/// use with [`crate::Error::Broken`].
pub fn write_frame<W: Write>(w: &mut W, channel: u32, payload: &[u8]) -> Result<()> {
    let length = u32::try_from(payload.len())
        .ok()
        .filter(|&l| l <= MAX_FRAME_LEN)
        .ok_or_else(|| protocol(format!("packet of {} bytes is too large", payload.len())))?;
    let mut out = Vec::with_capacity(DESCRIPTOR_LEN + payload.len());
    for word in [length, channel, 0, 0, 0] {
        out.extend_from_slice(&word.to_be_bytes());
    }
    out.extend_from_slice(payload);
    w.write_all(&out)?;
    w.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;

    struct Trickle<'a>(&'a [u8]);

    impl Read for Trickle<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.0.is_empty() || buf.is_empty() {
                return Ok(0);
            }
            buf[0] = self.0[0];
            self.0 = &self.0[1..];
            Ok(1)
        }
    }

    fn descriptor(length: u32, channel: u32, hi: u32, lo: u32, flags: u32) -> Vec<u8> {
        [length, channel, hi, lo, flags]
            .iter()
            .flat_map(|w| w.to_be_bytes())
            .collect()
    }

    #[test]
    fn writes_the_literal_descriptor() {
        let mut out = Vec::new();
        write_frame(&mut out, CONTROL_CHANNEL, b"abc").unwrap();
        assert_eq!(
            out,
            [
                0, 0, 0, 3, 0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, b'a', b'b',
                b'c'
            ]
        );
    }

    #[test]
    fn reads_offset_flags_and_payload_one_byte_at_a_time() {
        let mut bytes = descriptor(4, 7, 1, 2, 0x0000_0001);
        bytes.extend_from_slice(&[9, 8, 7, 6]);
        let f = read_frame(&mut Trickle(&bytes)).unwrap();
        assert_eq!(f.channel, 7);
        assert_eq!(f.offset, (1 << 32) | 2);
        assert_eq!(f.flags, 1);
        assert_eq!(f.payload, [9, 8, 7, 6]);
        assert!(!f.is_control());
    }

    #[test]
    fn zero_length_frame_is_valid() {
        let bytes = descriptor(0, CONTROL_CHANNEL, 0, 0, 0);
        let f = read_frame(&mut &bytes[..]).unwrap();
        assert!(f.payload.is_empty());
        assert!(f.is_control());
    }

    #[test]
    fn length_cap_is_inclusive_and_over_cap_is_rejected_without_reading() {
        let over = descriptor(MAX_FRAME_LEN + 1, 0, 0, 0, 0);
        assert!(matches!(
            read_frame(&mut &over[..]),
            Err(Error::Protocol(_))
        ));
        let absurd = descriptor(u32::MAX - 1, 0, 0, 0, 0);
        assert!(matches!(
            read_frame(&mut &absurd[..]),
            Err(Error::Protocol(_))
        ));
        let mut at_cap = descriptor(MAX_FRAME_LEN, 0, 0, 0, 0);
        at_cap.resize(DESCRIPTOR_LEN + MAX_FRAME_LEN as usize, 1);
        assert_eq!(
            read_frame(&mut &at_cap[..]).unwrap().payload.len(),
            MAX_FRAME_LEN as usize
        );
    }

    #[test]
    fn truncated_descriptor_or_payload_is_eof() {
        let bytes = descriptor(10, 0, 0, 0, 0);
        for cut in [0, 1, 19] {
            let e = read_frame(&mut &bytes[..cut]).unwrap_err();
            assert!(matches!(e, Error::Io(ref io) if io.kind() == io::ErrorKind::UnexpectedEof));
        }
        let mut short = bytes.clone();
        short.extend_from_slice(&[0; 9]);
        let e = read_frame(&mut &short[..]).unwrap_err();
        assert!(matches!(e, Error::Io(ref io) if io.kind() == io::ErrorKind::UnexpectedEof));
    }

    /// Hands out `bytes` at most `chunk` at a time and fails once with `kind` at each offset in `stalls`.
    struct Stalling {
        bytes: Vec<u8>,
        pos: usize,
        chunk: usize,
        stalls: Vec<usize>,
        kind: io::ErrorKind,
    }

    impl Stalling {
        fn new(bytes: Vec<u8>, stalls: &[usize], kind: io::ErrorKind) -> Self {
            Stalling {
                bytes,
                pos: 0,
                chunk: usize::MAX,
                stalls: stalls.to_vec(),
                kind,
            }
        }
    }

    impl Read for Stalling {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if let Some(i) = self.stalls.iter().position(|&s| s == self.pos) {
                self.stalls.remove(i);
                return Err(self.kind.into());
            }
            let next_stall = self.stalls.iter().copied().filter(|&s| s > self.pos).min();
            let end = self
                .bytes
                .len()
                .min(self.pos.saturating_add(self.chunk))
                .min(next_stall.unwrap_or(usize::MAX))
                .min(self.pos + buf.len());
            let n = end - self.pos;
            buf[..n].copy_from_slice(&self.bytes[self.pos..end]);
            self.pos = end;
            Ok(n)
        }
    }

    fn two_frames() -> (Vec<u8>, usize) {
        let mut bytes = Vec::new();
        write_frame(&mut bytes, 7, &[1, 2, 3, 4, 5]).unwrap();
        let first = bytes.len();
        write_frame(&mut bytes, CONTROL_CHANNEL, &[9; 3]).unwrap();
        (bytes, first)
    }

    #[test]
    fn a_stall_at_every_byte_boundary_loses_nothing() {
        let (bytes, first) = two_frames();
        for kind in [io::ErrorKind::WouldBlock, io::ErrorKind::TimedOut] {
            for stall in 0..=bytes.len() {
                let mut r = Stalling::new(bytes.clone(), &[stall], kind);
                let mut buf = FrameBuffer::new();
                let mut got = Vec::new();
                let mut stalled_with = None;
                while got.len() < 2 {
                    match buf.read_frame(&mut r) {
                        Ok(f) => got.push(f),
                        Err(crate::Error::Io(e)) if e.kind() == kind => {
                            assert!(stalled_with.is_none(), "stall {stall}: stalled twice");
                            stalled_with = Some(buf.pending());
                        }
                        Err(e) => panic!("stall {stall}: {e:?}"),
                    }
                }
                let expected = match stall {
                    s if s == bytes.len() => None,
                    s if s < first => Some(s),
                    s => Some(s - first),
                };
                assert_eq!(stalled_with, expected, "stall {stall}");
                assert_eq!(got[0].channel, 7, "stall {stall}");
                assert_eq!(got[0].payload, [1, 2, 3, 4, 5], "stall {stall}");
                assert_eq!(got[1].channel, CONTROL_CHANNEL, "stall {stall}");
                assert_eq!(got[1].payload, [9; 3], "stall {stall}");
                assert_eq!(buf.pending(), 0);
            }
        }
    }

    #[test]
    fn stalls_at_several_points_and_one_byte_reads_resume() {
        let (bytes, _) = two_frames();
        let stalls: Vec<usize> = (0..bytes.len()).step_by(3).collect();
        let mut r = Stalling::new(bytes, &stalls, io::ErrorKind::WouldBlock);
        r.chunk = 1;
        let mut buf = FrameBuffer::new();
        let mut frames = Vec::new();
        let mut stalls_seen = 0;
        while frames.len() < 2 {
            match buf.read_frame(&mut r) {
                Ok(f) => frames.push(f),
                Err(crate::Error::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {
                    stalls_seen += 1
                }
                Err(e) => panic!("{e:?}"),
            }
        }
        assert_eq!(stalls_seen, stalls.len());
        assert_eq!(frames[0].payload, [1, 2, 3, 4, 5]);
        assert_eq!(frames[1].payload, [9; 3]);
    }

    #[test]
    fn a_payload_larger_than_one_read_chunk_resumes_across_chunks() {
        let payload: Vec<u8> = (0..READ_CHUNK + 3).map(|i| i as u8).collect();
        let mut bytes = Vec::new();
        write_frame(&mut bytes, 2, &payload).unwrap();
        let stall = DESCRIPTOR_LEN + READ_CHUNK;
        let mut r = Stalling::new(bytes, &[stall], io::ErrorKind::TimedOut);
        let mut buf = FrameBuffer::new();
        assert!(matches!(buf.read_frame(&mut r), Err(crate::Error::Io(_))));
        assert_eq!(buf.pending(), stall);
        assert_eq!(buf.read_frame(&mut r).unwrap().payload, payload);
    }

    #[test]
    fn interrupted_reads_are_retried_and_eof_mid_packet_is_reported() {
        let (bytes, first) = two_frames();
        let mut r = Stalling::new(
            bytes[..first + 4].to_vec(),
            &[0, 5, 21],
            io::ErrorKind::Interrupted,
        );
        let mut buf = FrameBuffer::new();
        assert_eq!(buf.read_frame(&mut r).unwrap().payload, [1, 2, 3, 4, 5]);
        let e = buf.read_frame(&mut r).unwrap_err();
        assert!(
            matches!(e, Error::Io(ref io) if io.kind() == io::ErrorKind::UnexpectedEof
            && io.to_string().contains("mid-packet"))
        );
        let e = FrameBuffer::new().read_frame(&mut &[][..]).unwrap_err();
        assert!(matches!(e, Error::Io(ref io) if io.to_string() == "connection closed"));
    }

    #[test]
    fn oversized_length_in_a_buffer_is_a_protocol_error() {
        let bytes = descriptor(MAX_FRAME_LEN + 1, 0, 0, 0, 0);
        let mut r = Stalling::new(bytes, &[10], io::ErrorKind::WouldBlock);
        let mut buf = FrameBuffer::new();
        assert!(matches!(buf.read_frame(&mut r), Err(Error::Io(_))));
        assert!(matches!(buf.read_frame(&mut r), Err(Error::Protocol(_))));
    }

    #[test]
    fn round_trip_through_write_and_read() {
        let mut out = Vec::new();
        write_frame(&mut out, 3, &[1; 1000]).unwrap();
        write_frame(&mut out, CONTROL_CHANNEL, &[]).unwrap();
        let mut r = &out[..];
        assert_eq!(read_frame(&mut r).unwrap().payload, vec![1; 1000]);
        assert!(read_frame(&mut r).unwrap().payload.is_empty());
        assert!(r.is_empty());
    }
}
