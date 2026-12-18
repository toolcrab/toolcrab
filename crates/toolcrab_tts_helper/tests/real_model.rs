//! The helper with the real model, opt-in: set `TOOLCRAB_TTS_MODEL`, `TOOLCRAB_TTS_CODEC` (the
//! two `.gguf` files), `TOOLCRAB_TTS_VOICE` (a `.rvq`) and `TOOLCRAB_TTS_VOICE_TEXT` (its
//! transcript file). Without them the test passes without running.
//!
//! One process: `Ready`, then a unit, a line that is not JSON, a missing voice file, the same unit
//! again, then stdin EOF.

#![cfg(target_os = "macos")]

use std::io::Write;
use std::process::{Command, Stdio};

use toolcrab_tts_helper::{Frame, SAMPLE_RATE};

const TEXT: &str = "Привіт! Це перевірка голосу.";
const DURATION: f32 = 3.0;

#[test]
fn speaks_units_and_survives_bad_requests() {
    let env = |name: &str| std::env::var(name).ok();
    let (Some(model), Some(codec), Some(voice), Some(voice_text)) = (
        env("TOOLCRAB_TTS_MODEL"),
        env("TOOLCRAB_TTS_CODEC"),
        env("TOOLCRAB_TTS_VOICE"),
        env("TOOLCRAB_TTS_VOICE_TEXT"),
    ) else {
        eprintln!("skipped: TOOLCRAB_TTS_MODEL / _CODEC / _VOICE / _VOICE_TEXT not set");
        return;
    };
    let voice_text = std::fs::read_to_string(voice_text).unwrap();
    let unit = |id: u64, voice: &str| {
        serde_json::json!({
            "id": id, "text": TEXT, "voice": voice, "voice_text": voice_text.trim_end(),
            "duration": DURATION, "steps": 32, "seed": 3,
        })
        .to_string()
    };
    let input = [
        unit(1, &voice),
        "not json".into(),
        unit(3, "/nonexistent/voice.rvq"),
        unit(4, &voice),
    ]
    .join("\n")
        + "\n";

    let mut child = Command::new(env!("CARGO_BIN_EXE_toolcrab-tts"))
        .args([&model, &codec])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "exit: {:?}", output.status);

    let mut frames = Vec::new();
    let mut r = output.stdout.as_slice();
    while let Some(frame) = Frame::read(&mut r).unwrap() {
        frames.push(frame);
    }
    assert_eq!(frames.first(), Some(&Frame::Ready));

    let mut replies: Vec<(u64, Vec<i16>, Result<(), String>)> = Vec::new();
    for frame in frames.into_iter().skip(1) {
        match frame {
            Frame::Ready => panic!("a second Ready"),
            Frame::Start { id } => replies.push((id, Vec::new(), Ok(()))),
            Frame::Audio { id, pcm } => {
                let last = replies.last_mut().unwrap();
                assert_eq!(last.0, id);
                last.1.extend(pcm);
            }
            Frame::End { id, result } => {
                let last = replies.last_mut().unwrap();
                assert_eq!(last.0, id);
                last.2 = result;
            }
        }
    }
    let ids: Vec<u64> = replies.iter().map(|r| r.0).collect();
    assert_eq!(ids, [1, 0, 3, 4]);
    assert!(replies[1].2.as_ref().unwrap_err().contains("JSON"));
    assert!(replies[2].2.as_ref().unwrap_err().contains("voice file"));
    assert!(replies[1].1.is_empty() && replies[2].1.is_empty());

    let first = &replies[0];
    assert_eq!(first.2, Ok(()));
    assert_eq!(first.1.len(), (DURATION * SAMPLE_RATE as f32) as usize);
    assert!(
        first.1.iter().any(|&s| s.unsigned_abs() > 1000),
        "silent output"
    );
    assert_eq!(replies[3].2, Ok(()));
    assert_eq!(replies[3].1, first.1, "same request, same samples");
}
