//! `ProcessEngine` against the scripted helper (`testing/fake_helper.rs`): the `Ready` frame,
//! replies, errors, broken streams, death, Stop (the helper kept, the rest of the unit dropped), a
//! stderr flood, the helper reaped after a death and a drop, and the holder ending it on unload.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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

/// Speaks `unit`, setting the cancel flag in `on_audio` at its `at`-th piece (from 1): the
/// pieces and the result.
fn speak_cancelled_at(
    engine: &ProcessEngine,
    model: &ProcessLoaded,
    unit: &Unit,
    at: usize,
) -> (Vec<usize>, toolcrab_tts::Result<usize>) {
    let cancel = no();
    let mut pieces = Vec::new();
    let result = engine.speak(
        model,
        unit,
        &mut |pcm| {
            pieces.push(pcm.len());
            if pieces.len() == at {
                cancel.store(true, Ordering::SeqCst);
            }
        },
        &cancel,
    );
    (pieces, result)
}

/// A holder over the fake helper with model `ok`, kept while running.
fn holder() -> (Arc<SpeechHolder<ProcessEngine>>, ModelFiles) {
    holder_of(engine())
}

fn holder_of(engine: ProcessEngine) -> (Arc<SpeechHolder<ProcessEngine>>, ModelFiles) {
    struct Still;
    impl toolcrab_engine_kit::Clock for Still {
        fn now_ms(&self) -> u64 {
            0
        }
    }
    let holder =
        SpeechHolder::<ProcessEngine>::start(Loads(engine), Arc::new(Still), "test-speech")
            .unwrap();
    let files = ModelFiles {
        model: "ok".into(),
        codec: "codec.gguf".into(),
        options: LoadOptions { threads: Some(2) },
    };
    holder.configure(files.clone(), Keep::WhileRunning);
    (holder, files)
}

fn held_pid(holder: &SpeechHolder<ProcessEngine>) -> u32 {
    holder.run(&no(), |model| Ok(model.pid())).unwrap()
}

/// `toolcrab_tts::speak` with the cancel flag set in `on_audio` at its first piece.
fn held_cancelled(holder: &SpeechHolder<ProcessEngine>, text: &str) -> toolcrab_tts::Result<usize> {
    let cancel = no();
    toolcrab_tts::speak(
        holder,
        &unit(text, None),
        &mut |_| cancel.store(true, Ordering::SeqCst),
        &cancel,
    )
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

/// Waits until `holder` has no model in memory; its unloading thread may still be at the unload
/// when the call that set the new keep time returns.
fn await_unloaded(holder: &SpeechHolder<ProcessEngine>) {
    let started = Instant::now();
    while holder.state().loaded.is_some() {
        assert!(started.elapsed() < Duration::from_secs(5), "still loaded");
        thread::sleep(Duration::from_millis(10));
    }
}

fn no() -> AtomicBool {
    AtomicBool::new(false)
}

/// The numbers of the fake helper's `UNIT_LOG`, none of which may leave the engine.
const UNIT_NUMBERS: [&str; 7] = ["917", "451", "466", "812", "93", "3.72", "0.218"];

/// `why` holds nothing of the helper's log of a unit.
fn tells_no_size(why: &str) {
    for told in ["c_len", "[Perf]", "[TTS]"].into_iter().chain(UNIT_NUMBERS) {
        assert!(!why.contains(told), "{told} in {why}");
    }
}

/// Every log line of this test binary, as written.
static LOGGED: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Capture;

impl log::Log for Capture {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, record: &log::Record) {
        LOGGED
            .lock()
            .unwrap()
            .push(format!("{}: {}", record.target(), record.args()));
    }
    fn flush(&self) {}
}

