use std::time::{Duration, Instant};

use std::path::PathBuf;

use toolcrab_core::setting::validate;
use toolcrab_fetch::set::{DownloadFailure, FailureCause};
use toolcrab_platform::{Capabilities, Support};
use toolcrab_tts::models::{Q4, Q8};
use toolcrab_tts::{Quant, tier};

use super::*;
use crate::service::DeleteFailure;
use crate::service::tests::{FakeFetch, SET, deps, folder, install};

const GIB: u64 = 1 << 30;

#[test]
fn the_tier_picks_the_set_and_no_gpu_offers_nothing() {
    let set = |memory| tier(true, memory).map(|tier| ModelSet::of(tier.quant).id);
    assert_eq!(set(Some(64 * GIB)), Some(Q8.id));
    assert_eq!(set(Some(8 * GIB)), Some(Q8.id), "the lowest Q8 memory");
    assert_eq!(set(Some(8 * GIB - 1)), Some(Q4.id));
    assert_eq!(set(Some(0)), Some(Q4.id));
    assert_eq!(set(None), Some(Q4.id), "unknown memory: the smaller set");
    for memory in [None, Some(0), Some(8 * GIB), Some(64 * GIB)] {
        assert_eq!(tier(false, memory), None, "{memory:?}: no GPU, no tier");
    }
    assert_eq!(ModelSet::of(Quant::Q8).id, Q8.id);
}

#[test]
fn without_a_gpu_for_the_models_the_feature_is_not_offered() {
    let feature = ReadAloudFeature::default();
    assert_eq!(feature.needs(), Some(Capability::ModelGpu));
    let without = Capabilities::ALL.with(Capability::ModelGpu, Support::Absent);
    assert!(
        !without.offers(feature.needs()),
        "no row, no page, no commands"
    );
    assert!(Capabilities::ALL.offers(feature.needs()));
}

#[test]
fn every_language_with_voices_is_read_and_only_those() {
    for (code, language) in LANGUAGES {
        let voices = toolcrab_tts::voices::voices(language);
        assert!(!voices.is_empty(), "{code}");
        assert!(
            voices
                .iter()
                .all(|voice| voice.id.starts_with(&format!("{code}-")))
        );
    }
    for language in [Language::Tr, Language::Ja, Language::Other] {
        assert!(
            toolcrab_tts::voices::voices(language).is_empty(),
            "{language:?}"
        );
    }
}

#[test]
fn the_default_language_follows_the_app_when_the_voices_speak_it_else_english() {
    let with = |word: &str| ReadAloudSettings {
        default_language: word.into(),
        ..ReadAloudSettings::default()
    };
    let auto = ReadAloudSettings::default();
    assert_eq!(auto.default_language, AUTO);
    for (ui, read) in [
        ("en", "en"),
        ("uk", "uk"),
        ("ru", "ru"),
        ("de", "de"),
        ("it", "it"),
        ("pt-BR", "pt"),
        ("es-419", "es"),
        ("es-ES", "es"),
        ("fr-CA", "fr"),
        ("ja", "en"),
        ("tr", "en"),
        ("", "en"),
    ] {
        assert_eq!(auto.language(ui), read, "app in {ui}");
    }
    assert_eq!(with("de").language("uk"), "de", "a chosen one wins");
    assert_eq!(with("uk").language("ja"), "uk");
    assert_eq!(with("xx").language("fr-FR"), "fr", "unknown: as auto");
    assert_eq!(with("").language("tr"), "en");
}

fn spec(key: &str) -> SettingSpec {
    settings().into_iter().find(|spec| spec.key == key).unwrap()
}

#[test]
fn the_speed_takes_50_to_200_percent_and_reads_as_the_players_factor() {
    let speed = spec("speed_percent");
    for (value, ok) in [
        (49, false),
        (50, true),
        (100, true),
        (200, true),
        (201, false),
    ] {
        assert_eq!(validate(&speed, &json!(value)).is_ok(), ok, "{value}");
    }
    assert!(
        validate(&speed, &json!(1.5)).is_err(),
        "whole percents only"
    );
    let at = |percent| {
        ReadAloudSettings {
            speed_percent: percent,
            ..ReadAloudSettings::default()
        }
        .speed()
    };
    assert_eq!(ReadAloudSettings::default().speed(), 1.0);
    assert_eq!((at(50), at(150), at(200)), (0.5, 1.5, 2.0));
    assert_eq!(
        (at(49), at(201), at(-100)),
        (1.0, 1.0, 1.0),
        "out of range in the file"
    );
}

