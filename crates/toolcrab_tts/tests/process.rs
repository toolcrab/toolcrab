//! `ProcessEngine` against the scripted helper (`testing/fake_helper.rs`): the `Ready` frame,
//! replies, errors, broken streams, death, Stop, a stderr flood, and the helper reaped after a
//! death, a Stop and a drop, and the holder ending it on unload.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use toolcrab_engine_kit::Keep;
use toolcrab_tts::engine::MAX_TEXT_CHARS;
use toolcrab_tts::hold::Loads;
use toolcrab_tts::{
    Engine, Error, LoadOptions, ModelFiles, ProcessEngine, ProcessLoaded, SpeechHolder, Unit, Voice,
};

fn engine() -> ProcessEngine {
    ProcessEngine::new(env!("CARGO_BIN_EXE_toolcrab-tts-fake-helper").into())
        .with_load_timeout(Duration::from_secs(20))
}

fn load(engine: &ProcessEngine, model: &str) -> toolcrab_tts::Result<ProcessLoaded> {
    engine.load(
        Path::new(model),
        Path::new("codec.gguf"),
        &LoadOptions { threads: Some(2) },
    )
}

fn unit(text: &str, duration: Option<f64>) -> Unit {
    Unit {
        duration,
        ..Unit::new(
            text,
            Voice {
                path: "/voices/uk.rvq".into(),
                text: "Привіт.".into(),
            },
        )
    }
}

fn speak(
    engine: &ProcessEngine,
    model: &ProcessLoaded,
    unit: &Unit,
    cancel: &AtomicBool,
) -> (Vec<usize>, toolcrab_tts::Result<usize>) {
    let mut pieces = Vec::new();
    let result = engine.speak(model, unit, &mut |pcm| pieces.push(pcm.len()), cancel);
    (pieces, result)
}

/// True once no process has this id: it exited and was reaped.
fn gone(pid: u32) -> bool {
    #[cfg(unix)]
    {
        !std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    }
    #[cfg(windows)]
    {
        let out = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .output()
            .unwrap();
        !String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
    }
}

/// Polls `is_alive` until it is false and the helper is reaped; the reap may lag the first false.
fn await_reaped(engine: &ProcessEngine, model: &ProcessLoaded) {
    let started = Instant::now();
    while engine.is_alive(model) || !gone(model.pid()) {
        assert!(started.elapsed() < Duration::from_secs(5), "still alive");
        thread::sleep(Duration::from_millis(10));
    }
}

fn no() -> AtomicBool {
    AtomicBool::new(false)
}

#[test]
fn a_unit_streams_its_audio_in_frames() {
    let engine = engine();
    let model = load(&engine, "ok").unwrap();
    assert!(engine.is_alive(&model));
    let (pieces, result) = speak(&engine, &model, &unit("Привіт!", Some(2.5)), &no());
    assert_eq!(result, Ok(60_000));
    assert_eq!(pieces, [24_000, 24_000, 12_000]);
    let (_, result) = speak(&engine, &model, &unit("Ще.", None), &no());
    assert_eq!(result, Ok(100));
    assert!(engine.is_alive(&model));
}

#[test]
fn an_error_end_keeps_the_helper_and_the_next_unit_works() {
    let engine = engine();
    let model = load(&engine, "ok").unwrap();
    let (pieces, result) = speak(&engine, &model, &unit("error", Some(1.0)), &no());
    assert!(pieces.is_empty());
    assert_eq!(result, Err(Error::BadRequest("fake error".into())));
    assert!(engine.is_alive(&model));
    assert_eq!(
        speak(&engine, &model, &unit("ok", Some(1.0)), &no()).1,
        Ok(24_000)
    );
}

#[test]
fn a_unit_outside_the_limits_fails_before_the_helper() {
    let engine = engine();
    let model = load(&engine, "ok").unwrap();
    let long = unit(&"ї".repeat(MAX_TEXT_CHARS + 1), None);
    assert!(matches!(
        speak(&engine, &model, &long, &no()).1,
        Err(Error::BadRequest(_))
    ));
    assert_eq!(
        speak(&engine, &model, &unit("ok", Some(0.5)), &no()).1,
        Ok(12_000)
    );
}

#[test]
fn a_helper_that_dies_mid_unit_is_reported_and_reaped() {
    let engine = engine();
    let model = load(&engine, "ok").unwrap();
    let pid = model.pid();
    let (pieces, result) = speak(&engine, &model, &unit("die", Some(2.0)), &no());
    assert_eq!(pieces, [24_000]);
    let Err(Error::HelperDied(why)) = result else {
        panic!("{result:?}");
    };
    assert!(
        why.contains('3') && why.ends_with("): toolcrab-tts: fake death mid-unit"),
        "{why}"
    );
    assert!(!engine.is_alive(&model));
    assert!(gone(pid));
    assert_eq!(
        speak(&engine, &model, &unit("ok", None), &no()).1,
        Err(Error::NotLoaded)
    );
}