fn capture_logs() {
    static CAPTURE: Capture = Capture;
    if log::set_logger(&CAPTURE).is_ok() {
        log::set_max_level(log::LevelFilter::Trace);
    }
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
        why.starts_with("the helper closed its output (")
            && why.contains('3')
            && why.ends_with(')'),
        "{why}"
    );
    tells_no_size(&why);
    assert!(!engine.is_alive(&model));
    assert!(gone(pid));
    assert_eq!(
        speak(&engine, &model, &unit("ok", None), &no()).1,
        Err(Error::NotLoaded)
    );
}

#[test]
fn cancel_while_the_helper_hangs_returns_at_once_and_keeps_it() {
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
    assert!(engine.is_alive(&model));
    assert!(!gone(pid));
    drop(model);
    assert!(gone(pid));
}

#[test]
fn a_cancel_mid_unit_keeps_the_helper_and_the_next_unit_hears_none_of_the_rest() {
    let engine = engine();
    let model = load(&engine, "ok").unwrap();
    let pid = model.pid();
    let (pieces, result) = speak_cancelled_at(&engine, &model, &unit("slow", None), 1);
    assert_eq!(result, Err(Error::Cancelled));
    assert_eq!(pieces, [100], "no piece after the cancel");
    assert!(engine.is_alive(&model));
    let (pieces, result) = speak(&engine, &model, &unit("ok", Some(1.0)), &no());
    assert_eq!(result, Ok(24_000));
    assert_eq!(
        pieces,
        [24_000],
        "none of the slow unit's last three pieces"
    );
    assert_eq!(model.pid(), pid);
    assert!(engine.is_alive(&model) && !gone(pid));
}

#[test]
fn a_cancel_at_the_last_piece_leaves_only_the_end_to_drop() {
    let engine = engine();
    let model = load(&engine, "ok").unwrap();
    let (pieces, result) = speak_cancelled_at(&engine, &model, &unit("slow", None), 4);
    assert_eq!(result, Err(Error::Cancelled));
    assert_eq!(pieces, [100; 4]);
    assert_eq!(
        speak(&engine, &model, &unit("error", None), &no()),
        (vec![], Err(Error::BadRequest("fake error".into()))),
        "the slow unit's End is not taken for this one's"
    );
    assert_eq!(
        speak(&engine, &model, &unit("ok", Some(0.5)), &no()),
        (vec![12_000], Ok(12_000))
    );
    assert!(engine.is_alive(&model));
}

#[test]
fn a_cancel_while_the_rest_drains_returns_at_once_and_the_next_unit_is_spoken() {
    let (holder, files) = holder_of(
        engine()
            .with_unit_timeout(Duration::from_secs(3))
            .with_drain_cap(Duration::from_secs(600)),
    );
    let first = held_pid(&holder);
    assert_eq!(held_cancelled(&holder, "stall-mid"), Err(Error::Cancelled));
    let say = |cancel: &AtomicBool| {
        toolcrab_tts::speak(&holder, &unit("ok", Some(0.5)), &mut |_| {}, cancel)
    };
    assert_eq!(
        say(&AtomicBool::new(true)),
        Err(Error::Cancelled),
        "a cancel set before the call"
    );
    let cancel = Arc::new(AtomicBool::new(false));
    let started = Instant::now();
    let result = thread::scope(|scope| {
        let flag = cancel.clone();
        let holder = &holder;
        scope.spawn(move || {
            while !holder.state().busy {
                thread::yield_now();
            }
            flag.store(true, Ordering::SeqCst);
        });
        say(&cancel)
    });
    assert_eq!(result, Err(Error::Cancelled), "during the drain");
    assert!(started.elapsed() <= Duration::from_secs(2));
    assert_eq!(holder.state().loaded, Some(files), "kept");
    assert_eq!(held_pid(&holder), first, "the same helper");
    assert_eq!(say(&no()), Ok(12_000));
    assert_ne!(held_pid(&holder), first, "a new helper");
    assert!(gone(first));
}