#[test]
fn the_keep_and_the_language_take_their_words_only() {
    let keep = spec("keep");
    for word in ["at_once", "five_minutes", "while_running"] {
        assert!(validate(&keep, &json!(word)).is_ok(), "{word}");
    }
    assert!(validate(&keep, &json!("forever")).is_err());
    let language = spec("default_language");
    for word in ["auto", "en", "de", "es", "fr", "it", "pt", "ru", "uk"] {
        assert!(validate(&language, &json!(word)).is_ok(), "{word}");
    }
    for word in ["ja", "tr", "pt-BR", "EN", ""] {
        assert!(validate(&language, &json!(word)).is_err(), "{word}");
    }
    let odd = ReadAloudSettings {
        keep: "forever".into(),
        ..ReadAloudSettings::default()
    };
    assert_eq!(odd.keep(), Keep::FiveMinutes, "unknown: the default");
}

#[test]
fn the_settings_round_trip_and_fill_what_is_missing() {
    let settings = ReadAloudSettings {
        keep: "while_running".into(),
        speed_percent: 175,
        default_language: "uk".into(),
    };
    let value = serde_json::to_value(&settings).unwrap();
    assert_eq!(
        serde_json::from_value::<ReadAloudSettings>(value).unwrap(),
        settings
    );
    let partial: ReadAloudSettings =
        serde_json::from_value(json!({ "speed_percent": 60 })).unwrap();
    assert_eq!(
        partial,
        ReadAloudSettings {
            speed_percent: 60,
            ..ReadAloudSettings::default()
        }
    );
    for spec in settings_specs_defaults() {
        assert_eq!(spec.0, spec.1, "the registry's default of {}", spec.2);
    }
}

/// Each registry default with the struct's, and the key.
fn settings_specs_defaults() -> Vec<(Value, Value, &'static str)> {
    let defaults = serde_json::to_value(ReadAloudSettings::default()).unwrap();
    settings()
        .into_iter()
        .map(|spec| (spec.default.clone(), defaults[spec.key].clone(), spec.key))
        .collect()
}

/// The typed service the fake start made last.
type Started = Arc<Mutex<Option<Arc<service::VoiceModel<toolcrab_tts::fake::FakeEngine>>>>>;

/// A feature over the fakes in `dir`, sharing `budget`, and the service it starts.
fn feature(dir: &std::path::Path, budget: &Arc<Budget>) -> (ReadAloudFeature, Started) {
    let dir = dir.to_path_buf();
    let started = Started::default();
    let slot = started.clone();
    let feature = ReadAloudFeature {
        start_model: Box::new(move |budget, keep, publish| {
            let model = service::start(
                deps(&dir, true, Arc::new(FakeFetch::default()), budget),
                keep,
                publish,
            )?;
            *lock(&slot) = Some(model.clone());
            Ok(model as Arc<dyn Model>)
        }),
        ..ReadAloudFeature::default()
    }
    .with_budget(budget.clone());
    (feature, started)
}

fn run(feature: &mut ReadAloudFeature, name: &str) -> Result<Value> {
    feature.handle(Command::new(name, json!({})))
}

