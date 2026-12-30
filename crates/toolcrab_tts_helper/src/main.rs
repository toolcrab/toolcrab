//! `toolcrab-tts` entry: arguments, model load, the stdin request loop. The protocol is in the
//! docs of [`toolcrab_tts_helper`].

#[cfg(target_os = "macos")]
mod engine;

use std::process::ExitCode;

#[cfg(not(target_os = "macos"))]
fn main() -> ExitCode {
    eprintln!("toolcrab-tts: not supported on this OS");
    ExitCode::FAILURE
}

#[cfg(target_os = "macos")]
fn main() -> ExitCode {
    use std::collections::HashMap;
    use std::io::{self, BufRead, BufWriter, Write};
    use std::path::PathBuf;

    use engine::{Engine, Voice};
    use toolcrab_tts_helper::{
        Frame, MAX_AUDIO_SAMPLES, Request, clamp_threads, parse_request, to_s16,
    };

    fn synthesize(
        engine: &mut Engine,
        voices: &mut HashMap<PathBuf, Voice>,
        request: &Request,
    ) -> Result<Vec<i16>, String> {
        if !voices.contains_key(&request.voice) {
            let voice = engine.voice(&request.voice)?;
            voices.insert(request.voice.clone(), voice);
        }
        let pcm = engine.synthesize(request, &voices[&request.voice])?;
        Ok(pcm.into_iter().map(to_s16).collect())
    }

    let args: Vec<String> = std::env::args().skip(1).collect();
    let threads = match args.get(2).map(|t| t.parse::<u32>()) {
        None => Ok(0),
        Some(parsed) => parsed,
    };
    let (2 | 3, Ok(threads)) = (args.len(), threads) else {
        eprintln!("usage: toolcrab-tts <model.gguf> <codec.gguf> [threads]");
        return ExitCode::from(2);
    };
    let cores = std::thread::available_parallelism().ok().map(usize::from);
    let threads = clamp_threads(threads, cores);

    let out = match engine::take_stdout() {
        Ok(out) => out,
        Err(e) => {
            eprintln!("toolcrab-tts: cannot take stdout: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut out = BufWriter::new(out);
    let mut engine = match Engine::load(args[0].as_ref(), args[1].as_ref(), threads) {
        Ok(engine) => engine,
        Err(e) => {
            eprintln!("toolcrab-tts: cannot load the model: {e}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(e) = Frame::Ready.write(&mut out).and_then(|()| out.flush()) {
        eprintln!("toolcrab-tts: cannot send Ready: {e}");
        return ExitCode::FAILURE;
    }
    let mut voices = HashMap::new();

    let mut stdin = io::stdin().lock();
    let mut line = Vec::new();
    let result = loop {
        line.clear();
        match stdin.read_until(b'\n', &mut line) {
            Ok(0) => break Ok(()),
            Ok(_) => {}
            Err(e) => break Err(e),
        }
        let trimmed = line.trim_ascii();
        if trimmed.is_empty() {
            continue;
        }
        let parsed = parse_request(trimmed);
        let id = match &parsed {
            Ok(request) => request.id,
            Err((id, _)) => *id,
        };
        let sent = (|| {
            Frame::Start { id }.write(&mut out)?;
            out.flush()?;
            let result = parsed
                .map_err(|(_, message)| message)
                .and_then(|request| synthesize(&mut engine, &mut voices, &request));
            let result = match result {
                Ok(pcm) => {
                    for chunk in pcm.chunks(MAX_AUDIO_SAMPLES) {
                        Frame::Audio {
                            id,
                            pcm: chunk.to_vec(),
                        }
                        .write(&mut out)?;
                    }
                    Ok(())
                }
                Err(message) => {
                    eprintln!("toolcrab-tts: request {id}: {message}");
                    Err(message)
                }
            };
            Frame::End { id, result }.write(&mut out)?;
            out.flush()
        })();
        if let Err(e) = sent {
            break Err(e);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("toolcrab-tts: {e}");
            ExitCode::FAILURE
        }
    }
}
