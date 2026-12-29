//! A scripted `toolcrab-tts` for the process tests: the same arguments, request lines and
//! frames, no model. Any model but `load-fail` and `stall` sends `Ready` before reading stdin.
//! Its behaviour comes from the arguments and the request text:
//! - model `load-fail`: one stderr line, exit 1; `stall`: never ready, never reads stdin;
//! - model `flood`: 8 MB of stderr lines before `Ready` and 1 MB more per request;
//! - model `ready-twice`: a second `Ready` after the first;
//! - model `idle-die`: after `Ready`, one stderr line and exit 4 without reading stdin;
//! - model `orphan`: after `Ready`, starts a copy of itself (model `hold-stdout`) that keeps
//!   stdout open for `HOLD` and exits, then writes that copy's pid to `orphan_file` of its own
//!   pid, one stderr line and exit 7;
//! - text `error`: an error `End`; `die`: one `Audio` frame, the `UNIT_LOG` lines, exit 3;
//!   `die-silent`: one `Audio` frame, exit 6 with no stderr; `hang`: `Start`, then sleeps forever;
//!   `huge`: `Start`, then an `Audio` header of 4 GiB and sleeps forever; `log`: the `UNIT_LOG`
//!   lines and 2 MiB of empty stderr lines (more than a pipe holds, so the lines are read before
//!   the reply), then the usual reply; `quit`: the usual reply, then one stderr line and exit 5;
//!   `stray`: `Start`, an `Audio` frame of request id + 4000, exit 8; `stray-after`: the usual
//!   reply, then an `End` frame of request id + 4000; `slow`: `Start`, then `SLOW_FRAMES` frames
//!   of 100 samples, each `SLOW_GAP` after the one before, and `End`; `stall-mid`: `Start`, one
//!   `Audio` frame of 100 samples, then sleeps forever; `die-mid`: the same frame, then exit 9
//!   `SLOW_GAP` later; any other text: `duration` × 24 kHz samples (else 100) in 1 s frames.
//!
//! A request must carry exactly the fields the lib sends (unknown fields are refused, as by the
//! real helper); the limits are not checked.

use std::io::{self, BufRead, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

/// How long the `hold-stdout` copy keeps the helper's stdout open; well past the lib's grace.
const HOLD: Duration = Duration::from_secs(2);
/// The frames of `slow` and the wait before each: together past a limit set between the two.
const SLOW_FRAMES: u32 = 4;
const SLOW_GAP: Duration = Duration::from_millis(300);
/// What the engine logs of each unit, as the real one does: sizes that tell the text's length.
const UNIT_LOG: &str = "[TTS] Prompt: B'=2 K=8 S=917 c_len=451 u_len=466\n\
                        [Perf] Total 812.4 ms (T=93, audio 3.72 s, RTF 0.218)\n";

/// Where the `orphan` helper of process `pid` writes the pid of its copy.
fn orphan_file(pid: u32) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("toolcrab-tts-fake-orphan-{pid}"))
}

fn frame(out: &mut impl Write, kind: u8, id: u64, payload: &[u8]) -> io::Result<()> {
    out.write_all(&[kind])?;
    out.write_all(&id.to_le_bytes())?;
    out.write_all(&(payload.len() as u32).to_le_bytes())?;
    out.write_all(payload)
}