fn wait_for_state(feature: &mut ReadAloudFeature, want: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let status = run(feature, STATUS).unwrap();
        if status["state"] == want || status["reason"] == want {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {want}: {status}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn the_commands_need_a_running_feature_and_the_status_names_the_model() {
    let dir = folder("feature");
    let budget = Arc::new(Budget::new(1_000));
    let (mut feature, _) = feature(&dir, &budget);
    assert_eq!(
        run(&mut feature, STATUS).unwrap_err().to_string(),
        "Read aloud is not running"
    );
    assert!(feature.shared().status().is_none());
    feature.start().unwrap();
    let status = wait_for_state(&mut feature, "no_model");
    assert_eq!(
        status,
        json!({
            "state": "unready",
            "reason": "no_model",
            "model": "test-voice",
            "bytes": 5,
            "files": "missing",
            "keep": "five_minutes",
            "speed_percent": 100,
            "default_language": "auto",
            "default_language_in_use": "en",
        })
    );
    run(&mut feature, MODEL_DOWNLOAD).unwrap();
    let ready = wait_for_state(&mut feature, "ready");
    assert!(ready.get("reason").is_none(), "{ready}");
    assert_eq!(feature.shared().status().unwrap().state, State::Ready);
    assert_eq!(
        run(&mut feature, MODEL_DELETE).unwrap(),
        json!({ "id": "test-voice", "deleting": true })
    );
    wait_for_state(&mut feature, "no_model");
    run(&mut feature, MODEL_CANCEL).unwrap();
    feature.stop();
    assert!(feature.shared().status().is_none(), "stopped: no status");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_budget_reaches_the_holder_and_a_stop_and_start_leave_no_holder_behind() {
    let dir = folder("restart");
    install(&dir);
    let budget = Arc::new(Budget::new(1_000));
    let (mut feature, started) = feature(&dir, &budget);
    let mut holders = Vec::new();
    for round in 0..3 {
        feature.start().unwrap();
        wait_for_state(&mut feature, "ready");
        let holder = lock(&started).take().unwrap().holder().unwrap();
        let unit = toolcrab_tts::Unit::new(
            "Hallo.",
            toolcrab_tts::Voice {
                path: "de.rvq".into(),
                text: "Ja.".into(),
            },
        );
        toolcrab_tts::speak(
            &holder,
            &unit,
            &mut |_| {},
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            budget.in_use(),
            5,
            "round {round}: counted in the app's budget"
        );
        holders.push(Arc::downgrade(&holder));
        drop(holder);
        feature.stop();
        assert!(feature.shared().status().is_none());
        let deadline = Instant::now() + Duration::from_secs(5);
        while budget.in_use() != 0 || holders.iter().any(|holder| holder.upgrade().is_some()) {
            assert!(
                Instant::now() < deadline,
                "round {round}: the holder left the budget"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn settings_given_before_the_start_show_in_the_status() {
    let dir = folder("settings-before-start");
    let budget = Arc::new(Budget::new(1_000));
    let (mut feature, _) = feature(&dir, &budget);
    feature.shared().set_settings(ReadAloudSettings {
        speed_percent: 150,
        default_language: "uk".into(),
        ..ReadAloudSettings::default()
    });
    feature.start().unwrap();
    let status = wait_for_state(&mut feature, "no_model");
    assert_eq!(
        (
            status["speed_percent"].clone(),
            status["default_language"].clone(),
            status["default_language_in_use"].clone()
        ),
        (json!(150), json!("uk"), json!("uk"))
    );
    feature.stop();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_keep_changed_after_the_start_reaches_the_holder() {
    let dir = folder("keep-after-start");
    install(&dir);
    let budget = Arc::new(Budget::new(1_000));
    let (mut feature, started) = feature(&dir, &budget);
    feature.start().unwrap();
    wait_for_state(&mut feature, "ready");
    let holder = lock(&started).take().unwrap().holder().unwrap();
    let unit = toolcrab_tts::Unit::new(
        "Hallo.",
        toolcrab_tts::Voice {
            path: "de.rvq".into(),
            text: "Ja.".into(),
        },
    );
    let speak = || {
        toolcrab_tts::speak(
            &holder,
            &unit,
            &mut |_| {},
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap()
    };
    speak();
    assert!(holder.state().loaded.is_some(), "five minutes: it stays");
    feature.shared().set_settings(ReadAloudSettings {
        keep: "at_once".into(),
        ..ReadAloudSettings::default()
    });
    // The unloading thread may hold the turn and unload, so the change can land just after.
    let deadline = Instant::now() + Duration::from_secs(5);
    while holder.state().loaded.is_some() {
        assert!(Instant::now() < deadline, "an idle model goes at once");
        std::thread::sleep(Duration::from_millis(1));
    }
    speak();
    assert_eq!(holder.state().loaded, None, "and after each use");
    drop(holder);
    feature.stop();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_failed_start_leaves_no_status_behind() {
    let mut feature = ReadAloudFeature {
        start_model: Box::new(|_, _, publish| {
            publish(Status {
                state: State::Unready(Reason::Starting),
                set: &SET,
                model: ModelState::Missing,
                delete_failure: None,
            });
            Err(anyhow!("no thread for the start"))
        }),
        ..ReadAloudFeature::default()
    };
    assert_eq!(
        feature.start().unwrap_err().to_string(),
        "no thread for the start"
    );
    assert!(feature.shared().status().is_none());
    assert_eq!(
        run(&mut feature, STATUS).unwrap_err().to_string(),
        "Read aloud is not running"
    );
}

#[test]
fn the_status_answers_every_reason_and_names_no_path() {
    let failure = DownloadFailure {
        cause: FailureCause::Network,
        detail: "connection reset".into(),
    };
    let undeleted = DeleteFailure {
        kind: std::io::ErrorKind::PermissionDenied,
        detail: "/Users/someone/models/voice/codec.gguf: permission denied".into(),
    };
    let helper = PathBuf::from("/Users/someone/Toolcrab.app/Contents/MacOS/toolcrab-tts");
    let downloading = |done, total| ModelState::Downloading { done, total };
    let cases = [
        (
            State::Unready(Reason::Starting),
            ModelState::Missing,
            json!({ "reason": "starting", "files": "missing" }),
        ),
        (
            State::Unready(Reason::HelperMissing(helper.clone())),
            ModelState::Ready,
            json!({
                "reason": "helper_missing",
                "detail": "the speech helper is not beside the app; install the app again",
                "files": "downloaded",
            }),
        ),
        (
            State::Unready(Reason::HelperMissing(helper)),
            downloading(7, 5),
            json!({
                "reason": "helper_missing",
                "detail": "the speech helper is not beside the app; install the app again",
                "files": "downloading",
                "downloaded": 5,
            }),
        ),
        (
            State::Unready(Reason::EngineFailed("speech engine I/O: no threads".into())),
            ModelState::Failed(failure.clone()),
            json!({
                "reason": "engine_failed",
                "detail": "speech engine I/O: no threads",
                "files": "failed",
                "download_error": "connection reset",
            }),
        ),
        (
            State::Unready(Reason::NoModel),
            ModelState::Missing,
            json!({ "reason": "no_model", "files": "missing" }),
        ),
        (
            State::Unready(Reason::Downloading { done: 0, total: 5 }),
            downloading(0, 5),
            json!({ "reason": "downloading", "files": "downloading", "downloaded": 0 }),
        ),
        (
            State::Unready(Reason::Downloading { done: 3, total: 5 }),
            downloading(3, 5),
            json!({ "reason": "downloading", "files": "downloading", "downloaded": 3 }),
        ),
        (
            State::Unready(Reason::Downloading { done: 5, total: 5 }),
            downloading(5, 5),
            json!({ "reason": "downloading", "files": "downloading", "downloaded": 5 }),
        ),
        (
            State::Unready(Reason::Downloading { done: 9, total: 5 }),
            downloading(9, 5),
            json!({ "reason": "downloading", "files": "downloading", "downloaded": 5 }),
        ),
        (
            State::Unready(Reason::DownloadFailed(failure.clone())),
            ModelState::Failed(failure),
            json!({
                "reason": "download_failed",
                "detail": "connection reset",
                "files": "failed",
                "download_error": "connection reset",
            }),
        ),
        (
            State::Ready,
            ModelState::Ready,
            json!({ "files": "downloaded" }),
        ),
    ];
    let undeleted_cases = [
        (
            State::Unready(Reason::NoModel),
            ModelState::Missing,
            json!({
                "reason": "no_model",
                "files": "missing",
                "delete_error": "a file could not be deleted: permission denied",
            }),
        ),
        (
            State::Ready,
            ModelState::Ready,
            json!({
                "files": "downloaded",
                "delete_error": "a file could not be deleted: permission denied",
            }),
        ),
    ];
    let settings = ReadAloudSettings {
        keep: "while_running".into(),
        speed_percent: 50,
        default_language: AUTO.into(),
    };
    let all = cases
        .into_iter()
        .map(|(state, model, extra)| (state, model, None, extra))
        .chain(
            undeleted_cases
                .into_iter()
                .map(|(state, model, extra)| (state, model, Some(undeleted.clone()), extra)),
        );
    for (state, model, delete_failure, extra) in all {
        let ready = state == State::Ready;
        let status = Status {
            state,
            set: &SET,
            model,
            delete_failure,
        };
        let mut expected = json!({
            "state": if ready { "ready" } else { "unready" },
            "model": "test-voice",
            "bytes": 5,
            "keep": "while_running",
            "speed_percent": 50,
            "default_language": "auto",
            "default_language_in_use": "de",
        });
        for (key, value) in extra.as_object().unwrap() {
            expected[key] = value.clone();
        }
        let answer = status_json(&status, &settings, "de");
        assert_eq!(answer, expected, "{status:?}");
        assert!(!answer.to_string().contains("/Users"), "{answer}");
    }
}

#[test]
fn the_status_gives_the_stored_speed_and_language_and_the_language_in_use() {
    let status = Status {
        state: State::Ready,
        set: &SET,
        model: ModelState::Ready,
        delete_failure: None,
    };
    for (speed, language, ui, in_use) in [
        (50, "auto", "ja", "en"),
        (200, "auto", "pt-BR", "pt"),
        (125, "fr", "uk", "fr"),
        (999, "xx", "ru", "ru"),
    ] {
        let settings = ReadAloudSettings {
            speed_percent: speed,
            default_language: language.into(),
            ..ReadAloudSettings::default()
        };
        let answer = status_json(&status, &settings, ui);
        assert_eq!(
            (
                answer["speed_percent"].clone(),
                answer["default_language"].clone(),
                answer["default_language_in_use"].clone()
            ),
            (json!(speed), json!(language), json!(in_use)),
            "{speed} {language} in {ui}"
        );
    }
}
