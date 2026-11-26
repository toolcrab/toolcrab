use std::time::Instant;

use cpal::traits::HostTrait;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

#[test]
fn whisper_and_cpal_link() {
    assert!(!whisper_rs::get_whisper_version().is_empty());
    assert!(!whisper_rs::print_system_info().is_empty());
    // No microphone (a CI runner, an SSH session) is fine: only the call must work.
    match cpal::default_host().input_devices() {
        Ok(devices) => eprintln!("input devices: {}", devices.count()),
        Err(e) => eprintln!("input devices: {e}"),
    }
}

/// The whole wav file as samples in -1..1.
fn read_wav(path: &str) -> Vec<f32> {
    crate::wav::read_range(std::path::Path::new(path), 0, u32::MAX).unwrap()
}

#[test]
#[ignore = "needs TOOLCRAB_SPEECH_MODEL and TOOLCRAB_SPEECH_WAV, and loads the CPU"]
fn decode_speed() {
    let (Ok(model), Ok(wav)) = (
        std::env::var("TOOLCRAB_SPEECH_MODEL"),
        std::env::var("TOOLCRAB_SPEECH_WAV"),
    ) else {
        eprintln!("skipped: set TOOLCRAB_SPEECH_MODEL and TOOLCRAB_SPEECH_WAV");
        return;
    };
    let audio = read_wav(&wav);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    whisper_rs::install_logging_hooks();

    let started = Instant::now();
    let ctx = WhisperContext::new_with_params(&model, WhisperContextParameters::default()).unwrap();
    let mut state = ctx.create_state().unwrap();
    let load = started.elapsed().as_secs_f64();

    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_language(Some("auto"));
    params.set_n_threads(i32::try_from(threads).unwrap());
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    let started = Instant::now();
    state.full(params, &audio).unwrap();
    let decode = started.elapsed().as_secs_f64();

    let text: String = state
        .as_iter()
        .map(|segment| segment.to_str_lossy().unwrap().into_owned())
        .collect();
    let seconds = audio.len() as f64 / f64::from(crate::SAMPLE_RATE);
    eprintln!("audio {seconds:.2} s, model load {load:.2} s, decode {decode:.2} s");
    eprintln!(
        "real-time factor {:.3}, threads {threads}",
        decode / seconds
    );
    eprintln!(
        "text: {}",
        text.trim().chars().take(120).collect::<String>()
    );
}

#[test]
#[ignore = "needs TOOLCRAB_SPEECH_FIXTURES, and loads the CPU / GPU for minutes"]
fn fixture_recordings() {
    use crate::LangCode;
    use crate::pipeline::{Carry, Policy, transcribe_window};
    use crate::whisper::{Whisper, WhisperVad};
    use std::path::Path;
    use std::sync::atomic::AtomicBool;

    let Ok(dir) = std::env::var("TOOLCRAB_SPEECH_FIXTURES") else {
        eprintln!("skipped: set TOOLCRAB_SPEECH_FIXTURES to the spike folder");
        return;
    };
    let dir = Path::new(&dir);
    let mut rec = Whisper::new(&dir.join("models/ggml-large-v3-turbo-q5_0.bin")).unwrap();
    let mut vad = WhisperVad::new(&dir.join("models/ggml-silero-v5.1.2.bin")).unwrap();
    let code = |s: &str| LangCode(s.to_string());
    let policy = Policy {
        languages: vec![code("uk"), code("ru"), code("en")],
        fallback: Some(code("ru")),
        remembered: None,
        detect_every_chunk: true,
    };
    let mut files: Vec<_> = std::fs::read_dir(dir.join("rec/far"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "wav"))
        .collect();
    files.sort();
    assert!(!files.is_empty());
    for path in files {
        let id = path.file_stem().unwrap().to_string_lossy().into_owned();
        let audio = read_wav(path.to_str().unwrap());
        let mut chunks = Vec::new();
        let consumed = transcribe_window(
            &audio,
            0,
            0,
            true,
            &mut Carry::default(),
            &mut vad,
            &mut rec,
            &policy,
            &AtomicBool::new(false),
            &mut |c| chunks.push(c),
        )
        .unwrap();
        assert_eq!(consumed as usize, audio.len());
        println!("== {id}: {} chunks", chunks.len());
        for c in &chunks {
            let p = c.p.map_or("-".to_string(), |p| format!("{p:.3}"));
            let secs = |s: u32| f64::from(s) / f64::from(crate::SAMPLE_RATE);
            println!(
                "  {:.2}-{:.2} {} {:?} p={p} {} ms: {}",
                secs(c.span.start),
                secs(c.span.end),
                c.lang.0,
                c.source,
                c.decode_ms,
                c.text
            );
        }
        let text: Vec<&str> = chunks.iter().map(|c| c.text.as_str()).collect();
        println!("RESULT\t{id}\t{}\t{}", chunks.len(), text.join(" "));
        assert!(!chunks.is_empty(), "{id}: no chunks");
        assert!(chunks.iter().all(|c| !c.text.trim().is_empty()), "{id}");
    }
}