fn flood(megabytes: usize) {
    let line = format!("ggml_log: {}\n", "x".repeat(1013));
    let mut err = io::stderr().lock();
    for _ in 0..megabytes * 1024 {
        err.write_all(line.as_bytes()).unwrap();
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "the fields it does not read are declared so that `deny_unknown_fields` checks the whole request"
)]
struct Request {
    id: u64,
    text: String,
    voice: String,
    voice_text: String,
    duration: Option<f64>,
    steps: u32,
    t_shift: f32,
    seed: u64,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let model = args.first().map_or("", String::as_str);
    if model == "load-fail" {
        eprintln!("toolcrab-tts: cannot load the model: fake failure");
        std::process::exit(1);
    }
    if model == "hold-stdout" {
        std::thread::sleep(HOLD);
        return;
    }
    if model == "stall" {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(3600));
        }
    }
    let flooding = model == "flood";
    if flooding {
        flood(8);
    }
    let mut out = io::stdout().lock();
    frame(&mut out, 4, 0, &[]).unwrap();
    if model == "ready-twice" {
        frame(&mut out, 4, 0, &[]).unwrap();
    }
    out.flush().unwrap();
    if model == "idle-die" {
        eprintln!("toolcrab-tts: fake idle death");
        std::process::exit(4);
    }
    if model == "orphan" {
        let holder = Command::new(std::env::current_exe().unwrap())
            .arg("hold-stdout")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        std::fs::write(orphan_file(std::process::id()), holder.id().to_string()).unwrap();
        eprintln!("toolcrab-tts: fake death, stdout held by {}", holder.id());
        std::process::exit(7);
    }
    for line in io::stdin().lock().lines() {
        let line = line.unwrap();
        if line.trim().is_empty() {
            continue;
        }
        if flooding {
            flood(1);
        }
        let parsed = serde_json::from_str::<Request>(&line);
        let id = match &parsed {
            Ok(r) => r.id,
            Err(_) => serde_json::from_str::<serde_json::Value>(&line)
                .ok()
                .and_then(|v| v.get("id").and_then(serde_json::Value::as_u64))
                .unwrap_or(0),
        };
        frame(&mut out, 1, id, &[]).unwrap();
        out.flush().unwrap();
        let request = match parsed {
            Ok(r) => r,
            Err(e) => {
                frame(&mut out, 3, id, format!("\x01bad request: {e}").as_bytes()).unwrap();
                out.flush().unwrap();
                continue;
            }
        };
        let samples = request.duration.map_or(100, |d| (d * 24_000.0) as usize);
        let pcm: Vec<u8> = (0..samples)
            .flat_map(|i| ((i % 2000) as i16).to_le_bytes())
            .collect();
        let text = request.text.as_str();
        if text == "log" {
            let mut err = io::stderr().lock();
            err.write_all(UNIT_LOG.as_bytes()).unwrap();
            err.write_all(&vec![b'\n'; 2 << 20]).unwrap();
        }
        match text {
            "error" => frame(&mut out, 3, id, b"\x01fake error").unwrap(),
            "die" | "die-silent" => {
                frame(&mut out, 2, id, &pcm[..pcm.len().min(48_000)]).unwrap();
                out.flush().unwrap();
                let code = if text == "die" {
                    eprint!("{UNIT_LOG}");
                    3
                } else {
                    6
                };
                std::process::exit(code);
            }
            "huge" => {
                out.write_all(&[2]).unwrap();
                out.write_all(&id.to_le_bytes()).unwrap();
                out.write_all(&u32::MAX.to_le_bytes()).unwrap();
                out.flush().unwrap();
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(3600));
                }
            }
            "stall-mid" | "die-mid" => {
                frame(&mut out, 2, id, &pcm[..200]).unwrap();
                out.flush().unwrap();
                if text == "die-mid" {
                    std::thread::sleep(SLOW_GAP);
                    std::process::exit(9);
                }
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(3600));
                }
            }
            "hang" => loop {
                std::thread::sleep(std::time::Duration::from_secs(3600));
            },
            "stray" => {
                frame(&mut out, 2, id + 4000, &pcm[..200]).unwrap();
                out.flush().unwrap();
                std::process::exit(8);
            }
            "stray-after" => {
                frame(&mut out, 2, id, &pcm).unwrap();
                frame(&mut out, 3, id, &[0]).unwrap();
                frame(&mut out, 3, id + 4000, &[0]).unwrap();
            }
            "slow" => {
                for _ in 0..SLOW_FRAMES {
                    std::thread::sleep(SLOW_GAP);
                    frame(&mut out, 2, id, &pcm[..200]).unwrap();
                    out.flush().unwrap();
                }
                frame(&mut out, 3, id, &[0]).unwrap();
            }
            _ => {
                for chunk in pcm.chunks(48_000) {
                    frame(&mut out, 2, id, chunk).unwrap();
                }
                frame(&mut out, 3, id, &[0]).unwrap();
            }
        }
        out.flush().unwrap();
        if text == "quit" {
            eprintln!("toolcrab-tts: fake death after a unit");
            std::process::exit(5);
        }
    }
}
