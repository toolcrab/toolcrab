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
pub fn read_frame<R: Read>(r: &mut R) -> Result<Frame> {
    let mut d = [0u8; DESCRIPTOR_LEN];
    r.read_exact(&mut d)?;
    let word = |i: usize| u32::from_be_bytes([d[i * 4], d[i * 4 + 1], d[i * 4 + 2], d[i * 4 + 3]]);
    let length = word(0);
    if length > MAX_FRAME_LEN {
        return Err(protocol(format!(
            "packet of {length} bytes exceeds the limit of {MAX_FRAME_LEN}"
        )));
    }
    let mut payload = Vec::new();
    r.take(u64::from(length)).read_to_end(&mut payload)?;
    if payload.len() != length as usize {
        return Err(
            io::Error::new(io::ErrorKind::UnexpectedEof, "connection closed mid-packet").into(),
        );
    }
    Ok(Frame {
        channel: word(1),
        offset: (u64::from(word(2)) << 32) | u64::from(word(3)),
        flags: word(4),
        payload,
    })
}

/// Writes one packet in a single `write_all` and flushes.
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
