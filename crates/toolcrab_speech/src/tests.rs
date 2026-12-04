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

#[test]
#[ignore = "needs TOOLCRAB_SPEECH_FIXTURES, and loads the CPU / GPU for minutes"]
fn fixture_previews() {
    use crate::LangCode;
    use crate::pipeline::{Carry, Policy, preview, transcribe_window};
    use crate::whisper::{Whisper, WhisperVad};
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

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
    let step = crate::SAMPLE_RATE as usize;
    let no = AtomicBool::new(false);
    let ms = |t: Instant| t.elapsed().as_secs_f64() * 1000.0;
    // The dictation grows by 1 s with a preview after each step when `previews`; Stop comes at
    // the end of the audio, `stop_after` ms into a preview of the tail when set. The final text,
    // the Stop-to-text in ms and each preview's ms.
    let mut live = |audio: &[f32], previews: bool, stop_after: Option<u64>| {
        let (mut carry, mut from, mut text) = (Carry::default(), 0u32, Vec::new());
        let (mut took, mut last_draft, mut drafted) = (Vec::new(), String::new(), 0u32);
        for t in (1..).map(|k| k * step).take_while(|&t| t < audio.len()) {
            let before = text.len();
            from = transcribe_window(
                &audio[..t],
                0,
                from,
                false,
                &mut carry,
                &mut vad,
                &mut rec,
                &policy,
                &no,
                &mut |c| text.push(c.text),
            )
            .unwrap();
            if previews && text.len() > before {
                println!(
                    "    draft: {last_draft}\n    final: {}",
                    text[before..].join(" ")
                );
                drafted = 0;
            }
            if previews {
                let started = Instant::now();
                let got = preview(
                    &audio[from as usize..t],
                    from,
                    drafted,
                    &carry,
                    &mut vad,
                    &mut rec,
                    &policy,
                    &no,
                )
                .unwrap();
                if let Some(got) = got {
                    let took_ms = ms(started);
                    if took_ms > 600.0 {
                        println!(
                            "    slow preview {took_ms:.0} ms of {:.1} s: {:?}",
                            (t - from as usize) as f64 / 16_000.0,
                            got.text
                        );
                    }
                    took.push(took_ms);
                    drafted = got.speech_to;
                    last_draft = got.text.unwrap_or(last_draft);
                }
            }
        }
        let stop = match stop_after {
            Some(after) => {
                let abort = AtomicBool::new(false);
                let tail = &audio[from as usize..];
                let (r, v, c, p, a) = (&mut rec, &mut vad, &carry, &policy, &abort);
                std::thread::scope(|s| {
                    let job = s.spawn(move || preview(tail, from, 0, c, v, r, p, a).unwrap());
                    std::thread::sleep(Duration::from_millis(after));
                    abort.store(true, Ordering::Relaxed);
                    let set = Instant::now();
                    let got = job.join().unwrap();
                    println!("    abort {after} ms in: returned after {:.0} ms", ms(set));
                    assert!(
                        got.is_none() || after > 0,
                        "an aborted preview gives nothing"
                    );
                    set
                })
            }
            None => Instant::now(),
        };
        transcribe_window(
            audio,
            0,
            from,
            true,
            &mut carry,
            &mut vad,
            &mut rec,
            &policy,
            &no,
            &mut |c| text.push(c.text),
        )
        .unwrap();
        (text.join(" "), ms(stop), took)
    };
    for path in files {
        let id = path.file_stem().unwrap().to_string_lossy().into_owned();
        let audio = read_wav(path.to_str().unwrap());
        let (plain, plain_ms, _) = live(&audio, false, None);
        let (with, with_ms, took) = live(&audio, true, None);
        println!("== {id}: {} previews, ms {took:.0?}", took.len());
        println!("  stop-to-text: no previews {plain_ms:.0} ms, previews before {with_ms:.0} ms");
        for after in [0, 20, 60, 120, 200] {
            let (aborted, stop_ms, _) = live(&audio, true, Some(after));
            println!("  stop {after} ms into a tail preview: stop-to-text {stop_ms:.0} ms");
            assert_eq!(aborted, plain, "{id}");
        }
        println!("RESULT\t{id}\tequal {}\t{plain}", with == plain);
        assert_eq!(with, plain, "{id}");
    }
}

