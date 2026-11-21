//! The typed value encoding ("tagstruct") every control packet is made of.
//!
//! Each value is one type byte followed by its big-endian payload. [`TagReader`] decodes a
//! borrowed buffer and never panics on hostile input; [`TagWriter`] encodes into a `Vec<u8>`.

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use crate::error::{Result, protocol};

const TAG_STRING: u8 = b't';
const TAG_STRING_NULL: u8 = b'N';
const TAG_U32: u8 = b'L';
const TAG_U8: u8 = b'B';
const TAG_U64: u8 = b'R';
const TAG_S64: u8 = b'r';
const TAG_SAMPLE_SPEC: u8 = b'a';
const TAG_ARBITRARY: u8 = b'x';
const TAG_TRUE: u8 = b'1';
const TAG_FALSE: u8 = b'0';
const TAG_TIMEVAL: u8 = b'T';
const TAG_USEC: u8 = b'U';
const TAG_CHANNEL_MAP: u8 = b'm';
const TAG_CVOLUME: u8 = b'v';
const TAG_PROPLIST: u8 = b'P';
const TAG_VOLUME: u8 = b'V';
const TAG_FORMAT_INFO: u8 = b'f';

/// Longest string accepted from the server, in bytes (without the terminating NUL).
pub const MAX_STRING_LEN: usize = 64 * 1024;
/// Largest single property value accepted from the server, in bytes.
pub const MAX_PROPERTY_LEN: usize = 64 * 1024;
/// Most entries accepted in one property list.
pub const MAX_PROPERTIES: usize = 1024;
/// Most channels a sample spec, channel map or volume may have.
pub const MAX_CHANNELS: u8 = 32;

/// The "no index" value the protocol uses for absent indexes.
pub const INVALID_INDEX: u32 = u32::MAX;

/// Sample encoding of a stream. Values the crate does not know are kept as `Unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SampleFormat {
    /// Unsigned 8 bit.
    U8,
    /// 8 bit a-law.
    ALaw,
    /// 8 bit mu-law.
    ULaw,
    /// Signed 16 bit, little endian.
    S16Le,
    /// Signed 16 bit, big endian.
    S16Be,
    /// 32 bit float, little endian.
    F32Le,
    /// 32 bit float, big endian.
    F32Be,
    /// Signed 32 bit, little endian.
    S32Le,
    /// Signed 32 bit, big endian.
    S32Be,
    /// Signed 24 bit packed, little endian.
    S24Le,
    /// Signed 24 bit packed, big endian.
    S24Be,
    /// Signed 24 bit in the low bits of 32, little endian.
    S24In32Le,
    /// Signed 24 bit in the low bits of 32, big endian.
    S24In32Be,
    /// A code this crate does not know (including the protocol's "invalid", 255).
    Unknown(u8),
}

impl SampleFormat {
    const KNOWN: [SampleFormat; 13] = [
        SampleFormat::U8,
        SampleFormat::ALaw,
        SampleFormat::ULaw,
        SampleFormat::S16Le,
        SampleFormat::S16Be,
        SampleFormat::F32Le,
        SampleFormat::F32Be,
        SampleFormat::S32Le,
        SampleFormat::S32Be,
        SampleFormat::S24Le,
        SampleFormat::S24Be,
        SampleFormat::S24In32Le,
        SampleFormat::S24In32Be,
    ];

    /// Decodes a wire code.
    pub fn from_code(code: u8) -> Self {
        Self::KNOWN
            .get(code as usize)
            .copied()
            .unwrap_or(SampleFormat::Unknown(code))
    }

    /// The wire code.
    pub fn code(self) -> u8 {
        match self {
            SampleFormat::Unknown(code) => code,
            known => Self::KNOWN.iter().position(|f| *f == known).unwrap_or(0) as u8,
        }
    }

    /// Bytes per sample of one channel, or `None` for an unknown format.
    pub fn sample_size(self) -> Option<u32> {
        match self {
            SampleFormat::U8 | SampleFormat::ALaw | SampleFormat::ULaw => Some(1),
            SampleFormat::S16Le | SampleFormat::S16Be => Some(2),
            SampleFormat::S24Le | SampleFormat::S24Be => Some(3),
            SampleFormat::Unknown(_) => None,
            _ => Some(4),
        }
    }
}

/// Format, channel count and rate of a stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SampleSpec {
    /// Sample encoding.
    pub format: SampleFormat,
    /// Number of interleaved channels.
    pub channels: u8,
    /// Frames per second.
    pub rate: u32,
}

impl SampleSpec {
    /// Bytes of one second of audio, or `None` for an unknown format or on overflow.
    pub fn bytes_per_second(&self) -> Option<u32> {
        self.format
            .sample_size()?
            .checked_mul(u32::from(self.channels))?
            .checked_mul(self.rate)
    }
}

/// Speaker position of each channel, as raw protocol codes (0 mono, 1 front left, 2 front right, ...).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct ChannelMap(pub Vec<u8>);

impl ChannelMap {
    /// A one-channel map.
    pub fn mono() -> Self {
        ChannelMap(vec![0])
    }

    /// A front-left / front-right map.
    pub fn stereo() -> Self {
        ChannelMap(vec![1, 2])
    }
}

/// A volume level; [`Volume::NORM`] is 100 %, values above it amplify.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Volume(pub u32);

