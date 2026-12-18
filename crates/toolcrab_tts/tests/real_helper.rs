//! `ProcessEngine` with the real helper and model, opt-in: set `TOOLCRAB_TTS_HELPER` (the built
//! `toolcrab-tts`), `TOOLCRAB_TTS_MODEL`, `TOOLCRAB_TTS_CODEC` (the two `.gguf` files),
//! `TOOLCRAB_TTS_VOICE` (a `.rvq`) and `TOOLCRAB_TTS_VOICE_TEXT` (its transcript file). Without
//! them the test passes without running.
//!
//! A load of a missing model fails with the helper's line. One load: a short unit, then a long one
//! cancelled mid-synthesis (the time from cancel to return is printed). A second test speaks in an
//! embedded voice written out by `voices`; it needs only the helper, model and codec.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use toolcrab_tts::{Engine, Error, LoadOptions, ProcessEngine, Unit, Voice, voices};

#[test]
fn speaks_in_an_embedded_voice() {
    let env = |name: &str| std::env::var(name).ok();
    let (Some(helper), Some(model), Some(codec)) = (
        env("TOOLCRAB_TTS_HELPER"),
        env("TOOLCRAB_TTS_MODEL"),
        env("TOOLCRAB_TTS_CODEC"),
    ) else {
        eprintln!("skipped: TOOLCRAB_TTS_HELPER / _MODEL / _CODEC not set");
        return;
    };
    let dir = std::env::temp_dir().join(format!("toolcrab-tts-real-voice-{}", std::process::id()));
    let voice = voices::voice("ru-m2").unwrap().write_to(&dir).unwrap();
    let engine = ProcessEngine::new(helper.into());
    let loaded = engine
        .load(
            Path::new(&model),
            Path::new(&codec),
            &LoadOptions::default(),
        )
        .unwrap();
    let unit = Unit {
        duration: Some(2.0),
        ..Unit::new("Добрый вечер, это проверка.", voice)
    };
    let mut pcm = Vec::new();
    let total = engine
        .speak(
            &loaded,
            &unit,
            &mut |p| pcm.extend_from_slice(p),
            &AtomicBool::new(false),
        )
        .unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(total, 48_000);
    assert_eq!(pcm.len(), 48_000);
    assert!(
        pcm.iter().any(|&s| s.unsigned_abs() > 1000),
        "silent output"
    );
}

#[test]
fn speaks_a_unit_and_stops_a_long_one() {
    let env = |name: &str| std::env::var(name).ok();
    let (Some(helper), Some(model), Some(codec), Some(voice), Some(voice_text)) = (
        env("TOOLCRAB_TTS_HELPER"),
        env("TOOLCRAB_TTS_MODEL"),
        env("TOOLCRAB_TTS_CODEC"),
        env("TOOLCRAB_TTS_VOICE"),
        env("TOOLCRAB_TTS_VOICE_TEXT"),
    ) else {
        eprintln!("skipped: TOOLCRAB_TTS_HELPER / _MODEL / _CODEC / _VOICE / _VOICE_TEXT not set");
        return;
    };
    let voice = Voice {
        path: voice.into(),
        text: std::fs::read_to_string(voice_text)
            .unwrap()
            .trim_end()
            .to_owned(),
    };
    let engine = ProcessEngine::new(helper.into());
    let missing = engine.load(
        Path::new("/nonexistent/model.gguf"),
        Path::new(&codec),
        &LoadOptions::default(),
    );
    let Err(Error::LoadFailed(why)) = missing else {
        panic!("{missing:?}");
    };
    assert!(why.contains(": toolcrab-tts:"), "{why}");

    let started = Instant::now();
    let loaded = engine
        .load(
            Path::new(&model),
            Path::new(&codec),
            &LoadOptions::default(),
        )
        .unwrap();
    eprintln!("load: {:?}", started.elapsed());

    let short = Unit {
        duration: Some(3.0),
        steps: 32,
        seed: 3,
        ..Unit::new("Привіт! Це перевірка голосу.", voice.clone())
    };
    let mut pcm = Vec::new();
    let started = Instant::now();
    let total = engine
        .speak(
            &loaded,
            &short,
            &mut |p| pcm.extend_from_slice(p),
            &AtomicBool::new(false),
        )
        .unwrap();
    eprintln!("short unit: {:?}", started.elapsed());
    assert_eq!(total, 72_000);
    assert_eq!(pcm.len(), 72_000);
    assert!(
        pcm.iter().any(|&s| s.unsigned_abs() > 1000),
        "silent output"
    );

    let long = Unit {
        duration: Some(25.0),
        ..Unit::new("Це довгий текст для перевірки зупинки. ".repeat(10), voice)
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let setter = thread::spawn(move || {
        thread::sleep(Duration::from_millis(1500));
        flag.store(true, Ordering::SeqCst);
        Instant::now()
    });
    let mut heard = 0;
    let result = engine.speak(&loaded, &long, &mut |p| heard += p.len(), &cancel);
    let returned = Instant::now();
    let set = setter.join().unwrap();
    eprintln!(
        "cancel to return: {:?}",
        returned.saturating_duration_since(set)
    );
    assert_eq!(result, Err(Error::Cancelled), "the long unit ended first");
    assert_eq!(heard, 0);
    assert!(!engine.is_alive(&loaded));
}