#[test]
#[ignore = "needs TOOLCRAB_SPEECH_FIXTURES, and loads the CPU / GPU for minutes"]
fn fixture_stop_with_previews() {
    use crate::LangCode;
    use crate::pipeline::{Carry, Policy, preview, transcribe_window};
    use crate::whisper::{Whisper, WhisperVad};
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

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
    let no = AtomicBool::new(false);
    let ms = |t: Instant| t.elapsed().as_secs_f64() * 1000.0;
    let median = |mut v: Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    for path in files {
        let id = path.file_stem().unwrap().to_string_lossy().into_owned();
        let audio = read_wav(path.to_str().unwrap());
        // The live state just before the stop: the final chunks of all but the last second.
        let (mut carry, mut from) = (Carry::default(), 0u32);
        let step = crate::SAMPLE_RATE as usize;
        for t in (1..).map(|k| k * step).take_while(|&t| t < audio.len()) {
            from = transcribe_window(
                &audio[..t],
                0,
                from,
                false,
                &mut carry,
                &mut vad,
                &mut rec,
                &policy,
                &no,
                &mut |_| {},
            )
            .unwrap();
        }
        let tail = &audio[from as usize..];
        let (mut none, mut done, mut aborted, mut abort_ms, mut preview_ms) =
            (vec![], vec![], vec![], vec![], vec![]);
        let mut texts = std::collections::BTreeSet::new();
        for _ in 0..5 {
            for cond in 0..3 {
                // As at a real stop, the encoder last saw other audio than the tail's.
                let other = &audio[..2 * crate::SAMPLE_RATE as usize];
                crate::engine::Recognizer::decode(&mut rec, other, code("en"), &no).unwrap();
                let mut c = carry.clone();
                let started = match cond {
                    0 => Instant::now(),
                    1 => {
                        let t = Instant::now();
                        preview(tail, from, 0, &c, &mut vad, &mut rec, &policy, &no).unwrap();
                        preview_ms.push(ms(t));
                        Instant::now()
                    }
                    _ => {
                        let abort = AtomicBool::new(false);
                        let (r, v, cc, p, a) = (&mut rec, &mut vad, &c, &policy, &abort);
                        std::thread::scope(|s| {
                            let job =
                                s.spawn(move || preview(tail, from, 0, cc, v, r, p, a).unwrap());
                            std::thread::sleep(Duration::from_millis(30));
                            abort.store(true, Ordering::Relaxed);
                            let set = Instant::now();
                            job.join().unwrap();
                            abort_ms.push(ms(set));
                            set
                        })
                    }
                };
                let mut text = Vec::new();
                transcribe_window(
                    &audio,
                    0,
                    from,
                    true,
                    &mut c,
                    &mut vad,
                    &mut rec,
                    &policy,
                    &no,
                    &mut |ch| text.push(ch.text),
                )
                .unwrap();
                [&mut none, &mut done, &mut aborted][cond].push(ms(started));
                texts.insert(text.join(" "));
            }
        }
        println!(
            "STOP\t{id}\ttail {:.1} s\tno preview {:.0} ms\tpreview done {:.0} ms\tpreview aborted {:.0} ms (abort {:.0} ms)\ttail preview {:.0} ms\ttexts {}",
            tail.len() as f64 / f64::from(crate::SAMPLE_RATE),
            median(none),
            median(done),
            median(aborted),
            median(abort_ms),
            median(preview_ms),
            texts.len()
        );
        assert_eq!(texts.len(), 1, "{id}: {texts:?}");
    }
}

