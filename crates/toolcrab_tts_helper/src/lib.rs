//! `toolcrab-tts`: a helper process that turns text into speech with omnivoice.cpp
//! (vendored in `vendor/omnivoice.cpp`). Toolcrab starts it as a child process; this crate links
//! its own ggml, so no other crate depends on it. macOS only for now: on other systems the
//! binary prints "not supported on this OS" and exits with 1.
//!
//! # Start
//!
//! `toolcrab-tts <model.gguf> <codec.gguf> [threads]`: the language model, the audio tokenizer
//! (codec) and the CPU thread count (absent or 0: half of the logical cores; more than the
//! logical cores: the logical cores, see [`clamp_threads`]). The model loads once at start; if
//! that fails the process writes one `toolcrab-tts: …` line to stderr and exits with 1 (2 for bad
//! arguments). Once it is loaded the helper writes one [`Frame::Ready`], then reads stdin. Logs go
//! to stderr only, and there are many: the parent must read or redirect stderr, or a full pipe
//! stalls the helper.
//!
//! # Requests (stdin)
//!
//! One JSON object per line ([`Request`]); an empty line is skipped. Requests run one at a
//! time, in order. One request is one engine pass: the helper does not split or merge text, the
//! engine's own chunking is off, and no language hint is passed. The engine post step is off, so
//! the audio is the raw decode (no loudness rescale). With `duration`, its length is that time
//! rounded down to whole 40 ms codec frames ([`FRAME_SAMPLES`] samples), at least one frame
//! ([`duration_frames`]). Sampling stays at the engine defaults (guidance 2.0) but for `steps` and
//! `t_shift` when a request sets them. On stdin EOF the helper exits with 0. There is no cancel
//! message: a unit, once read, runs to its [`Frame::End`].
//!
//! # Limits
//!
//! Checked before the engine runs; a request outside them gets an error [`Frame::End`]:
//! - `text`: not blank, at most [`MAX_TEXT_CHARS`] characters. Without `duration` the engine
//!   estimates the length from the text and the reference's pace; this limit keeps that one
//!   pass near the [`MAX_DURATION_SECS`] cap (about 30 s with a normal-pace reference).
//! - `duration`: finite, above 0, at most [`MAX_DURATION_SECS`].
//! - `steps`: [`MIN_STEPS`]..=[`MAX_STEPS`].
//! - `t_shift`: finite, above 0, at most [`MAX_T_SHIFT`].
//! - `voice`: at most [`MAX_VOICE_SECS`] of reference audio, and every code a real codebook
//!   entry (below 1024).
//!
//! # Replies (stdout)
//!
//! Binary frames ([`Frame`]): a 13-byte header (kind `u8`, request id `u64` LE, payload length
//! `u32` LE), then the payload. First comes one [`Frame::Ready`] (kind 4, id 0, no payload), once,
//! after the model loaded. Every request line gets, in order: one [`Frame::Start`] (sent before
//! synthesis begins), zero or more [`Frame::Audio`] (PCM s16le, 24 kHz, mono, at most
//! [`MAX_AUDIO_SAMPLES`] samples each; together the whole unit, all sent when the unit is done),
//! one [`Frame::End`] (status byte 0 = ok, 1 = error, then a UTF-8 message). A bad request (bad
//! JSON, missing voice file, failed synthesis) gets a start and an end with an error and the
//! process goes on. The id of a line whose id cannot be read is 0, so callers number from 1.
//!
//! The caller decodes the frames with its own copy of [`Frame::read`]: depending on this crate
//! would link a second ggml into the app.

use std::io::{self, Read, Write};
use std::path::PathBuf;

use serde::Deserialize;

/// Sample rate of the PCM in [`Frame::Audio`], in Hz.
pub const SAMPLE_RATE: u32 = 24_000;

/// Most samples in one [`Frame::Audio`] (one second).
pub const MAX_AUDIO_SAMPLES: usize = SAMPLE_RATE as usize;

/// Bytes in a frame header.
pub const HEADER_LEN: usize = 13;