impl Volume {
    /// Silence.
    pub const MUTED: Volume = Volume(0);
    /// 100 %, no attenuation.
    pub const NORM: Volume = Volume(0x10000);
    /// The highest volume servers accept.
    pub const MAX: Volume = Volume(u32::MAX / 2);

    /// The level in percent of [`Volume::NORM`] (linear in the protocol's cubic scale, the
    /// number volume controls show).
    pub fn percent(self) -> f64 {
        f64::from(self.0) * 100.0 / f64::from(Volume::NORM.0)
    }

    /// The volume shown as `percent` % (see [`Volume::percent`]), rounded to the nearest step.
    /// Negative and NaN give [`Volume::MUTED`]; anything above [`Volume::MAX`] gives `MAX`.
    pub fn from_percent(percent: f64) -> Volume {
        Self::from_raw_f64(percent / 100.0 * f64::from(Volume::NORM.0))
    }

    /// The amplitude factor this volume applies: `(raw / NORM)³`, so `NORM` is 1.0 and
    /// half of `NORM` is 0.125.
    pub fn to_linear(self) -> f64 {
        (f64::from(self.0) / f64::from(Volume::NORM.0)).powi(3)
    }

    /// The volume that applies the amplitude factor `gain`: `round(∛gain · NORM)`.
    /// Zero, negative and NaN give [`Volume::MUTED`]; huge gains give [`Volume::MAX`].
    pub fn from_linear(gain: f64) -> Volume {
        Self::from_raw_f64(gain.cbrt() * f64::from(Volume::NORM.0))
    }

    fn from_raw_f64(raw: f64) -> Volume {
        if raw.is_nan() || raw <= 0.0 {
            return Volume::MUTED;
        }
        Volume((raw.round().min(f64::from(Volume::MAX.0))) as u32)
    }
}

/// One volume per channel.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct ChannelVolume(pub Vec<Volume>);

impl ChannelVolume {
    /// `channels` channels at volume `v`. Servers accept 1 to [`MAX_CHANNELS`] channels, and
    /// the count should match the device's or stream's channel map.
    pub fn uniform(channels: u8, v: Volume) -> Self {
        ChannelVolume(vec![v; usize::from(channels)])
    }

    /// The loudest channel, or [`Volume::MUTED`] for no channels.
    pub fn max(&self) -> Volume {
        self.0.iter().copied().max().unwrap_or(Volume::MUTED)
    }
}

/// Key / value metadata attached to clients, streams and devices.
///
/// Values are raw bytes; text values carry a terminating NUL on the wire, which
/// [`Proplist::get_str`] strips and [`Proplist::set_str`] adds.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Proplist(pub BTreeMap<String, Vec<u8>>);

impl Proplist {
    /// `application.name`.
    pub const APPLICATION_NAME: &'static str = "application.name";
    /// `application.process.id`.
    pub const APPLICATION_PROCESS_ID: &'static str = "application.process.id";
    /// `application.process.binary`.
    pub const APPLICATION_PROCESS_BINARY: &'static str = "application.process.binary";
    /// `pipewire.sec.pid`: the peer pid PipeWire read from the client's socket.
    pub const PIPEWIRE_SEC_PID: &'static str = "pipewire.sec.pid";
    /// `application.icon_name`.
    pub const APPLICATION_ICON_NAME: &'static str = "application.icon_name";
    /// `media.name`.
    pub const MEDIA_NAME: &'static str = "media.name";

    /// An empty list.
    pub fn new() -> Self {
        Self::default()
    }

    /// The raw bytes of `key`.
    pub fn get(&self, key: &str) -> Option<&[u8]> {
        self.0.get(key).map(Vec::as_slice)
    }

    /// The text value of `key`; `None` when absent or not valid UTF-8.
    pub fn get_str(&self, key: &str) -> Option<&str> {
        let raw = self.get(key)?;
        std::str::from_utf8(raw.strip_suffix(&[0]).unwrap_or(raw)).ok()
    }

    /// Stores a text value under `key`.
    pub fn set_str(&mut self, key: &str, value: &str) {
        let mut bytes = value.as_bytes().to_vec();
        bytes.push(0);
        self.0.insert(key.to_owned(), bytes);
    }

    /// `application.name`.
    pub fn application_name(&self) -> Option<&str> {
        self.get_str(Self::APPLICATION_NAME)
    }

    /// `application.process.id`, parsed as a number.
    pub fn process_id(&self) -> Option<u32> {
        self.get_str(Self::APPLICATION_PROCESS_ID)?
            .trim()
            .parse()
            .ok()
    }

    /// `pipewire.sec.pid`, parsed as a number. Set by PipeWire (pipewire-pulse) on clients and
    /// often on their streams, also when the application did not name its process.
    pub fn security_pid(&self) -> Option<u32> {
        self.get_str(Self::PIPEWIRE_SEC_PID)?.trim().parse().ok()
    }

    /// `application.process.binary`.
    pub fn process_binary(&self) -> Option<&str> {
        self.get_str(Self::APPLICATION_PROCESS_BINARY)
    }

    /// `application.icon_name`.
    pub fn icon_name(&self) -> Option<&str> {
        self.get_str(Self::APPLICATION_ICON_NAME)
    }