#[test]
#[ignore = "needs TOOLCRAB_SPEECH_FIXTURES with noisy/, and loads the CPU / GPU for minutes"]
fn fixture_noisy() {
    use crate::LangCode;
    use crate::engine::Vad;
    use crate::pipeline::{Carry, Policy, preview, transcribe_window};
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
    let only = std::env::var("TOOLCRAB_SPEECH_ONLY").ok();
    let mut files: Vec<_> = std::fs::read_dir(
        dir.join(
            std::env::var("TOOLCRAB_SPEECH_SET")
                .as_deref()
                .unwrap_or("noisy"),
        ),
    )
    .unwrap()
    .map(|e| e.unwrap().path())
    .filter(|p| p.extension().is_some_and(|e| e == "wav"))
    .filter(|p| {
        only.as_ref()
            .is_none_or(|o| p.to_string_lossy().contains(o.as_str()))
    })
    .collect();
    files.sort();
    let step = crate::SAMPLE_RATE as usize;
    let no = AtomicBool::new(false);
    let secs = |s: usize| s as f64 / f64::from(crate::SAMPLE_RATE);
    for path in files {
        let id = path.file_stem().unwrap().to_string_lossy().into_owned();
        let audio = read_wav(path.to_str().unwrap());
        let spans: Vec<String> = vad
            .speech(&audio)
            .unwrap()
            .iter()
            .map(|s| format!("{:.2}-{:.2}", secs(s.start as usize), secs(s.end as usize)))
            .collect();
        println!(
            "== {id} {:.1} s, speech {}",
            secs(audio.len()),
            spans.join(" ")
        );
        let (mut carry, mut from, mut text) = (Carry::default(), 0u32, Vec::new());
        let (mut last_draft, mut drafted) = (String::new(), 0u32);
        for t in (1..).map(|k| k * step).take_while(|&t| t < audio.len()) {
            let before = text.len();
            transcribe_window(
                &audio[..t],
                0,
                from,
                false,
                &mut carry,
                &mut vad,
                &mut rec,
                &policy,
                &no,
                &mut |c| {
                    println!(
                        "  {:5.1} s final {:.2}-{:.2}: {}",
                        secs(t),
                        secs(c.span.start as usize),
                        secs(c.span.end as usize),
                        c.text
                    );
                    text.push(c.text);
                },
            )
            .map(|f| from = f)
            .unwrap();
            if text.len() > before {
                (drafted, last_draft) = (0, String::new());
            }
            let at = &audio[from as usize..t];
            let got = preview(at, from, drafted, &carry, &mut vad, &mut rec, &policy, &no).unwrap();
            if let Some(got) = got {
                drafted = got.speech_to;
                match got.text {
                    Some(t) if t != last_draft && crate::filter::replaces(&last_draft, &t) => {
                        last_draft = t
                    }
                    Some(_) => continue,
                    None => {
                        println!("  {:5.1} s draft dropped", secs(t));
                        continue;
                    }
                }
                println!("  {:5.1} s draft: {last_draft}", secs(t));
            }
        }
        transcribe_window(
            &audio,
            0,
            from,
            true,
            &mut carry,
            &mut vad,
            &mut rec,
            &policy,
            &no,
            &mut |c| {
                println!(
                    "  stop final {:.2}-{:.2}: {}",
                    secs(c.span.start as usize),
                    secs(c.span.end as usize),
                    c.text
                );
                text.push(c.text);
            },
        )
        .unwrap();
        println!("RESULT\t{id}\t{}", text.join(" "));
    }
}

