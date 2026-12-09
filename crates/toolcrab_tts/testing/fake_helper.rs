//! A scripted `toolcrab-tts` for the process tests: the same arguments, request lines and
//! frames, no model. Any model but `load-fail` and `stall` sends `Ready` before reading stdin.
//! Its behaviour comes from the arguments and the request text:
//! - model `load-fail`: one stderr line, exit 1; `stall`: never ready, never reads stdin;
//! - model `flood`: 8 MB of stderr lines before `Ready` and 1 MB more per request;
//! - model `ready-twice`: a second `Ready` after the first;
//! - model `idle-die`: after `Ready`, one stderr line and exit 4 without reading stdin;
//! - text `error`: an error `End`; `die`: one `Audio` frame, then exit 3; `hang`: `Start`, then
//!   sleeps forever; `huge`: `Start`, then an `Audio` header of 4 GiB and sleeps forever; any
//!   other text: `duration` × 24 kHz samples (else 100) in 1 s frames.
//!
//! A request must carry exactly the fields the lib sends (unknown fields are refused, as by the
//! real helper); the limits are not checked.

use std::io::{self, BufRead, Write};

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
#[allow(dead_code)]
struct Request {
    id: u64,
    text: String,
    voice: String,
    voice_text: String,
    duration: Option<f64>,
    steps: u32,
    seed: u64,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let model = args.first().map_or("", String::as_str);
    if model == "load-fail" {
        eprintln!("toolcrab-tts: cannot load the model: fake failure");
        std::process::exit(1);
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
        match request.text.as_str() {
            "error" => frame(&mut out, 3, id, b"\x01fake error").unwrap(),
            "die" => {
                frame(&mut out, 2, id, &pcm[..pcm.len().min(48_000)]).unwrap();
                out.flush().unwrap();
                std::process::exit(3);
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
            "hang" => loop {
                std::thread::sleep(std::time::Duration::from_secs(3600));
            },
            _ => {
                for chunk in pcm.chunks(48_000) {
                    frame(&mut out, 2, id, chunk).unwrap();
                }
                frame(&mut out, 3, id, &[0]).unwrap();
            }
        }
        out.flush().unwrap();
    }
}