    /// `media.name`.
    pub fn media_name(&self) -> Option<&str> {
        self.get_str(Self::MEDIA_NAME)
    }
}

/// Encoding of a stream's data (1 = PCM) plus its parameters.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FormatInfo {
    /// Raw encoding code; unknown codes are kept as they are.
    pub encoding: u8,
    /// Encoding parameters.
    pub properties: Proplist,
}

/// Decoder over one packet's bytes.
#[derive(Debug, Clone)]
pub struct TagReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> TagReader<'a> {
    /// Starts reading at the beginning of `buf`.
    pub fn new(buf: &'a [u8]) -> Self {
        TagReader { buf, pos: 0 }
    }

    /// Whether every byte has been consumed.
    pub fn is_empty(&self) -> bool {
        self.pos >= self.buf.len()
    }

    /// The bytes not consumed yet.
    pub fn remaining(&self) -> &'a [u8] {
        &self.buf[self.pos.min(self.buf.len())..]
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let rest = self.remaining();
        if rest.len() < n {
            return Err(protocol(format!(
                "truncated tagstruct: need {n} bytes, {} left",
                rest.len()
            )));
        }
        self.pos += n;
        Ok(&rest[..n])
    }

    fn tag(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn expect(&mut self, want: u8) -> Result<()> {
        let got = self.tag()?;
        if got == want {
            Ok(())
        } else {
            Err(protocol(format!(
                "expected tag '{}', got 0x{got:02x}",
                want as char
            )))
        }
    }

    fn raw_u32(&mut self) -> Result<u32> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn raw_u64(&mut self) -> Result<u64> {
        let b = self.take(8)?;
        let mut a = [0; 8];
        a.copy_from_slice(b);
        Ok(u64::from_be_bytes(a))
    }

    fn raw_u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn channel_count(&mut self) -> Result<u8> {
        let n = self.raw_u8()?;
        if n > MAX_CHANNELS {
            return Err(protocol(format!(
                "{n} channels exceed the maximum {MAX_CHANNELS}"
            )));
        }
        Ok(n)
    }

    /// Reads a `u32`.
    pub fn read_u32(&mut self) -> Result<u32> {
        self.expect(TAG_U32)?;
        self.raw_u32()
    }

    /// Reads a `u32` index, mapping the protocol's invalid index to `None`.
    pub fn read_index(&mut self) -> Result<Option<u32>> {
        Ok(Some(self.read_u32()?).filter(|&i| i != INVALID_INDEX))
    }

    /// Reads a `u8`.
    pub fn read_u8(&mut self) -> Result<u8> {
        self.expect(TAG_U8)?;
        self.raw_u8()
    }

    /// Reads a `u64`.
    pub fn read_u64(&mut self) -> Result<u64> {
        self.expect(TAG_U64)?;
        self.raw_u64()
    }

    /// Reads an `i64`.
    pub fn read_s64(&mut self) -> Result<i64> {
        self.expect(TAG_S64)?;
        Ok(self.raw_u64()? as i64)
    }

    /// Reads a boolean.
    pub fn read_bool(&mut self) -> Result<bool> {
        match self.tag()? {
            TAG_TRUE => Ok(true),
            TAG_FALSE => Ok(false),
            got => Err(protocol(format!("expected a boolean tag, got 0x{got:02x}"))),
        }
    }

    /// Reads a string that may be null. Invalid UTF-8 is replaced, not rejected.
    pub fn read_string(&mut self) -> Result<Option<String>> {
        match self.tag()? {
            TAG_STRING_NULL => Ok(None),
            TAG_STRING => {
                let rest = self.remaining();
                let window = &rest[..rest.len().min(MAX_STRING_LEN + 1)];
                let Some(len) = window.iter().position(|&b| b == 0) else {
                    return Err(if rest.len() > MAX_STRING_LEN {
                        protocol(format!("string longer than {MAX_STRING_LEN} bytes"))
                    } else {
                        protocol("unterminated string")
                    });
                };
                let bytes = self.take(len + 1)?;
                Ok(Some(String::from_utf8_lossy(&bytes[..len]).into_owned()))
            }
            got => Err(protocol(format!("expected a string tag, got 0x{got:02x}"))),
        }
    }

    /// Reads a string, mapping null to an empty string.
    pub fn read_string_or_empty(&mut self) -> Result<String> {
        Ok(self.read_string()?.unwrap_or_default())
    }

    /// Reads a length-prefixed byte blob.
    pub fn read_arbitrary(&mut self) -> Result<&'a [u8]> {
        self.expect(TAG_ARBITRARY)?;
        let len = self.raw_u32()? as usize;
        self.take(len)
    }

    /// Reads a sample spec.
    pub fn read_sample_spec(&mut self) -> Result<SampleSpec> {
        self.expect(TAG_SAMPLE_SPEC)?;
        let format = SampleFormat::from_code(self.raw_u8()?);
        let channels = self.channel_count()?;
        let rate = self.raw_u32()?;
        Ok(SampleSpec {
            format,
            channels,
            rate,
        })
    }

    /// Reads a channel map.
    pub fn read_channel_map(&mut self) -> Result<ChannelMap> {
        self.expect(TAG_CHANNEL_MAP)?;
        let n = self.channel_count()?;
        Ok(ChannelMap(self.take(n as usize)?.to_vec()))
    }

    /// Reads per-channel volumes.
    pub fn read_cvolume(&mut self) -> Result<ChannelVolume> {
        self.expect(TAG_CVOLUME)?;
        let n = self.channel_count()?;
        (0..n)
            .map(|_| self.raw_u32().map(Volume))
            .collect::<Result<_>>()
            .map(ChannelVolume)
    }

    /// Reads a single volume.
    pub fn read_volume(&mut self) -> Result<Volume> {
        self.expect(TAG_VOLUME)?;
        self.raw_u32().map(Volume)
    }

    /// Reads a duration in microseconds.
    pub fn read_usec(&mut self) -> Result<u64> {
        self.expect(TAG_USEC)?;
        self.raw_u64()
    }

    /// Reads a wall-clock time stamp.
    pub fn read_timeval(&mut self) -> Result<SystemTime> {
        self.expect(TAG_TIMEVAL)?;
        let secs = self.raw_u32()?;
        let usecs = self.raw_u32()?;
        SystemTime::UNIX_EPOCH
            .checked_add(Duration::from_secs(secs.into()) + Duration::from_micros(usecs.into()))
            .ok_or_else(|| protocol("time stamp out of range"))
    }

    /// Reads a property list.
    pub fn read_proplist(&mut self) -> Result<Proplist> {
        self.expect(TAG_PROPLIST)?;
        let mut list = Proplist::new();
        loop {
            let Some(key) = self.read_string()? else {
                return Ok(list);
            };
            if list.0.len() >= MAX_PROPERTIES {
                return Err(protocol(format!("more than {MAX_PROPERTIES} properties")));
            }
            let len = self.read_u32()? as usize;
            if len > MAX_PROPERTY_LEN {
                return Err(protocol(format!("property {key:?} has {len} bytes")));
            }
            let value = self.read_arbitrary()?;
            if value.len() != len {
                return Err(protocol(format!("property {key:?} length mismatch")));
            }
            list.0.insert(key, value.to_vec());
        }
    }

    /// Reads a format info.
    pub fn read_format_info(&mut self) -> Result<FormatInfo> {
        self.expect(TAG_FORMAT_INFO)?;
        let encoding = self.read_u8()?;
        let properties = self.read_proplist()?;
        Ok(FormatInfo {
            encoding,
            properties,
        })
    }
}