#[test]
fn cancel_while_the_helper_hangs_kills_it_at_once() {
    let engine = engine();
    let model = load(&engine, "ok").unwrap();
    let pid = model.pid();
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let setter = thread::spawn(move || {
        thread::sleep(Duration::from_millis(200));
        flag.store(true, Ordering::SeqCst);
        Instant::now()
    });
    let (_, result) = speak(&engine, &model, &unit("hang", None), &cancel);
    let returned = Instant::now();
    let set = setter.join().unwrap();
    let took = returned.duration_since(set);
    eprintln!("cancel to return: {took:?}");
    assert_eq!(result, Err(Error::Cancelled));
    assert!(took < Duration::from_millis(500), "{took:?}");
    assert!(gone(pid));
    assert!(!engine.is_alive(&model));
}

#[test]
fn cancel_from_a_thread_that_drops_its_handle_leaves_no_process() {
    let engine = Arc::new(engine());
    let model = Arc::new(load(&engine, "ok").unwrap());
    let pid = model.pid();
    let cancel = Arc::new(AtomicBool::new(false));
    let speaker = {
        let (engine, model, cancel) = (engine.clone(), model.clone(), cancel.clone());
        thread::spawn(move || speak(&engine, &model, &unit("hang", None), &cancel).1)
    };
    thread::sleep(Duration::from_millis(100));
    cancel.store(true, Ordering::SeqCst);
    drop(model);
    assert_eq!(speaker.join().unwrap(), Err(Error::Cancelled));
    assert!(gone(pid));
}

#[test]
fn a_stderr_flood_does_not_stall_the_helper() {
    let engine = engine();
    let model = load(&engine, "flood").unwrap();
    for _ in 0..3 {
        assert_eq!(
            speak(&engine, &model, &unit("ok", Some(1.0)), &no()).1,
            Ok(24_000)
        );
    }
}

#[test]
fn drop_kills_and_reaps_the_helper() {
    let engine = engine();
    let model = load(&engine, "ok").unwrap();
    let pid = model.pid();
    assert!(!gone(pid));
    drop(model);
    assert!(gone(pid));
}

#[test]
fn a_failed_load_reports_the_helpers_line() {
    let Err(Error::LoadFailed(why)) = load(&engine(), "load-fail") else {
        panic!("loaded");
    };
    assert!(
        why.ends_with("): toolcrab-tts: cannot load the model: fake failure"),
        "{why}"
    );
}

