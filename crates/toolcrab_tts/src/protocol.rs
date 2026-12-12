//! The client side of the `toolcrab-tts` protocol: the request line and the frame decoder. The
//! contract lives in the crate docs of `toolcrab_tts_helper` (`Request`, `Frame::read`); this is
//! a copy because depending on that crate would link its ggml into the app.

use std::io::{self, Read};
use std::path::Path;

use serde::Serialize;

use crate::engine::{Error, Result, SAMPLE_RATE, Unit};
use crate::tier::T_SHIFT;

/// Bytes in a frame header: kind `u8`, id `u64` LE, payload length `u32` LE.
const HEADER_LEN: usize = 13;
const KIND_START: u8 = 1;
const KIND_AUDIO: u8 = 2;
const KIND_END: u8 = 3;
const KIND_READY: u8 = 4;
/// Longest `Audio` payload: one second of s16 samples, the helper's own cap.
const MAX_AUDIO_BYTES: usize = 2 * SAMPLE_RATE as usize;
/// Longest `End` payload (the status byte and an error message): the client's own cap; the helper
/// sends short messages.
const MAX_END_BYTES: usize = 64 * 1024;

#[derive(Serialize)]
struct Request<'a> {
    id: u64,
    text: &'a str,
    voice: &'a Path,
    voice_text: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration: Option<f64>,
    steps: u32,
    t_shift: f32,
    seed: u64,
}

/// The request line for `unit` with `id`, newline included; every unit with [`T_SHIFT`].
pub(crate) fn request_line(id: u64, unit: &Unit) -> Result<Vec<u8>> {
    let request = Request {
        id,
        text: &unit.text,
        voice: &unit.voice.path,
        voice_text: &unit.voice.text,
        duration: unit.duration,
        steps: unit.steps,
        t_shift: T_SHIFT,
        seed: unit.seed,
    };
    let mut line = serde_json::to_vec(&request)
        .map_err(|e| Error::BadRequest(format!("cannot encode the unit: {e}")))?;
    line.push(b'\n');
    Ok(line)
}

/// One frame of the helper's stdout.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Frame {
    /// The model is loaded; sent once, before any reply.
    Ready,
    Start {
        id: u64,
    },
    Audio {
        id: u64,
        pcm: Vec<i16>,
    },
    End {
        id: u64,
        result: std::result::Result<(), String>,
    },
}