/// Encoder that appends values to a byte buffer.
#[derive(Debug, Clone, Default)]
pub struct TagWriter {
    buf: Vec<u8>,
}

impl TagWriter {
    /// An empty buffer.
    pub fn new() -> Self {
        Self::default()
    }

    /// The encoded bytes.
    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    /// Writes a `u32`.
    pub fn put_u32(&mut self, v: u32) -> &mut Self {
        self.buf.push(TAG_U32);
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }

    /// Writes an optional index, `None` as the protocol's invalid index.
    pub fn put_index(&mut self, v: Option<u32>) -> &mut Self {
        self.put_u32(v.unwrap_or(INVALID_INDEX))
    }

    /// Writes a `u8`.
    pub fn put_u8(&mut self, v: u8) -> &mut Self {
        self.buf.extend_from_slice(&[TAG_U8, v]);
        self
    }

    /// Writes a `u64`.
    pub fn put_u64(&mut self, v: u64) -> &mut Self {
        self.buf.push(TAG_U64);
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }

    /// Writes an `i64`.
    pub fn put_s64(&mut self, v: i64) -> &mut Self {
        self.buf.push(TAG_S64);
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }

    /// Writes a boolean.
    pub fn put_bool(&mut self, v: bool) -> &mut Self {
        self.buf.push(if v { TAG_TRUE } else { TAG_FALSE });
        self
    }

    /// Writes a string, `None` as the null string. An interior NUL ends the string early.
    pub fn put_string(&mut self, v: Option<&str>) -> &mut Self {
        match v {
            None => self.buf.push(TAG_STRING_NULL),
            Some(s) => {
                let s = s.as_bytes();
                let s = &s[..s.iter().position(|&b| b == 0).unwrap_or(s.len())];
                self.buf.push(TAG_STRING);
                self.buf.extend_from_slice(s);
                self.buf.push(0);
            }
        }
        self
    }

    /// Writes a length-prefixed byte blob.
    pub fn put_arbitrary(&mut self, v: &[u8]) -> &mut Self {
        self.buf.push(TAG_ARBITRARY);
        self.buf.extend_from_slice(&(v.len() as u32).to_be_bytes());
        self.buf.extend_from_slice(v);
        self
    }

    /// Writes a sample spec.
    pub fn put_sample_spec(&mut self, v: &SampleSpec) -> &mut Self {
        self.buf
            .extend_from_slice(&[TAG_SAMPLE_SPEC, v.format.code(), v.channels]);
        self.buf.extend_from_slice(&v.rate.to_be_bytes());
        self
    }

    /// Writes a channel map (at most [`MAX_CHANNELS`] positions are sent).
    pub fn put_channel_map(&mut self, v: &ChannelMap) -> &mut Self {
        let positions = &v.0[..v.0.len().min(MAX_CHANNELS as usize)];
        self.buf
            .extend_from_slice(&[TAG_CHANNEL_MAP, positions.len() as u8]);
        self.buf.extend_from_slice(positions);
        self
    }