/// Seed when a request has none: the engine's default.
pub const DEFAULT_SEED: u64 = 42;

/// Codec frames per second (one frame is 40 ms).
pub const FRAME_RATE: u32 = 25;

/// Samples in one codec frame.
pub const FRAME_SAMPLES: usize = (SAMPLE_RATE / FRAME_RATE) as usize;

/// Most characters (Unicode scalar values) in [`Request::text`]. A unit is about two sentences
/// (100–300 characters); 500 characters is about 30 s of speech at a normal pace.
pub const MAX_TEXT_CHARS: usize = 500;

/// Longest [`Request::duration`], in seconds.
pub const MAX_DURATION_SECS: f64 = 30.0;

/// Fewest sampling steps.
pub const MIN_STEPS: u32 = 1;

/// Most sampling steps (twice the engine default).
pub const MAX_STEPS: u32 = 64;

/// Largest [`Request::t_shift`]: a linear schedule; the engine default is 0.1.
pub const MAX_T_SHIFT: f32 = 1.0;

/// Longest reference voice, in seconds of decoded audio.
pub const MAX_VOICE_SECS: u32 = 30;

/// [`MAX_VOICE_SECS`] in codec frames.
pub const MAX_VOICE_FRAMES: u32 = MAX_VOICE_SECS * FRAME_RATE;

const KIND_START: u8 = 1;
const KIND_AUDIO: u8 = 2;
const KIND_END: u8 = 3;
const KIND_READY: u8 = 4;

/// One line of stdin.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    /// Chosen by the caller; repeated in every frame of the reply.
    pub id: u64,
    /// The unit to speak, already cleaned (numbers as words and so on).
    pub text: String,
    /// Pre-encoded reference voice (`.rvq`, made by the engine's codec tool). Read once per path
    /// and kept for the life of the process.
    pub voice: PathBuf,
    /// The transcript of the reference voice.
    pub voice_text: String,
    /// Length of the audio in seconds; absent: the engine's own estimate.
    #[serde(default)]
    pub duration: Option<f64>,
    /// Sampling steps; absent: the engine default (32).
    #[serde(default)]
    pub steps: Option<u32>,
    /// Shape of the sampling schedule `s·t / (1 + (s − 1)·t)`: lower commits to tokens later;
    /// absent: the engine default (0.1).
    #[serde(default)]
    pub t_shift: Option<f32>,
    /// Sampling seed; absent: [`DEFAULT_SEED`].
    #[serde(default)]
    pub seed: Option<u64>,
}

/// Parses and checks one stdin line. The error carries the id (0 if unreadable) and a message.
pub fn parse_request(line: &[u8]) -> Result<Request, (u64, String)> {
    let value: serde_json::Value =
        serde_json::from_slice(line).map_err(|e| (0, format!("bad JSON: {e}")))?;
    let id = value
        .get("id")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let request: Request =
        serde_json::from_value(value).map_err(|e| (id, format!("bad request: {e}")))?;
    if request.text.trim().is_empty() {
        return Err((id, "bad request: empty text".into()));
    }
    let chars = request.text.chars().count();
    if chars > MAX_TEXT_CHARS {
        return Err((
            id,
            format!("bad request: text of {chars} characters, at most {MAX_TEXT_CHARS}"),
        ));
    }
    if let Some(d) = request.duration
        && !(d.is_finite() && d > 0.0 && d <= MAX_DURATION_SECS)
    {
        return Err((
            id,
            format!("bad request: duration {d}, not in (0, {MAX_DURATION_SECS}]"),
        ));
    }
    if let Some(steps) = request.steps
        && !(MIN_STEPS..=MAX_STEPS).contains(&steps)
    {
        return Err((
            id,
            format!("bad request: steps {steps}, not in {MIN_STEPS}..={MAX_STEPS}"),
        ));
    }
    if let Some(t) = request.t_shift
        && !(t.is_finite() && t > 0.0 && t <= MAX_T_SHIFT)
    {
        return Err((
            id,
            format!("bad request: t_shift {t}, not in (0, {MAX_T_SHIFT}]"),
        ));
    }
    Ok(request)
}