#[test]
fn a_helper_that_never_gets_ready_is_killed_at_the_timeout() {
    let engine = engine().with_load_timeout(Duration::from_millis(300));
    let started = Instant::now();
    let Err(Error::LoadFailed(why)) = load(&engine, "stall") else {
        panic!("loaded");
    };
    assert!(why.contains("not ready"), "{why}");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_missing_helper_is_named() {
    let path = Path::new("/nonexistent/toolcrab-tts");
    let engine = ProcessEngine::new(path.into());
    assert_eq!(
        load(&engine, "ok").unwrap_err(),
        Error::HelperMissing(path.into())
    );
}

#[test]
fn a_helper_that_dies_while_idle_is_reaped_and_its_end_reported() {
    let engine = engine();
    let model = load(&engine, "idle-die").unwrap();
    await_reaped(&engine, &model);
    let result = speak(&engine, &model, &unit("ok", None), &no()).1;
    let Err(Error::HelperDied(why)) = result else {
        panic!("{result:?}");
    };
    assert!(
        why.contains('4') && why.ends_with("): toolcrab-tts: fake idle death"),
        "{why}"
    );
    assert_eq!(
        speak(&engine, &model, &unit("ok", None), &no()).1,
        Err(Error::NotLoaded)
    );
}

#[test]
fn a_helper_that_dies_between_units_reports_its_last_line_at_the_next_unit() {
    let engine = engine();
    let model = load(&engine, "ok").unwrap();
    assert_eq!(
        speak(&engine, &model, &unit("log", Some(1.0)), &no()).1,
        Ok(24_000)
    );
    assert_eq!(
        speak(&engine, &model, &unit("quit", Some(0.5)), &no()).1,
        Ok(12_000)
    );
    await_reaped(&engine, &model);
    let result = speak(&engine, &model, &unit("ok", None), &no()).1;
    let Err(Error::HelperDied(why)) = result else {
        panic!("{result:?}");
    };
    assert!(
        why.contains('5') && why.ends_with("): toolcrab-tts: fake death after a unit"),
        "{why}"
    );
}

#[test]
fn a_dead_helper_whose_output_stays_open_is_reported_with_its_last_line() {
    let engine = engine();
    let model = load(&engine, "orphan").unwrap();
    await_reaped(&engine, &model);
    let result = speak(&engine, &model, &unit("ok", None), &no()).1;
    let Err(Error::HelperDied(why)) = result else {
        panic!("{result:?}");
    };
    let (head, holder) = why
        .rsplit_once("): toolcrab-tts: fake death, stdout held by ")
        .unwrap_or_else(|| panic!("{why}"));
    assert!(
        head.starts_with("the helper exited (") && head.contains('7'),
        "{why}"
    );
    let holder: u32 = holder.parse().unwrap();
    let started = Instant::now();
    while !gone(holder) {
        assert!(started.elapsed() < Duration::from_secs(10), "{holder} left");
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_silent_death_does_not_report_a_line_of_an_earlier_unit() {
    let engine = engine();
    let model = load(&engine, "ok").unwrap();
    assert_eq!(
        speak(&engine, &model, &unit("log", Some(2.0)), &no()).1,
        Ok(48_000)
    );
    let (pieces, result) = speak(&engine, &model, &unit("die-silent", Some(1.0)), &no());
    assert_eq!(pieces, [24_000]);
    let Err(Error::HelperDied(why)) = result else {
        panic!("{result:?}");
    };
    assert!(why.contains('6') && why.ends_with(')'), "{why}");
    assert!(!why.contains("fake log"), "{why}");
}

#[test]
fn a_ready_frame_after_the_load_breaks_the_stream() {
    let engine = engine();
    let model = load(&engine, "ready-twice").unwrap();
    let pid = model.pid();
    let result = speak(&engine, &model, &unit("ok", None), &no()).1;
    assert!(matches!(result, Err(Error::HelperDied(_))), "{result:?}");
    assert!(gone(pid));
}

#[test]
fn an_over_long_frame_kills_the_helper_without_allocating_it() {
    let engine = engine();
    let model = load(&engine, "ok").unwrap();
    let pid = model.pid();
    let result = speak(&engine, &model, &unit("huge", None), &no()).1;
    let Err(Error::HelperDied(why)) = result else {
        panic!("{result:?}");
    };
    assert!(why.contains("too long"), "{why}");
    assert!(gone(pid));
}

#[test]
fn a_panic_in_on_audio_stops_the_helper() {
    let engine = engine();
    let model = load(&engine, "ok").unwrap();
    let pid = model.pid();
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        engine.speak(
            &model,
            &unit("ok", Some(3.0)),
            &mut |_: &[i16]| panic!("listener"),
            &no(),
        )
    }));
    assert!(panicked.is_err());
    assert!(!engine.is_alive(&model));
    assert!(gone(pid));
    assert_eq!(
        speak(&engine, &model, &unit("ok", Some(1.0)), &no()).1,
        Err(Error::NotLoaded)
    );
}

#[test]
fn a_cancel_set_before_speak_returns_without_waiting_for_a_busy_helper() {
    let engine = Arc::new(engine());
    let model = Arc::new(load(&engine, "ok").unwrap());
    let pid = model.pid();
    let busy = {
        let (engine, model) = (engine.clone(), model.clone());
        thread::spawn(move || speak(&engine, &model, &unit("hang", None), &no()).1)
    };
    thread::sleep(Duration::from_millis(100));
    let started = Instant::now();
    let result = speak(&engine, &model, &unit("ok", None), &AtomicBool::new(true)).1;
    assert_eq!(result, Err(Error::Cancelled));
    assert!(started.elapsed() < Duration::from_millis(500));
    assert!(matches!(busy.join().unwrap(), Err(Error::HelperDied(_))));
    assert!(gone(pid));
}

#[test]
fn an_unbounded_load_timeout_works() {
    let engine = engine().with_load_timeout(Duration::MAX);
    let model = load(&engine, "ok").unwrap();
    assert_eq!(
        speak(&engine, &model, &unit("ok", Some(0.5)), &no()).1,
        Ok(12_000)
    );
}

#[test]
fn the_holder_ends_the_helper_on_unload_and_starts_a_new_one_for_the_next_unit() {
    struct Still;
    impl toolcrab_engine_kit::Clock for Still {
        fn now_ms(&self) -> u64 {
            0
        }
    }
    let holder =
        SpeechHolder::<ProcessEngine>::start(Loads(engine()), Arc::new(Still), "test-speech")
            .unwrap();
    let files = ModelFiles {
        model: "ok".into(),
        codec: "codec.gguf".into(),
        options: LoadOptions { threads: Some(2) },
    };
    holder.configure(files.clone(), Keep::WhileRunning);
    let pid = || holder.run(&no(), |model| Ok(model.pid())).unwrap();
    let first = pid();
    assert_eq!(
        toolcrab_tts::speak(&holder, &unit("ok", Some(0.5)), &mut |_| {}, &no()),
        Ok(12_000)
    );
    assert_eq!(pid(), first, "kept between units");
    holder.configure(files, Keep::AtOnce);
    assert_eq!(holder.state().loaded, None);
    assert!(gone(first), "the unload ended the helper");
    let second = pid();
    assert_ne!(second, first);
    assert!(gone(second), "at once: ended right after the unit");
}