    /// Writes per-channel volumes (at most [`MAX_CHANNELS`] are sent).
    pub fn put_cvolume(&mut self, v: &ChannelVolume) -> &mut Self {
        let volumes = &v.0[..v.0.len().min(MAX_CHANNELS as usize)];
        self.buf
            .extend_from_slice(&[TAG_CVOLUME, volumes.len() as u8]);
        for vol in volumes {
            self.buf.extend_from_slice(&vol.0.to_be_bytes());
        }
        self
    }

    /// Writes a single volume.
    pub fn put_volume(&mut self, v: Volume) -> &mut Self {
        self.buf.push(TAG_VOLUME);
        self.buf.extend_from_slice(&v.0.to_be_bytes());
        self
    }

    /// Writes a duration in microseconds.
    pub fn put_usec(&mut self, v: u64) -> &mut Self {
        self.buf.push(TAG_USEC);
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }

    /// Writes a wall-clock time stamp (seconds saturate at `u32::MAX`; times before the epoch become 0).
    pub fn put_timeval(&mut self, v: SystemTime) -> &mut Self {
        let d = v.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
        let secs = u32::try_from(d.as_secs()).unwrap_or(u32::MAX);
        self.buf.push(TAG_TIMEVAL);
        self.buf.extend_from_slice(&secs.to_be_bytes());
        self.buf.extend_from_slice(&d.subsec_micros().to_be_bytes());
        self
    }

    /// Writes a property list.
    pub fn put_proplist(&mut self, v: &Proplist) -> &mut Self {
        self.buf.push(TAG_PROPLIST);
        for (key, value) in &v.0 {
            self.put_string(Some(key))
                .put_u32(value.len() as u32)
                .put_arbitrary(value);
        }
        self.put_string(None)
    }