/// Codec frames for a `duration` in seconds: rounded down, at least one. The small tolerance
/// keeps an exact frame multiple written in decimal (2.12 s) from losing a frame to float noise.
pub fn duration_frames(duration: f64) -> u32 {
    ((duration * f64::from(FRAME_RATE) + 1e-6).floor() as u32).max(1)
}

/// The thread count for the engine: 0 stays 0 (the engine default), anything else is capped at
/// `available` logical cores; with `available` unknown the request stands.
pub fn clamp_threads(requested: u32, available: Option<usize>) -> u32 {
    match available {
        Some(cores) if requested > 0 => {
            requested.min(u32::try_from(cores).unwrap_or(u32::MAX).max(1))
        }
        _ => requested,
    }
}

/// One frame of stdout.
#[derive(Debug, Clone, PartialEq)]
pub enum Frame {
    /// The model is loaded; the first frame, sent once.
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
        result: Result<(), String>,
    },
}

impl Frame {
    /// Writes the frame (header and payload); does not flush.
    pub fn write(&self, w: &mut impl Write) -> io::Result<()> {
        match self {
            Frame::Ready => write_frame(w, KIND_READY, 0, &[]),
            Frame::Start { id } => write_frame(w, KIND_START, *id, &[]),
            Frame::Audio { id, pcm } => {
                let bytes: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
                write_frame(w, KIND_AUDIO, *id, &bytes)
            }
            Frame::End { id, result } => {
                let payload = match result {
                    Ok(()) => vec![0],
                    Err(message) => [&[1], message.as_bytes()].concat(),
                };
                write_frame(w, KIND_END, *id, &payload)
            }
        }
    }

    /// Reads one frame. `None` on EOF before the first header byte; EOF inside the header or
    /// the payload is an `UnexpectedEof` error, a malformed frame an `InvalidData` error.
    pub fn read(r: &mut impl Read) -> io::Result<Option<Frame>> {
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
        let mut payload = vec![0u8; len];
        r.read_exact(&mut payload)?;
        let bad = |what: &str| io::Error::new(io::ErrorKind::InvalidData, what.to_string());
        let frame = match header[0] {
            KIND_READY if id == 0 && len == 0 => Frame::Ready,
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
            _ => return Err(bad("bad frame kind")),
        };
        Ok(Some(frame))
    }
}

fn write_frame(w: &mut impl Write, kind: u8, id: u64, payload: &[u8]) -> io::Result<()> {
    let len = u32::try_from(payload.len()).map_err(|_| io::Error::other("frame too long"))?;
    let mut header = [0u8; HEADER_LEN];
    header[0] = kind;
    header[1..9].copy_from_slice(&id.to_le_bytes());
    header[9..13].copy_from_slice(&len.to_le_bytes());
    w.write_all(&header)?;
    w.write_all(payload)
}