#[test]
fn a_helper_that_stalls_in_the_rest_of_a_cancelled_unit_is_replaced_at_the_drain_cap() {
    let (holder, _) = holder_of(engine().with_drain_cap(Duration::from_millis(300)));
    let first = held_pid(&holder);
    assert_eq!(held_cancelled(&holder, "stall-mid"), Err(Error::Cancelled));
    let called = Instant::now();
    let (mut began, mut pieces) = (Vec::new(), Vec::new());
    let result = toolcrab_tts::speak_with_start(
        &holder,
        &unit("ok", Some(0.5)),
        &mut || began.push(called.elapsed()),
        &mut |pcm| pieces.push(pcm.len()),
        &no(),
    );
    assert_eq!((pieces, result), (vec![12_000], Ok(12_000)));
    assert_eq!(began.len(), 1, "started once, on the new helper");
    assert!(began[0] >= Duration::from_millis(300), "after the cap");
    assert_ne!(held_pid(&holder), first, "a new helper");
    assert!(gone(first), "killed and reaped");
}

#[test]
fn a_helper_that_stalls_in_the_rest_of_a_cancelled_unit_is_killed_at_the_unit_timeout() {
    let engine = engine().with_unit_timeout(Duration::from_millis(300));
    assert!(toolcrab_tts::process::DRAIN_CAP > Duration::from_millis(300));
    let model = load(&engine, "ok").unwrap();
    let pid = model.pid();
    let (pieces, result) = speak_cancelled_at(&engine, &model, &unit("stall-mid", None), 1);
    assert_eq!((pieces, result), (vec![100], Err(Error::Cancelled)));
    assert!(engine.is_alive(&model));
    let (pieces, result) = speak(&engine, &model, &unit("ok", Some(1.0)), &no());
    assert!(pieces.is_empty());
    let Err(Error::GivenUpDied(why)) = result else {
        panic!("{result:?}");
    };
    assert!(
        why.contains("no sound from the helper within 0.3 s"),
        "{why}"
    );
    assert!(gone(pid), "killed and reaped");
    assert_eq!(
        speak(&engine, &model, &unit("ok", None), &no()).1,
        Err(Error::NotLoaded)
    );
}

#[test]
fn a_cancel_mid_unit_keeps_the_held_helper_until_the_unload() {
    let (holder, files) = holder();
    let first = held_pid(&holder);
    assert_eq!(held_cancelled(&holder, "slow"), Err(Error::Cancelled));
    assert_eq!(holder.state().loaded, Some(files.clone()), "kept");
    assert_eq!(held_pid(&holder), first, "the same helper");
    assert_eq!(
        toolcrab_tts::speak(&holder, &unit("ok", Some(0.5)), &mut |_| {}, &no()),
        Ok(12_000)
    );
    assert_eq!(held_cancelled(&holder, "slow"), Err(Error::Cancelled));
    holder.configure(files, Keep::AtOnce);
    await_unloaded(&holder);
    assert!(
        gone(first),
        "the unload ended the helper with a unit left to drop"
    );
}

#[test]
fn a_helper_that_dies_in_the_rest_of_a_cancelled_unit_is_replaced_for_the_next_unit() {
    let (holder, _) = holder();
    let first = held_pid(&holder);
    assert_eq!(held_cancelled(&holder, "die-mid"), Err(Error::Cancelled));
    let mut pieces = Vec::new();
    let result = toolcrab_tts::speak(
        &holder,
        &unit("ok", Some(0.5)),
        &mut |pcm| pieces.push(pcm.len()),
        &no(),
    );
    assert_eq!((pieces, result), (vec![12_000], Ok(12_000)));
    assert!(gone(first));
    assert_ne!(held_pid(&holder), first, "a new helper");
}