    /// Writes a format info.
    pub fn put_format_info(&mut self, v: &FormatInfo) -> &mut Self {
        self.buf.push(TAG_FORMAT_INFO);
        self.put_u8(v.encoding).put_proplist(&v.properties)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(f: impl FnOnce(&mut TagWriter)) -> Vec<u8> {
        let mut w = TagWriter::new();
        f(&mut w);
        w.into_bytes()
    }

    fn props(pairs: &[(&str, &str)]) -> Proplist {
        let mut p = Proplist::new();
        for (k, v) in pairs {
            p.set_str(k, v);
        }
        p
    }

    #[test]
    fn integers_round_trip_at_boundaries() {
        for v in [0, 1, 0x7fff_ffff, u32::MAX] {
            let b = bytes(|w| {
                w.put_u32(v);
            });
            assert_eq!(TagReader::new(&b).read_u32().unwrap(), v);
        }
        for v in [0, 0x80, u8::MAX] {
            let b = bytes(|w| {
                w.put_u8(v);
            });
            assert_eq!(TagReader::new(&b).read_u8().unwrap(), v);
        }
        for v in [0, 1 << 40, u64::MAX] {
            let b = bytes(|w| {
                w.put_u64(v).put_usec(v);
            });
            let mut r = TagReader::new(&b);
            assert_eq!(r.read_u64().unwrap(), v);
            assert_eq!(r.read_usec().unwrap(), v);
            assert!(r.is_empty());
        }
        for v in [i64::MIN, -1, 0, i64::MAX] {
            let b = bytes(|w| {
                w.put_s64(v);
            });
            assert_eq!(TagReader::new(&b).read_s64().unwrap(), v);
        }
    }

    #[test]
    fn literal_encodings_match_the_wire() {
        assert_eq!(
            bytes(|w| {
                w.put_u32(0x0102_0304);
            }),
            [b'L', 1, 2, 3, 4]
        );
        assert_eq!(
            bytes(|w| {
                w.put_string(Some("ab"))
                    .put_string(None)
                    .put_bool(true)
                    .put_bool(false);
            }),
            [b't', b'a', b'b', 0, b'N', b'1', b'0']
        );
        let spec = SampleSpec {
            format: SampleFormat::S16Le,
            channels: 2,
            rate: 44100,
        };
        assert_eq!(
            bytes(|w| {
                w.put_sample_spec(&spec);
            }),
            [b'a', 3, 2, 0, 0, 0xac, 0x44]
        );
        assert_eq!(
            bytes(|w| {
                w.put_proplist(&props(&[("k", "v")]));
            }),
            [
                b'P', b't', b'k', 0, b'L', 0, 0, 0, 2, b'x', 0, 0, 0, 2, b'v', 0, b'N'
            ]
        );
    }

    #[test]
    fn index_maps_invalid_to_none() {
        let b = bytes(|w| {
            w.put_index(None)
                .put_index(Some(0))
                .put_index(Some(u32::MAX - 1));
        });
        let mut r = TagReader::new(&b);
        assert_eq!(r.read_index().unwrap(), None);
        assert_eq!(r.read_index().unwrap(), Some(0));
        assert_eq!(r.read_index().unwrap(), Some(u32::MAX - 1));
    }

    #[test]
    fn strings_round_trip_including_empty_null_and_non_utf8() {
        let b = bytes(|w| {
            w.put_string(Some(""))
                .put_string(None)
                .put_string(Some("Größe ♪"));
        });
        let mut r = TagReader::new(&b);
        assert_eq!(r.read_string().unwrap().as_deref(), Some(""));
        assert_eq!(r.read_string().unwrap(), None);
        assert_eq!(r.read_string_or_empty().unwrap(), "Größe ♪");

        let raw = [b't', 0xff, b'a', 0];
        assert_eq!(
            TagReader::new(&raw).read_string().unwrap().unwrap(),
            "\u{fffd}a"
        );
    }

    #[test]
    fn writer_cuts_strings_at_an_interior_nul() {
        let b = bytes(|w| {
            w.put_string(Some("a\0b"));
        });
        assert_eq!(b, [b't', b'a', 0]);
    }

    #[test]
    fn string_length_cap_is_exact() {
        let at_cap = "x".repeat(MAX_STRING_LEN);
        let b = bytes(|w| {
            w.put_string(Some(&at_cap));
        });
        assert_eq!(
            TagReader::new(&b).read_string().unwrap().unwrap().len(),
            MAX_STRING_LEN
        );

        let over = "x".repeat(MAX_STRING_LEN + 1);
        let b = bytes(|w| {
            w.put_string(Some(&over));
        });
        let err = TagReader::new(&b).read_string().unwrap_err().to_string();
        assert!(err.contains("longer than"), "{err}");
    }

    #[test]
    fn unterminated_string_is_an_error() {
        assert!(TagReader::new(b"tabc").read_string().is_err());
        assert!(TagReader::new(b"t").read_string().is_err());
    }

    #[test]
    fn arbitrary_round_trips_and_rejects_short_payload() {
        for blob in [&[][..], &[0u8; 1][..], &[7u8; 256][..]] {
            let b = bytes(|w| {
                w.put_arbitrary(blob);
            });
            assert_eq!(TagReader::new(&b).read_arbitrary().unwrap(), blob);
        }
        let lying = [b'x', 0, 0, 0, 10, 1, 2, 3];
        assert!(TagReader::new(&lying).read_arbitrary().is_err());
        let huge = [b'x', 0xff, 0xff, 0xff, 0xff];
        assert!(TagReader::new(&huge).read_arbitrary().is_err());
    }

    #[test]
    fn audio_types_round_trip() {
        let spec = SampleSpec {
            format: SampleFormat::F32Le,
            channels: MAX_CHANNELS,
            rate: 192_000,
        };
        let map = ChannelMap((0..MAX_CHANNELS).collect());
        let vol = ChannelVolume(vec![Volume::MUTED, Volume::NORM, Volume(u32::MAX)]);
        let fmt = FormatInfo {
            encoding: 1,
            properties: props(&[("format.rate", "48000")]),
        };
        let b = bytes(|w| {
            w.put_sample_spec(&spec)
                .put_channel_map(&map)
                .put_cvolume(&vol)
                .put_cvolume(&ChannelVolume::default())
                .put_volume(Volume::NORM)
                .put_format_info(&fmt);
        });
        let mut r = TagReader::new(&b);
        assert_eq!(r.read_sample_spec().unwrap(), spec);
        assert_eq!(r.read_channel_map().unwrap(), map);
        assert_eq!(r.read_cvolume().unwrap(), vol);
        assert_eq!(r.read_cvolume().unwrap(), ChannelVolume::default());
        assert_eq!(r.read_volume().unwrap(), Volume::NORM);
        assert_eq!(r.read_format_info().unwrap(), fmt);
        assert!(r.is_empty());
    }

    #[test]
    fn too_many_channels_is_an_error() {
        let n = MAX_CHANNELS + 1;
        assert!(
            TagReader::new(&[b'a', 3, n, 0, 0, 0, 1])
                .read_sample_spec()
                .is_err()
        );
        let mut map = vec![b'm', n];
        map.extend(0..n);
        assert!(TagReader::new(&map).read_channel_map().is_err());
        assert!(TagReader::new(&[b'v', n]).read_cvolume().is_err());
    }

    #[test]
    fn unknown_sample_format_is_kept_not_rejected() {
        let mut r = TagReader::new(&[b'a', 0xff, 1, 0, 0, 0x7d, 0]);
        let spec = r.read_sample_spec().unwrap();
        assert_eq!(spec.format, SampleFormat::Unknown(0xff));
        assert_eq!(spec.bytes_per_second(), None);
        for code in 0..=13u8 {
            assert_eq!(SampleFormat::from_code(code).code(), code);
        }
        assert_eq!(SampleFormat::from_code(13), SampleFormat::Unknown(13));
    }

    #[test]
    fn bytes_per_second_covers_sizes_and_overflow() {
        let spec = |format, channels, rate| SampleSpec {
            format,
            channels,
            rate,
        };
        assert_eq!(
            spec(SampleFormat::S16Le, 1, 32000).bytes_per_second(),
            Some(64000)
        );
        assert_eq!(
            spec(SampleFormat::S24Le, 2, 48000).bytes_per_second(),
            Some(288_000)
        );
        assert_eq!(
            spec(SampleFormat::U8, 1, 8000).bytes_per_second(),
            Some(8000)
        );
        assert_eq!(
            spec(SampleFormat::F32Le, 32, u32::MAX).bytes_per_second(),
            None
        );
    }

    #[test]
    fn timeval_round_trips_with_microseconds() {
        let t = SystemTime::UNIX_EPOCH + Duration::from_micros(1_700_000_000_123_456);
        let b = bytes(|w| {
            w.put_timeval(t);
        });
        assert_eq!(TagReader::new(&b).read_timeval().unwrap(), t);
        let b = bytes(|w| {
            w.put_timeval(SystemTime::UNIX_EPOCH);
        });
        assert_eq!(
            TagReader::new(&b).read_timeval().unwrap(),
            SystemTime::UNIX_EPOCH
        );
    }

    #[test]
    fn proplist_round_trips_and_typed_getters_work() {
        let p = props(&[
            ("application.name", "Firefox"),
            ("application.process.id", "4242"),
            ("application.process.binary", "firefox"),
            ("application.icon_name", "firefox"),
            ("media.name", "Video"),
            ("pipewire.sec.pid", " 977 "),
        ]);
        let b = bytes(|w| {
            w.put_proplist(&p).put_proplist(&Proplist::new());
        });
        let mut r = TagReader::new(&b);
        let got = r.read_proplist().unwrap();
        assert_eq!(got, p);
        assert_eq!(got.application_name(), Some("Firefox"));
        assert_eq!(got.process_id(), Some(4242));
        assert_eq!(got.process_binary(), Some("firefox"));
        assert_eq!(got.icon_name(), Some("firefox"));
        assert_eq!(got.media_name(), Some("Video"));
        assert_eq!(got.security_pid(), Some(977));
        assert_eq!(r.read_proplist().unwrap(), Proplist::new());
    }

    #[test]
    fn proplist_getters_tolerate_odd_values() {
        let mut p = Proplist::new();
        p.0.insert("application.name".into(), b"no-nul".to_vec());
        p.0.insert("application.process.id".into(), b"abc\0".to_vec());
        p.0.insert("media.name".into(), vec![0xff, 0]);
        assert_eq!(p.application_name(), Some("no-nul"));
        assert_eq!(p.process_id(), None);
        assert_eq!(p.security_pid(), None, "absent");
        p.set_str("pipewire.sec.pid", "-3");
        assert_eq!(p.security_pid(), None, "negative");
        p.set_str("pipewire.sec.pid", "4294967296");
        assert_eq!(p.security_pid(), None, "out of range");
        assert_eq!(p.media_name(), None);
        assert_eq!(p.icon_name(), None);
    }

    #[test]
    fn proplist_rejects_oversize_and_inconsistent_values() {
        let mut big = Proplist::new();
        big.0.insert("k".into(), vec![1; MAX_PROPERTY_LEN + 1]);
        let b = bytes(|w| {
            w.put_proplist(&big);
        });
        assert!(TagReader::new(&b).read_proplist().is_err());

        let mut at_cap = Proplist::new();
        at_cap.0.insert("k".into(), vec![1; MAX_PROPERTY_LEN]);
        let b = bytes(|w| {
            w.put_proplist(&at_cap);
        });
        assert_eq!(TagReader::new(&b).read_proplist().unwrap(), at_cap);

        let mismatch = bytes(|w| {
            w.put_u32(0);
        });
        let mut b = vec![b'P'];
        b.extend(bytes(|w| {
            w.put_string(Some("k"))
                .put_u32(3)
                .put_arbitrary(b"ab")
                .put_string(None);
        }));
        assert!(TagReader::new(&b).read_proplist().is_err());
        assert!(TagReader::new(&mismatch).read_proplist().is_err());
    }

    #[test]
    fn proplist_entry_count_is_capped() {
        let mut p = Proplist::new();
        for i in 0..=MAX_PROPERTIES {
            p.set_str(&format!("k{i}"), "");
        }
        let b = bytes(|w| {
            w.put_proplist(&p);
        });
        assert!(TagReader::new(&b).read_proplist().is_err());
        p.0.pop_first();
        let b = bytes(|w| {
            w.put_proplist(&p);
        });
        assert_eq!(
            TagReader::new(&b).read_proplist().unwrap().0.len(),
            MAX_PROPERTIES
        );
    }

    #[test]
    fn unterminated_proplist_is_an_error() {
        let mut b = bytes(|w| {
            w.put_proplist(&props(&[("a", "b")]));
        });
        b.pop();
        assert!(TagReader::new(&b).read_proplist().is_err());
    }

    #[test]
    fn wrong_tag_is_an_error_for_every_reader() {
        let b = [b'Z'; 16];
        let checks: [fn(&mut TagReader) -> bool; 15] = [
            |r| r.read_u32().is_err(),
            |r| r.read_u8().is_err(),
            |r| r.read_u64().is_err(),
            |r| r.read_s64().is_err(),
            |r| r.read_bool().is_err(),
            |r| r.read_string().is_err(),
            |r| r.read_arbitrary().is_err(),
            |r| r.read_sample_spec().is_err(),
            |r| r.read_channel_map().is_err(),
            |r| r.read_cvolume().is_err(),
            |r| r.read_volume().is_err(),
            |r| r.read_usec().is_err(),
            |r| r.read_timeval().is_err(),
            |r| r.read_proplist().is_err(),
            |r| r.read_format_info().is_err(),
        ];
        for check in checks {
            assert!(check(&mut TagReader::new(&b)));
        }
    }

    #[test]
    fn every_truncation_of_a_full_struct_errors_without_panicking() {
        let full = bytes(|w| {
            w.put_u32(1)
                .put_u8(2)
                .put_u64(3)
                .put_s64(-4)
                .put_bool(true)
                .put_string(Some("five"))
                .put_arbitrary(b"six")
                .put_sample_spec(&SampleSpec {
                    format: SampleFormat::S16Le,
                    channels: 2,
                    rate: 48000,
                })
                .put_channel_map(&ChannelMap::stereo())
                .put_cvolume(&ChannelVolume(vec![Volume::NORM; 2]))
                .put_volume(Volume::NORM)
                .put_usec(7)
                .put_timeval(SystemTime::UNIX_EPOCH)
                .put_proplist(&props(&[("a", "b")]))
                .put_format_info(&FormatInfo::default());
        });
        let read_all = |b: &[u8]| -> Result<()> {
            let mut r = TagReader::new(b);
            r.read_u32()?;
            r.read_u8()?;
            r.read_u64()?;
            r.read_s64()?;
            r.read_bool()?;
            r.read_string()?;
            r.read_arbitrary()?;
            r.read_sample_spec()?;
            r.read_channel_map()?;
            r.read_cvolume()?;
            r.read_volume()?;
            r.read_usec()?;
            r.read_timeval()?;
            r.read_proplist()?;
            r.read_format_info()?;
            Ok(())
        };
        read_all(&full).unwrap();
        for cut in 0..full.len() {
            assert!(read_all(&full[..cut]).is_err(), "cut at {cut} parsed");
        }
    }

    #[test]
    fn linear_gain_uses_the_cubic_mapping() {
        assert_eq!(Volume::from_linear(1.0), Volume::NORM);
        assert_eq!(Volume::from_linear(0.125), Volume(0x8000));
        assert_eq!(Volume::from_linear(8.0), Volume(0x20000));
        assert_eq!(Volume::from_linear(0.0), Volume::MUTED);
        assert_eq!(Volume::from_linear(-0.5), Volume::MUTED);
        assert_eq!(Volume::from_linear(f64::NAN), Volume::MUTED);
        assert_eq!(Volume::from_linear(f64::INFINITY), Volume::MAX);
        assert_eq!(Volume::from_linear(1e300), Volume::MAX);
        // ∛(1e-16) · 65536 ≈ 0.30 rounds to silence, ∛(1e-15) · 65536 ≈ 0.66 to one step.
        assert_eq!(Volume::from_linear(1e-16), Volume::MUTED);
        assert_eq!(Volume::from_linear(1e-15), Volume(1));
        assert_eq!(Volume::from_linear(1e-13), Volume(3));
        assert_eq!(Volume::NORM.to_linear(), 1.0);
        assert_eq!(Volume(0x8000).to_linear(), 0.125);
        assert_eq!(Volume::MUTED.to_linear(), 0.0);
        assert!(Volume::MAX.to_linear() > 3e13);
        assert!(Volume(1).to_linear() > 0.0);
    }

    #[test]
    fn percent_round_trips_and_clamps() {
        assert_eq!(Volume::from_percent(100.0), Volume::NORM);
        assert_eq!(Volume::from_percent(50.0), Volume(0x8000));
        assert_eq!(Volume::from_percent(150.0), Volume(0x18000));
        assert_eq!(Volume::from_percent(0.0), Volume::MUTED);
        assert_eq!(Volume::from_percent(-1.0), Volume::MUTED);
        assert_eq!(Volume::from_percent(f64::NAN), Volume::MUTED);
        assert_eq!(Volume::from_percent(f64::MAX), Volume::MAX);
        assert_eq!(Volume::from_percent(0.0008), Volume(1));
        assert_eq!(Volume::from_percent(0.0007), Volume::MUTED);
        for raw in [
            0,
            1,
            2,
            655,
            0x8000,
            0xffff,
            0x10000,
            0x10001,
            Volume::MAX.0,
        ] {
            let v = Volume(raw);
            assert_eq!(Volume::from_percent(v.percent()), v, "raw {raw}");
            assert_eq!(Volume::from_linear(v.to_linear()), v, "raw {raw}");
        }
    }

    #[test]
    fn conversions_are_monotonic() {
        let mut last = Volume::MUTED;
        for step in 0..=3000 {
            let gain = f64::from(step) / 1000.0;
            let v = Volume::from_linear(gain);
            assert!(v >= last, "gain {gain}");
            assert!(v.to_linear() <= Volume(v.0 + 1).to_linear());
            last = v;
        }
        let mut last = Volume::MUTED;
        for step in 0..=1530 {
            let v = Volume::from_percent(f64::from(step) / 10.0);
            assert!(v >= last);
            last = v;
        }
    }

    #[test]
    fn uniform_volume_has_the_requested_channels() {
        assert_eq!(
            ChannelVolume::uniform(0, Volume::NORM),
            ChannelVolume(vec![])
        );
        assert_eq!(
            ChannelVolume::uniform(2, Volume(7)),
            ChannelVolume(vec![Volume(7); 2])
        );
        assert_eq!(
            ChannelVolume::uniform(MAX_CHANNELS, Volume::NORM).0.len(),
            32
        );
        assert_eq!(ChannelVolume::uniform(255, Volume::NORM).0.len(), 255);
    }
}