/// A float sample as the engine's own WAV writer stores it: non-finite to 0, clamped to ±1,
/// scaled by 32767 and truncated.
pub fn to_s16(x: f32) -> i16 {
    if x.is_finite() {
        (x.clamp(-1.0, 1.0) * 32767.0) as i16
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(frame: Frame) -> Frame {
        let mut buf = Vec::new();
        frame.write(&mut buf).unwrap();
        let mut r = buf.as_slice();
        let back = Frame::read(&mut r).unwrap().unwrap();
        assert!(r.is_empty());
        back
    }

    #[test]
    fn frames_roundtrip() {
        for frame in [
            Frame::Ready,
            Frame::Start { id: 7 },
            Frame::Audio {
                id: u64::MAX,
                pcm: vec![0, 1, -1, i16::MIN, i16::MAX],
            },
            Frame::Audio { id: 1, pcm: vec![] },
            Frame::End {
                id: 3,
                result: Ok(()),
            },
            Frame::End {
                id: 4,
                result: Err("нет файла".into()),
            },
        ] {
            assert_eq!(roundtrip(frame.clone()), frame);
        }
    }

    #[test]
    fn frame_layout_is_fixed() {
        let mut buf = Vec::new();
        Frame::Audio {
            id: 0x0102,
            pcm: vec![0x0304],
        }
        .write(&mut buf)
        .unwrap();
        assert_eq!(buf, [2, 2, 1, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 4, 3]);
        buf.clear();
        Frame::End {
            id: 9,
            result: Err("x".into()),
        }
        .write(&mut buf)
        .unwrap();
        assert_eq!(buf, [3, 9, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 1, b'x']);
        buf.clear();
        Frame::Ready.write(&mut buf).unwrap();
        assert_eq!(buf, [4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn read_stops_at_eof_and_rejects_junk() {
        let kind = |input: &[u8]| Frame::read(&mut &input[..]).unwrap_err().kind();
        assert_eq!(Frame::read(&mut [].as_slice()).unwrap(), None);
        assert_eq!(kind(&[2u8, 0, 0, 0, 0]), io::ErrorKind::UnexpectedEof);
        assert_eq!(kind(&[2u8; HEADER_LEN - 1]), io::ErrorKind::UnexpectedEof);
        let bad_kind = [9u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(kind(&bad_kind), io::ErrorKind::InvalidData);
        let truncated = [2u8, 0, 0, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 1];
        assert_eq!(kind(&truncated), io::ErrorKind::UnexpectedEof);
        let odd_audio = [2u8, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1];
        assert!(Frame::read(&mut odd_audio.as_slice()).is_err());
        let bad_status = [3u8, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 7];
        assert!(Frame::read(&mut bad_status.as_slice()).is_err());
        let ready_with_id = [4u8, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(kind(&ready_with_id), io::ErrorKind::InvalidData);
    }

    #[test]
    fn parses_a_full_and_a_minimal_request() {
        let full = br#"{"id":5,"text":"Hi.","voice":"/v/uk.rvq","voice_text":"Ref.","duration":2.5,"steps":16,"t_shift":0.03,"seed":3}"#;
        assert_eq!(
            parse_request(full).unwrap(),
            Request {
                id: 5,
                text: "Hi.".into(),
                voice: "/v/uk.rvq".into(),
                voice_text: "Ref.".into(),
                duration: Some(2.5),
                steps: Some(16),
                t_shift: Some(0.03),
                seed: Some(3),
            }
        );
        let minimal = br#"{"id":6,"text":"Hi.","voice":"a.rvq","voice_text":""}"#;
        let r = parse_request(minimal).unwrap();
        assert_eq!((r.duration, r.steps, r.seed), (None, None, None));
        assert_eq!(
            r.t_shift, None,
            "an older caller's request keeps the engine default"
        );
    }

    #[test]
    fn bad_requests_keep_the_id_when_they_can() {
        let err = |line: &[u8]| parse_request(line).unwrap_err();
        assert_eq!(err(b"not json").0, 0);
        assert_eq!(err(br#"{"id":"x"}"#).0, 0);
        assert_eq!(err(br#"{"id":8,"text":"a"}"#).0, 8);
        assert_eq!(
            err(br#"{"id":8,"text":"a","voice":"v","voice_text":"","lang":"uk"}"#).0,
            8
        );
        for line in [
            br#"{"id":9,"text":"  ","voice":"v","voice_text":""}"#.as_slice(),
            br#"{"id":9,"text":"a","voice":"v","voice_text":"","duration":0}"#,
            br#"{"id":9,"text":"a","voice":"v","voice_text":"","duration":-1}"#,
            br#"{"id":9,"text":"a","voice":"v","voice_text":"","steps":0}"#,
            br#"{"id":9,"text":"a","voice":"v","voice_text":"","t_shift":0}"#,
        ] {
            assert_eq!(err(line).0, 9, "{}", String::from_utf8_lossy(line));
        }
    }

    fn with(field: &str, value: serde_json::Value) -> Result<Request, (u64, String)> {
        let mut line = serde_json::json!({"id": 9, "text": "a", "voice": "v", "voice_text": ""});
        line[field] = value;
        parse_request(line.to_string().as_bytes())
    }

    #[test]
    fn text_limit_edges() {
        assert!(with("text", "".into()).is_err());
        assert!(with("text", " \n".into()).is_err());
        assert!(with("text", "ї".repeat(MAX_TEXT_CHARS).into()).is_ok());
        let long = with("text", "ї".repeat(MAX_TEXT_CHARS + 1).into());
        assert_eq!(long.unwrap_err().0, 9);
    }

    #[test]
    fn duration_limit_edges() {
        for ok in [1e-9, 0.04, MAX_DURATION_SECS] {
            assert!(with("duration", ok.into()).is_ok(), "{ok}");
        }
        for bad in [0.0, -0.0, -1.0, MAX_DURATION_SECS + 1e-9, 1e300] {
            assert!(with("duration", bad.into()).is_err(), "{bad}");
        }
        let huge = br#"{"id":9,"text":"a","voice":"v","voice_text":"","duration":1e400}"#;
        assert!(parse_request(huge).is_err());
    }

    #[test]
    fn steps_limit_edges() {
        for (steps, ok) in [
            (0, false),
            (MIN_STEPS, true),
            (MAX_STEPS, true),
            (MAX_STEPS + 1, false),
        ] {
            assert_eq!(with("steps", steps.into()).is_ok(), ok, "{steps}");
        }
    }

    #[test]
    fn t_shift_limit_edges() {
        for ok in [1e-6, 0.03, 0.1, f64::from(MAX_T_SHIFT)] {
            let r = with("t_shift", ok.into()).unwrap();
            assert_eq!(r.t_shift, Some(ok as f32), "{ok}");
        }
        for bad in [0.0, -0.0, -0.03, 1.0001, 1e300] {
            assert!(with("t_shift", bad.into()).is_err(), "{bad}");
        }
        assert!(with("t_shift", "0.03".into()).is_err(), "a string");
        let huge = br#"{"id":9,"text":"a","voice":"v","voice_text":"","t_shift":1e400}"#;
        assert!(parse_request(huge).is_err());
    }

    #[test]
    fn duration_rounds_down_to_whole_frames() {
        for (d, frames) in [
            (2.12, 53),
            (2.36, 59),
            (4.20, 105),
            (0.04, 1),
            (3.0, 75),
            (0.01, 1),
            (0.079, 1),
            (0.08, 2),
        ] {
            assert_eq!(duration_frames(d), frames, "{d}");
        }
        let last = (MAX_DURATION_SECS * f64::from(FRAME_RATE)) as u32;
        for n in 1..=last {
            let hundredths = n * 4;
            let text = format!("{}.{:02}", hundredths / 100, hundredths % 100);
            let d: f64 = text.parse().unwrap();
            assert_eq!(duration_frames(d), n, "{text}");
            assert_eq!(duration_frames(f64::from(n) / f64::from(FRAME_RATE)), n);
        }
    }

    #[test]
    fn threads_clamp_to_the_cores() {
        assert_eq!(clamp_threads(0, Some(8)), 0);
        assert_eq!(clamp_threads(1, Some(8)), 1);
        assert_eq!(clamp_threads(8, Some(8)), 8);
        assert_eq!(clamp_threads(9, Some(8)), 8);
        assert_eq!(clamp_threads(u32::MAX, Some(8)), 8);
        assert_eq!(clamp_threads(4, Some(0)), 1);
        assert_eq!(clamp_threads(12, None), 12);
        assert_eq!(clamp_threads(0, None), 0);
    }

    #[test]
    fn samples_convert_like_the_engine() {
        assert_eq!(to_s16(0.0), 0);
        assert_eq!(to_s16(1.0), 32767);
        assert_eq!(to_s16(2.0), 32767);
        assert_eq!(to_s16(-1.5), -32767);
        assert_eq!(to_s16(0.5), 16383);
        assert_eq!(to_s16(-0.5), -16383);
        assert_eq!(to_s16(f32::NAN), 0);
        assert_eq!(to_s16(f32::INFINITY), 0);
    }
}