/// What the recognizer makes of a final chunk that holds no speech: what a false span of the
/// speech detector on noise would hand it.
#[test]
#[ignore = "needs TOOLCRAB_SPEECH_FIXTURES with noisy/, and loads the CPU / GPU"]
fn fixture_noise_chunks() {
    use crate::LangCode;
    use crate::engine::Recognizer;
    use crate::filter::clean;
    use crate::whisper::Whisper;
    use std::path::Path;
    use std::sync::atomic::AtomicBool;

    let Ok(dir) = std::env::var("TOOLCRAB_SPEECH_FIXTURES") else {
        eprintln!("skipped: set TOOLCRAB_SPEECH_FIXTURES to the spike folder");
        return;
    };
    let dir = Path::new(&dir);
    let mut rec = Whisper::new(&dir.join("models/ggml-large-v3-turbo-q5_0.bin")).unwrap();
    let mut vad =
        crate::whisper::WhisperVad::new(&dir.join("models/ggml-silero-v5.1.2.bin")).unwrap();
    let no = AtomicBool::new(false);
    let sr = crate::SAMPLE_RATE as usize;
    for name in [
        "only_silence",
        "only_steady",
        "only_fan",
        "only_fan_loud",
        "only_mumble",
    ] {
        let audio = read_wav(dir.join(format!("noisy/{name}.wav")).to_str().unwrap());
        for (from, secs) in [(0, 1), (2, 2), (5, 4)] {
            for lang in ["en", "ru"] {
                let piece = &audio[from * sr..(from + secs) * sr];
                let segments = rec.decode(piece, LangCode(lang.into()), &no).unwrap();
                let speech = crate::engine::Vad::speech(&mut vad, piece).unwrap();
                let kept = crate::filter::heard(&segments, &speech);
                println!(
                    "NOISE\t{name}\t{from}+{secs} s\t{lang}\tdecoded {:?}\tkept {:?}",
                    clean(&segments).0,
                    clean(&kept).0
                );
            }
        }
    }
}

/// One short word between seconds of silence or noise, run as a dictation is: a window growing by
/// 1 s, then the stop. Files named `n_*` hold no speech and must give no text; the rest are
/// counted as kept or lost.
#[test]
#[ignore = "needs TOOLCRAB_SPEECH_FIXTURES and TOOLCRAB_SPEECH_LONE, and loads the CPU / GPU"]
fn fixture_lone_words() {
    use crate::LangCode;
    use crate::pipeline::{Carry, Policy, transcribe_window};
    use crate::whisper::{Whisper, WhisperVad};
    use std::path::Path;
    use std::sync::atomic::AtomicBool;

    let (Ok(dir), Ok(lone)) = (
        std::env::var("TOOLCRAB_SPEECH_FIXTURES"),
        std::env::var("TOOLCRAB_SPEECH_LONE"),
    ) else {
        eprintln!("skipped: set TOOLCRAB_SPEECH_FIXTURES and TOOLCRAB_SPEECH_LONE");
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
    let mut files: Vec<_> = std::fs::read_dir(&lone)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "wav"))
        .collect();
    files.sort();
    let no = AtomicBool::new(false);
    let step = crate::SAMPLE_RATE as usize;
    let (mut words, mut kept, mut invented) = (0, 0, Vec::new());
    for path in files {
        let id = path.file_stem().unwrap().to_string_lossy().into_owned();
        let audio = read_wav(path.to_str().unwrap());
        let (mut carry, mut from, mut text) = (Carry::default(), 0u32, Vec::new());
        let ends = (1..).map(|k| k * step).take_while(|&t| t < audio.len());
        for (t, last) in ends.map(|t| (t, false)).chain([(audio.len(), true)]) {
            from = transcribe_window(
                &audio[..t],
                0,
                from,
                last,
                &mut carry,
                &mut vad,
                &mut rec,
                &policy,
                &no,
                &mut |c| text.push(c.text),
            )
            .unwrap();
        }
        let text = text.join(" ");
        println!("LONE\t{id}\t{text}");
        if id.starts_with("n_") {
            if !text.is_empty() {
                invented.push(id);
            }
        } else {
            words += 1;
            kept += usize::from(!text.is_empty());
        }
    }
    println!("kept {kept} of {words} words");
    assert!(invented.is_empty(), "text from no speech: {invented:?}");
}

#[test]
fn a_cpu_decode_takes_half_the_logical_cores_from_one_to_eight() {
    for (cores, want) in [
        (0, 1),
        (1, 1),
        (2, 1),
        (3, 2),
        (4, 2),
        (8, 4),
        (15, 8),
        (16, 8),
        (17, 8),
        (64, 8),
    ] {
        assert_eq!(crate::cpu_threads(cores), want, "{cores} cores");
    }
    assert!((1..=8).contains(&crate::cpu_threads_here()));
}