#[test]
fn a_death_in_the_drain_is_given_up_died_with_its_exit_status() {
    let engine = engine();
    let model = load(&engine, "ok").unwrap();
    let (_, result) = speak_cancelled_at(&engine, &model, &unit("die-mid", None), 1);
    assert_eq!(result, Err(Error::Cancelled));
    let (pieces, result) = speak(&engine, &model, &unit("ok", None), &no());
    assert!(pieces.is_empty());
    let Err(Error::GivenUpDied(why)) = result else {
        panic!("{result:?}");
    };
    assert!(why.contains('9') && why.ends_with(')'), "{why}");
    assert!(gone(model.pid()));
    assert_eq!(
        speak(&engine, &model, &unit("ok", None), &no()).1,
        Err(Error::NotLoaded)
    );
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

#[cfg(unix)]
#[test]
fn a_helper_that_may_not_run_keeps_the_kind_of_the_refusal() {
    let path = std::env::temp_dir().join(format!("toolcrab-tts-no-run-{}", std::process::id()));
    std::fs::write(&path, "not a program").unwrap();
    let refused = load(&ProcessEngine::new(path.clone()), "ok").unwrap_err();
    std::fs::remove_file(&path).unwrap();
    let Error::Io { kind, reason } = &refused else {
        panic!("{refused:?}");
    };
    assert_eq!(*kind, std::io::ErrorKind::PermissionDenied);
    assert!(reason.contains(path.to_str().unwrap()), "{reason}");
    assert!(refused.to_string().ends_with(reason), "{refused}");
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
    assert!(why.contains('4') && why.ends_with(')'), "{why}");
    assert!(
        !why.contains("fake idle death"),
        "no line after the load: {why}"
    );
    assert_eq!(
        speak(&engine, &model, &unit("ok", None), &no()).1,
        Err(Error::NotLoaded)
    );
}

#[test]
fn a_helper_that_dies_between_units_reports_its_end_at_the_next_unit() {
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
    assert!(why.contains('5') && why.ends_with(')'), "{why}");
    assert!(!why.contains("fake death"), "{why}");
    tells_no_size(&why);
}

#[test]
fn a_dead_helper_whose_output_stays_open_is_reported_and_its_copy_ends() {
    let engine = engine();
    let model = load(&engine, "orphan").unwrap();
    await_reaped(&engine, &model);
    let result = speak(&engine, &model, &unit("ok", None), &no()).1;
    let Err(Error::HelperDied(why)) = result else {
        panic!("{result:?}");
    };
    assert!(
        why.starts_with("the helper exited (") && why.contains('7') && why.ends_with(')'),
        "{why}"
    );
    let told = std::env::temp_dir().join(format!("toolcrab-tts-fake-orphan-{}", model.pid()));
    let holder: u32 = std::fs::read_to_string(&told).unwrap().parse().unwrap();
    let _ = std::fs::remove_file(told);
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
    tells_no_size(&why);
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
fn a_cancel_set_before_speak_returns_without_waiting_for_a_busy_helper_nor_ending_it() {
    let engine = Arc::new(engine().with_unit_timeout(Duration::from_secs(2)));
    let model = Arc::new(load(&engine, "ok").unwrap());
    let pid = model.pid();
    let (heard, sound) = std::sync::mpsc::channel();
    let busy = {
        let (engine, model) = (engine.clone(), model.clone());
        thread::spawn(move || {
            engine.speak(
                &model,
                &unit("stall-mid", None),
                &mut |_| {
                    let _ = heard.send(());
                },
                &no(),
            )
        })
    };
    sound.recv().unwrap();
    let started = Instant::now();
    let result = speak(&engine, &model, &unit("ok", None), &AtomicBool::new(true)).1;
    assert_eq!(result, Err(Error::Cancelled));
    assert!(started.elapsed() < Duration::from_millis(500));
    assert!(engine.is_alive(&model), "nothing of it reached the helper");
    let busy = busy.join().unwrap();
    assert!(
        matches!(&busy, Err(Error::HelperDied(why)) if why.contains("within 2 s")),
        "the busy unit ran to its own timeout: {busy:?}"
    );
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
    let (holder, files) = holder();
    let pid = || held_pid(&holder);
    let first = pid();
    assert_eq!(
        toolcrab_tts::speak(&holder, &unit("ok", Some(0.5)), &mut |_| {}, &no()),
        Ok(12_000)
    );
    assert_eq!(pid(), first, "kept between units");
    holder.configure(files, Keep::AtOnce);
    await_unloaded(&holder);
    assert!(gone(first), "the unload ended the helper");
    let second = pid();
    assert_ne!(second, first);
    assert!(gone(second), "at once: ended right after the unit");
}

#[test]
fn the_helpers_log_of_a_unit_reaches_no_log_line_and_no_error() {
    capture_logs();
    let failed = load(&engine(), "load-fail").unwrap_err().to_string();
    let load_line = "toolcrab_tts::helper: toolcrab-tts: cannot load the model: fake failure";
    assert!(
        LOGGED.lock().unwrap().iter().any(|line| line == load_line),
        "the load is logged: {failed}"
    );
    let engine = engine();
    let model = load(&engine, "ok").unwrap();
    // The 2 MiB after the unit's lines make the reply wait until they were drained.
    assert_eq!(
        speak(&engine, &model, &unit("log", Some(1.0)), &no()).1,
        Ok(24_000)
    );
    let died = speak(&engine, &model, &unit("die", Some(1.0)), &no()).1;
    let Err(died) = died else { panic!("{died:?}") };
    tells_no_size(&died.to_string());
    for line in LOGGED.lock().unwrap().iter() {
        tells_no_size(line);
    }
}

#[test]
fn a_helper_that_hangs_is_killed_after_the_unit_timeout_with_no_frame() {
    let engine = engine().with_unit_timeout(Duration::from_millis(300));
    let model = load(&engine, "ok").unwrap();
    let pid = model.pid();
    assert_eq!(
        speak(&engine, &model, &unit("ok", Some(0.5)), &no()).1,
        Ok(12_000),
        "a unit that answers in time"
    );
    let (pieces, result) = speak(&engine, &model, &unit("hang", None), &no());
    assert!(pieces.is_empty());
    let Err(Error::HelperDied(why)) = result else {
        panic!("{result:?}");
    };
    assert!(
        why.contains("no sound from the helper within 0.3 s"),
        "{why}"
    );
    assert!(gone(pid), "killed and reaped");
    assert!(!engine.is_alive(&model));
    assert_eq!(
        speak(&engine, &model, &unit("ok", None), &no()).1,
        Err(Error::NotLoaded)
    );
}

#[test]
fn the_unit_timeout_counts_from_the_last_frame_not_from_the_request() {
    let engine = engine().with_unit_timeout(Duration::from_secs(1));
    let model = load(&engine, "ok").unwrap();
    let (pieces, result) = speak(&engine, &model, &unit("slow", None), &no());
    assert_eq!(
        result,
        Ok(400),
        "four frames, 1.2 s in all, none 1 s after the one before"
    );
    assert_eq!(pieces, [100; 4]);
    assert!(engine.is_alive(&model));
}

#[test]
fn a_frame_out_of_turn_is_named_by_its_kind_without_a_request_id() {
    for (text, kind) in [("stray", "Audio"), ("stray-after", "End")] {
        let engine = engine();
        let model = load(&engine, "ok").unwrap();
        for _ in 0..2 {
            assert!(speak(&engine, &model, &unit("ok", None), &no()).1.is_ok());
        }
        let mut result = speak(&engine, &model, &unit(text, None), &no()).1;
        if text == "stray-after" {
            assert_eq!(result, Ok(100), "its own reply is whole");
            result = speak(&engine, &model, &unit("ok", None), &no()).1;
        }
        let Err(Error::HelperDied(why)) = result else {
            panic!("{text}: {result:?}");
        };
        assert!(
            why.starts_with(&format!("a frame out of turn: {kind} (")),
            "{text}: {why}"
        );
        // Request 3 or 4, the stray frame's id 4003.
        for digit in ['3', '4', '0'] {
            assert!(!why.contains(digit), "{text}: {digit} in {why}");
        }
        assert!(!why.contains("request"), "{text}: {why}");
        assert!(gone(model.pid()));
    }
}