impl Frame {
    /// Reads one frame. `None` on EOF before the first header byte; EOF inside the header or the
    /// payload is an `UnexpectedEof` error, a malformed or over-long frame an `InvalidData` error
    /// (checked before the payload is read).
    pub(crate) fn read(r: &mut impl Read) -> io::Result<Option<Frame>> {
        let mut header = [0u8; HEADER_LEN];
        let mut filled = 0;
        while filled < HEADER_LEN {
            match r.read(&mut header[filled..]) {
                Ok(0) if filled == 0 => return Ok(None),
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "EOF inside a frame header",
                    ));
                }
                Ok(n) => filled += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        let id = u64::from_le_bytes(header[1..9].try_into().unwrap());
        let len = u32::from_le_bytes(header[9..13].try_into().unwrap()) as usize;
        let bad = |what: &str| io::Error::new(io::ErrorKind::InvalidData, what.to_string());
        let max = match header[0] {
            KIND_START | KIND_READY => 0,
            KIND_AUDIO => MAX_AUDIO_BYTES,
            KIND_END => MAX_END_BYTES,
            _ => return Err(bad("bad frame kind")),
        };
        if len > max {
            return Err(bad("frame too long"));
        }
        let mut payload = vec![0u8; len];
        r.read_exact(&mut payload)?;
        let frame = match header[0] {
            KIND_READY if id == 0 => Frame::Ready,
            KIND_START => Frame::Start { id },
            KIND_AUDIO if len.is_multiple_of(2) => Frame::Audio {
                id,
                pcm: payload
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| i16::from_le_bytes(*b))
                    .collect(),
            },
            KIND_END => match payload.split_first() {
                Some((0, [])) => Frame::End { id, result: Ok(()) },
                Some((1, message)) => Frame::End {
                    id,
                    result: Err(String::from_utf8_lossy(message).into_owned()),
                },
                _ => return Err(bad("bad end frame")),
            },
            _ => return Err(bad("bad frame")),
        };
        Ok(Some(frame))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Voice;

    fn unit() -> Unit {
        Unit::new(
            "Привіт.",
            Voice {
                path: "/v/uk.rvq".into(),
                text: "Ref \"q\".".into(),
            },
        )
    }

    fn decoded(line: &[u8]) -> serde_json::Map<String, serde_json::Value> {
        assert_eq!(line.last(), Some(&b'\n'));
        assert_eq!(line.iter().filter(|&&b| b == b'\n').count(), 1);
        serde_json::from_slice(line).unwrap()
    }

    #[test]
    fn the_request_has_the_helpers_fields_and_omits_no_duration() {
        let line = decoded(&request_line(7, &unit()).unwrap());
        let mut keys: Vec<&str> = line.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "id",
                "seed",
                "steps",
                "t_shift",
                "text",
                "voice",
                "voice_text"
            ]
        );
        assert_eq!(line["id"], 7);
        assert_eq!(line["text"], "Привіт.");
        assert_eq!(line["voice"], "/v/uk.rvq");
        assert_eq!(line["voice_text"], "Ref \"q\".");
        assert_eq!(line["steps"], 32);
        assert_eq!(line["t_shift"].to_string(), "0.03", "the shortest decimal");
        assert_eq!(line["seed"], 42);

        let timed = Unit {
            duration: Some(2.5),
            steps: 16,
            seed: 3,
            ..unit()
        };
        let line = decoded(&request_line(8, &timed).unwrap());
        assert_eq!(line["duration"], 2.5);
        assert_eq!(
            (line["steps"].as_u64(), line["seed"].as_u64()),
            (Some(16), Some(3))
        );
    }

    #[test]
    fn a_unit_of_the_gpu_tier_asks_for_16_steps_and_t_shift_0_03() {
        let tier = crate::tier(true, Some(16 << 30)).unwrap();
        let unit = Unit {
            steps: tier.steps,
            ..unit()
        };
        let line = decoded(&request_line(1, &unit).unwrap());
        assert_eq!(line["steps"], 16);
        assert_eq!(line["t_shift"].as_f64().map(|t| t as f32), Some(0.03));
    }

    #[cfg(unix)]
    #[test]
    fn a_path_that_is_not_utf8_is_a_bad_request() {
        use std::os::unix::ffi::OsStrExt;
        let mut unit = unit();
        unit.voice.path = std::ffi::OsStr::from_bytes(b"/v/\xff.rvq").into();
        assert!(matches!(request_line(1, &unit), Err(Error::BadRequest(_))));
    }

    fn frame(kind: u8, id: u64, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![kind];
        out.extend(id.to_le_bytes());
        out.extend((payload.len() as u32).to_le_bytes());
        out.extend(payload);
        out
    }

    #[test]
    fn frames_decode_in_order_to_a_clean_eof() {
        let bytes = [
            frame(KIND_READY, 0, &[]),
            frame(KIND_START, 5, &[]),
            frame(KIND_AUDIO, 5, &[1, 0, 0xff, 0xff, 0, 0x80]),
            frame(KIND_END, 5, &[0]),
            frame(KIND_END, 6, &[1, b'n', b'o']),
        ]
        .concat();
        let mut r = bytes.as_slice();
        let mut frames = Vec::new();
        while let Some(f) = Frame::read(&mut r).unwrap() {
            frames.push(f);
        }
        assert_eq!(
            frames,
            [
                Frame::Ready,
                Frame::Start { id: 5 },
                Frame::Audio {
                    id: 5,
                    pcm: vec![1, -1, i16::MIN]
                },
                Frame::End {
                    id: 5,
                    result: Ok(())
                },
                Frame::End {
                    id: 6,
                    result: Err("no".into())
                },
            ]
        );
    }

    #[test]
    fn cut_and_unknown_frames_are_errors() {
        let kind = |input: &[u8]| Frame::read(&mut &input[..]).unwrap_err().kind();
        let audio = frame(KIND_AUDIO, 1, &[1, 0, 2, 0]);
        assert_eq!(kind(&audio[..5]), io::ErrorKind::UnexpectedEof);
        assert_eq!(kind(&audio[..HEADER_LEN - 1]), io::ErrorKind::UnexpectedEof);
        assert_eq!(kind(&audio[..HEADER_LEN + 3]), io::ErrorKind::UnexpectedEof);
        assert_eq!(kind(&frame(9, 1, &[])), io::ErrorKind::InvalidData);
        assert_eq!(
            kind(&frame(KIND_AUDIO, 1, &[1])),
            io::ErrorKind::InvalidData
        );
        assert_eq!(kind(&frame(KIND_END, 1, &[7])), io::ErrorKind::InvalidData);
        assert_eq!(kind(&frame(KIND_END, 1, &[])), io::ErrorKind::InvalidData);
        assert_eq!(
            kind(&frame(KIND_END, 1, &[0, 0])),
            io::ErrorKind::InvalidData
        );
        assert_eq!(kind(&frame(KIND_READY, 1, &[])), io::ErrorKind::InvalidData);
        assert_eq!(
            kind(&frame(KIND_READY, 0, &[0])),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn an_over_long_frame_fails_before_its_payload_is_read() {
        let header = |kind: u8, len: usize| {
            let mut out = vec![kind];
            out.extend(1u64.to_le_bytes());
            out.extend(u32::try_from(len).unwrap().to_le_bytes());
            out
        };
        let kind = |input: Vec<u8>| Frame::read(&mut input.as_slice()).unwrap_err().kind();
        for (k, max) in [(KIND_AUDIO, MAX_AUDIO_BYTES), (KIND_END, MAX_END_BYTES)] {
            assert_eq!(kind(header(k, max + 2)), io::ErrorKind::InvalidData);
            assert_eq!(kind(header(k, max)), io::ErrorKind::UnexpectedEof);
        }
        assert_eq!(
            kind(header(KIND_AUDIO, u32::MAX as usize)),
            io::ErrorKind::InvalidData
        );
        let full = frame(KIND_AUDIO, 1, &vec![0; MAX_AUDIO_BYTES]);
        assert!(Frame::read(&mut full.as_slice()).unwrap().is_some());
    }
}
