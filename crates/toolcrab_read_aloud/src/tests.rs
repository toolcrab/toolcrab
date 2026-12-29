use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use std::path::PathBuf;

use toolcrab_core::fault::Fault;
use toolcrab_core::setting::validate;
use toolcrab_core::testing::{capture_logs, logged};
use toolcrab_engine_kit::Budget;
use toolcrab_fetch::set::{DownloadFailure, FailureCause};
use toolcrab_platform::{Capabilities, Support, TextBlock};
use toolcrab_tts::models::{ModelSet, Q4, Q8};
use toolcrab_tts::{Language, Quant, tier};

use super::*;
use crate::service::testing::{
    FakeFetch, FakeSounds, FakeSources, SET, deps, folder, install, until,
};
use crate::service::{DeleteFailure, Deps};

const GIB: u64 = 1 << 30;

/// A stopped service whose start gives `model`.
fn service_over(model: Arc<dyn Model>) -> ReadAloudService {
    ReadAloudService::new(Box::new(move |_, _| Ok(model.clone())))
}

impl Shared {
    /// Over a service that gives `model` once `run`.
    pub(crate) fn over(model: Arc<dyn Model>) -> Self {
        Self::new(service_over(model))
    }

    /// Starts the service as the feature does, without what it tells.
    pub(crate) fn run(&self) {
        let hooks = Hooks {
            publish: Arc::new(|_| ()),
            tell: Arc::new(|_| ()),
            moved: Arc::new(|| ()),
            stopped: Arc::new(|| ()),
        };
        let keep = Keep::default();
        self.service.start(keep, self.as_set(), hooks).unwrap();
    }
}

/// Over a service that never starts.
impl Default for Shared {
    fn default() -> Self {
        let never = || std::io::Error::other("never started");
        Self::new(ReadAloudService::new(Box::new(move |_, _| Err(never()))))
    }
}

impl Default for ReadAloudFeature {
    fn default() -> Self {
        Self::new(Shared::default().service)
    }
}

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
fn the_duck_takes_whole_percents_0_to_100_and_a_switch() {
    let percent = spec("duck_percent");
    for (value, ok) in [(-1, false), (0, true), (100, true), (101, false)] {
        assert_eq!(validate(&percent, &json!(value)).is_ok(), ok, "{value}");
    }
    assert!(
        validate(&percent, &json!(1.5)).is_err(),
        "whole percents only"
    );
    let others = spec("duck_others");
    assert!(validate(&others, &json!(false)).is_ok());
    assert!(validate(&others, &json!("off")).is_err(), "a switch");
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
fn each_voice_setting_takes_auto_or_a_voice_of_its_own_language_only() {
    for (code, language) in LANGUAGES {
        let spec = spec(voice_setting(code).key);
        assert_eq!(spec.key, format!("voice_{code}"));
        assert_eq!(spec.name(), voice_setting(code).name);
        assert_eq!(spec.label, toolcrab_ui::i18n::speech_language_name(code));
        assert_eq!(spec.default, json!(AUTO));
        let ids: Vec<&str> = voices::voices(language).iter().map(|v| v.id).collect();
        assert!(ids.len() >= 12, "{code}");
        for word in [AUTO, ids[0], ids[ids.len() / 2], *ids.last().unwrap()] {
            assert!(validate(&spec, &json!(word)).is_ok(), "{code}: {word}");
        }
        let other = if code == "en" { "de-f1" } else { "en-f1" };
        let wrong = [other, "garbage", "", "AUTO", " auto", &format!("{code}-f5")];
        for word in wrong {
            let error = validate(&spec, &json!(word)).unwrap_err();
            assert!(
                error.contains(ids[0]),
                "{code}: {word}: names the choices: {error}"
            );
        }
        assert!(validate(&spec, &json!(1)).is_err(), "{code}: a number");
    }
}

#[test]
fn a_voice_word_that_is_no_voice_of_its_language_reads_as_auto() {
    let settings: ReadAloudSettings = serde_json::from_value(json!({
        "voice_ru": "ru-m3",
        "voice_uk": "ru-m1",
        "voice_de": "de-f9",
        "voice_fr": "",
        "voice_it": "it-fold",
    }))
    .unwrap();
    assert_eq!(settings.chosen_voice("ru").unwrap().id, "ru-m3");
    assert_eq!(settings.chosen_voice("it").unwrap().id, "it-fold");
    for code in ["uk", "de", "fr", "en", "es", "pt", "ja", ""] {
        assert_eq!(settings.chosen_voice(code), None, "{code}");
    }
    let chosen: Vec<&str> = settings
        .chosen_voices()
        .iter()
        .flatten()
        .map(|v| v.id)
        .collect();
    assert_eq!(chosen, ["it-fold", "ru-m3"]);
}

#[test]
fn the_country_of_portuguese_follows_the_tag_as_cldr_groups_them() {
    use Portuguese::{Brazil, Portugal};
    for (tag, want) in [
        ("pt-BR", Brazil),
        ("pt_BR", Brazil),
        ("PT-br", Brazil),
        ("pt_BR.UTF-8", Brazil),
        ("pt-Latn-BR", Brazil),
        ("pt-BR-u-nu-latn", Brazil),
        ("pt", Brazil),
        ("pt-Latn", Brazil),
        ("pt-u-nu-latn", Brazil),
        ("pt-PT", Portugal),
        ("PT-pt", Portugal),
        ("pt_PT.UTF-8", Portugal),
        ("pt_PT@euro", Portugal),
        ("pt-Latn-PT", Portugal),
        ("pt-PT-u-ca-gregory", Portugal),
        ("pt_ao", Portugal),
        ("PT-mz", Portugal),
        ("pt-Latn-CH", Portugal),
        ("pt-US", Brazil),
        ("pt_US.UTF-8", Brazil),
        ("pt-GB", Brazil),
        ("pt-ES", Brazil),
        ("pt-ZZ", Brazil),
        ("pt-419", Brazil),
        ("pt-US-u-rg-ptzzzz", Brazil),
        ("en-US", Brazil),
        ("es-PT", Brazil),
        ("fr-CH", Brazil),
        ("ptx-PT", Brazil),
        ("C", Brazil),
        ("C.UTF-8", Brazil),
        ("POSIX", Brazil),
        ("", Brazil),
        ("-", Brazil),
    ] {
        assert_eq!(portuguese_of(&[tag]), want, "{tag:?}");
    }
    let children_of_pt_pt = [
        "AO", "CH", "CV", "FR", "GQ", "GW", "LU", "MO", "MZ", "ST", "TL",
    ];
    for region in children_of_pt_pt {
        assert_eq!(
            portuguese_of(&[format!("pt-{region}")]),
            Portugal,
            "{region}"
        );
    }
}

#[test]
fn the_first_portuguese_of_the_systems_languages_decides() {
    use Portuguese::{Brazil, Portugal};
    for (languages, want) in [
        (&[][..], Brazil),
        (&["en-US", "de-DE"], Brazil),
        (&["en-US", "pt-PT"], Portugal),
        (&["en-US", "pt-BR"], Brazil),
        (&["en-US", "pt-AO"], Portugal),
        (&["en-US", "uk-UA", "de-DE", "pt-PT"], Portugal),
        (&["pt-PT", "pt-BR"], Portugal),
        (&["pt-BR", "pt-PT"], Brazil),
        (&["en-US", "pt-PT", "pt-BR"], Portugal),
        (&["en-US", "pt-BR", "pt-PT"], Brazil),
        (&["pt", "pt-PT"], Brazil),
        (&["pt-PT", "pt"], Portugal),
        (&["pt-US", "pt-PT"], Brazil),
        (&["es-PT", "pt-BR"], Brazil),
        (&["fr-CH", "pt-BR"], Brazil),
        (&["C", "pt_PT.UTF-8"], Portugal),
        (&["POSIX", "", "PT-latn-pt"], Portugal),
    ] {
        assert_eq!(portuguese_of(languages), want, "{languages:?}");
    }
}

#[test]
fn a_stored_country_wins_over_the_system_and_an_unknown_word_follows_it() {
    use Portuguese::{Brazil, Portugal};
    for (stored, system, want) in [
        (None, &["pt-BR"][..], Brazil),
        (None, &["pt-PT"], Portugal),
        (None, &["pt-MZ"], Portugal),
        (None, &["pt"], Brazil),
        (None, &["en-US"], Brazil),
        (None, &["en-US", "pt-PT"], Portugal),
        (None, &["pt-PT", "pt-BR"], Portugal),
        (None, &[], Brazil),
        (Some("auto"), &["pt-PT"], Portugal),
        (Some("brazil"), &["pt-PT"], Brazil),
        (Some("brazil"), &["en-US", "pt-PT"], Brazil),
        (Some("portugal"), &["pt-BR"], Portugal),
        (Some("portugal"), &[], Portugal),
        (Some("angola"), &["pt-PT"], Portugal),
        (Some("angola"), &["pt-BR"], Brazil),
        (Some("Brazil"), &["pt-PT"], Portugal),
        (Some(""), &["pt-PT"], Portugal),
    ] {
        let value = match stored {
            Some(word) => json!({ "portuguese_numbers": word }),
            None => json!({}),
        };
        let settings: ReadAloudSettings = serde_json::from_value(value).unwrap();
        assert_eq!(
            settings.portuguese(system),
            want,
            "{stored:?} on {system:?}"
        );
    }
}

#[test]
fn the_portuguese_numbers_take_their_words_only() {
    let spec = spec("portuguese_numbers");
    assert_eq!(spec.name(), "read_aloud.portuguese_numbers");
    assert_eq!(spec.default, json!(AUTO));
    let Kind::Enum(words) = &spec.kind else {
        panic!("a choice of words");
    };
    assert_eq!(words, &["auto", "brazil", "portugal"]);
    for word in ["auto", "brazil", "portugal"] {
        assert!(validate(&spec, &json!(word)).is_ok(), "{word}");
    }
    for word in [json!("pt-PT"), json!("Brazil"), json!(""), json!(1)] {
        assert!(validate(&spec, &word).is_err(), "{word}");
    }
    for portuguese in [Portuguese::Brazil, Portuguese::Portugal] {
        let settings = ReadAloudSettings {
            portuguese_numbers: portuguese_word(portuguese).into(),
            ..ReadAloudSettings::default()
        };
        assert_eq!(settings.chosen_portuguese(), Some(portuguese));
    }
}

#[test]
fn each_language_has_its_voice_setting_in_its_order() {
    for (i, (code, _)) in LANGUAGES.into_iter().enumerate() {
        assert_eq!(VOICE_SETTINGS[i].key, format!("voice_{code}"));
    }
}

#[test]
fn the_settings_round_trip_and_fill_what_is_missing() {
    let settings = ReadAloudSettings {
        keep: "while_running".into(),
        speed_percent: 175,
        default_language: "uk".into(),
        duck_others: false,
        duck_percent: 50,
        voice_uk: "uk-m2".into(),
        voice_en: "en-child".into(),
        ..ReadAloudSettings::default()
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
    let budget = budget.clone();
    let service = ReadAloudService::new(Box::new(move |keep, hooks| {
        let deps = deps(
            &dir,
            true,
            Arc::new(FakeFetch::default()),
            Some(budget.clone()),
        );
        let model = service::start(deps, keep, hooks.publish)?;
        *lock(&slot) = Some(model.clone());
        Ok(model as Arc<dyn Model>)
    }));
    let feature = ReadAloudFeature {
        hold_selections: Holds::default().source(),
        ..ReadAloudFeature::new(service)
    };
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
            "reading": false,
            "paused": false,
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

/// Counts the selection holds a feature took and how many of them it still keeps.
#[derive(Clone, Default)]
struct Holds {
    taken: Arc<AtomicUsize>,
    kept: Arc<AtomicUsize>,
}

struct FakeHold(Arc<AtomicUsize>);

impl SelectionHold for FakeHold {}

impl Drop for FakeHold {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Holds {
    fn source(&self) -> Box<HoldSelections> {
        let holds = self.clone();
        Box::new(move || {
            holds.taken.fetch_add(1, Ordering::SeqCst);
            holds.kept.fetch_add(1, Ordering::SeqCst);
            Some(Box::new(FakeHold(holds.kept.clone())) as Box<dyn SelectionHold>)
        })
    }

    /// How many were taken and how many are kept.
    fn count(&self) -> (usize, usize) {
        (
            self.taken.load(Ordering::SeqCst),
            self.kept.load(Ordering::SeqCst),
        )
    }
}

#[test]
fn the_selection_hold_is_kept_from_a_start_to_its_stop_only() {
    let holds = Holds::default();
    let mut feature = ReadAloudFeature {
        hold_selections: holds.source(),
        ..ReadAloudFeature::new(service_over(Arc::new(ReadsSeven::default())))
    };
    assert_eq!(holds.count(), (0, 0), "none before the start");
    feature.start().unwrap();
    assert_eq!(holds.count(), (1, 1), "taken on the start");
    feature.stop();
    assert_eq!(holds.count(), (1, 0), "dropped on the stop");
    feature.stop();
    assert_eq!(holds.count(), (1, 0), "a second stop drops nothing more");
    feature.start().unwrap();
    assert_eq!(holds.count(), (2, 1), "taken anew on a new start");
    drop(feature);
    assert_eq!(holds.count(), (2, 0), "dropped with the feature");
}

#[test]
fn a_failed_start_leaves_no_status_behind() {
    let holds = Holds::default();
    let service = ReadAloudService::new(Box::new(|_, hooks| {
        (hooks.publish)(Status {
            state: State::Unready(Reason::Starting),
            set: &SET,
            model: ModelState::Missing,
            delete_failure: None,
            reading: false,
            paused: false,
            sample: None,
            reading_number: None,
            no_room: None,
        });
        Err(std::io::Error::other("no thread for the start"))
    }));
    let mut feature = ReadAloudFeature {
        hold_selections: holds.source(),
        ..ReadAloudFeature::new(service)
    };
    assert_eq!(
        feature.start().unwrap_err().to_string(),
        "no thread for the start"
    );
    assert_eq!(holds.count(), (0, 0), "no hold without a model");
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
        cause: FailureCause::Disk,
        kind: std::io::ErrorKind::PermissionDenied,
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
            State::Unready(Reason::EngineFailed(Fault::other(
                "speech engine I/O: no threads",
            ))),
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
        ..ReadAloudSettings::default()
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
            reading: false,
            paused: false,
            sample: None,
            reading_number: None,
            no_room: None,
        };
        let mut expected = json!({
            "state": if ready { "ready" } else { "unready" },
            "model": "test-voice",
            "bytes": 5,
            "keep": "while_running",
            "speed_percent": 50,
            "default_language": "auto",
            "default_language_in_use": "de",
            "reading": false,
            "paused": false,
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
        reading: false,
        paused: false,
        sample: None,
        reading_number: None,
        no_room: None,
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

#[test]
fn the_read_commands_are_the_users_only_and_only_the_stop_is_offered_to_agents() {
    let feature = ReadAloudFeature::default();
    let settings = toolcrab_core::Settings::default();
    let commands = feature.commands();
    let offered = |name: &str| {
        let spec = commands.iter().find(|spec| spec.name == name).unwrap();
        spec.offered_to_agents(&settings)
    };
    for name in [
        READ_CLIPBOARD,
        READ_SELECTION,
        READ_RESULT,
        PAUSE,
        RESUME,
        PREVIOUS,
        REPEAT,
        SEEK,
        PLAY_SAMPLE,
    ] {
        assert!(!offered(name), "{name} is never offered to agents");
    }
    assert!(
        offered(STOP),
        "an agent may stop a reading, as it may a dictation"
    );
    assert!(offered(STATUS));
    let needs = |name: &str| {
        let spec = commands.iter().find(|spec| spec.name == name).unwrap();
        spec.rules.needs
    };
    assert_eq!(
        needs(READ_SELECTION),
        Some(Capability::SelectionCopy),
        "hidden where the system gives no selection"
    );
    for name in [
        STATUS,
        READ_CLIPBOARD,
        READ_RESULT,
        STOP,
        PAUSE,
        RESUME,
        PREVIOUS,
        REPEAT,
        SEEK,
    ] {
        assert_eq!(needs(name), None, "{name}");
    }
}

/// The click number `click_count` of a row of clicks, at `position`.
pub(crate) fn click_at(
    position: gpui::Point<gpui::Pixels>,
    click_count: usize,
    window: &mut gpui::VisualTestContext,
) {
    let button = gpui::MouseButton::Left;
    window.simulate_event(gpui::MouseDownEvent {
        button,
        position,
        click_count,
        ..Default::default()
    });
    window.simulate_event(gpui::MouseUpEvent {
        button,
        position,
        click_count,
        ..Default::default()
    });
    window.run_until_parked();
}

/// A model that reads reading 7 until it is stopped, and keeps what it was told to `refuse`.
#[derive(Default)]
pub(crate) struct ReadsSeven {
    stopped: std::sync::atomic::AtomicBool,
    no_room: Mutex<Option<toolcrab_engine_kit::NoRoom>>,
    pub(crate) refused: Mutex<Vec<ReadError>>,
    controls: Mutex<Vec<Control>>,
    paused: std::sync::atomic::AtomicBool,
    ducks: Mutex<Vec<Option<f32>>>,
    readings: Mutex<Vec<Reading>>,
    /// The texts `read_given` was handed, with their blocks and readings.
    pub(crate) given: Mutex<Vec<(String, Vec<TextBlock>, Reading)>>,
}

impl Model for ReadsSeven {
    fn status(&self) -> Status {
        Status {
            state: State::Ready,
            set: &SET,
            model: ModelState::Ready,
            delete_failure: None,
            reading: !self.stopped.load(std::sync::atomic::Ordering::SeqCst),
            paused: self.paused.load(std::sync::atomic::Ordering::SeqCst),
            sample: None,
            reading_number: (!self.stopped.load(std::sync::atomic::Ordering::SeqCst)).then_some(1),
            no_room: *lock(&self.no_room),
        }
    }
    fn set_keep(&self, _: Keep) {}
    fn set_duck(&self, level: Option<f32>) {
        lock(&self.ducks).push(level);
    }
    fn download(&self) -> std::result::Result<(), String> {
        Ok(())
    }
    fn cancel(&self) {}
    fn delete(&self) -> std::result::Result<(), String> {
        Ok(())
    }
    fn stop(&self) {}
    fn read(&self, reading: Reading) -> std::result::Result<u64, ReadError> {
        lock(&self.readings).push(reading);
        Ok(7)
    }
    fn read_given(
        &self,
        text: String,
        blocks: Vec<TextBlock>,
        reading: Reading,
    ) -> std::result::Result<u64, ReadError> {
        lock(&self.given).push((text, blocks, reading));
        Ok(7)
    }
    fn outcome(&self, _: u64) -> Option<Outcome> {
        Some(Outcome::Speaking { cut: false })
    }
    fn stop_reading(&self, only: Option<u64>) -> Option<u64> {
        if only.is_some_and(|only| only != 7) {
            return None;
        }
        let was = self.stopped.swap(true, std::sync::atomic::Ordering::SeqCst);
        (!was).then_some(7)
    }
    fn refuse(&self, error: ReadError) {
        lock(&self.refused).push(error);
    }
    fn control(&self, control: Control) -> std::result::Result<(), ControlError> {
        if self.stopped.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(ControlError::NothingRead);
        }
        match control {
            Control::Pause => self.paused.store(true, std::sync::atomic::Ordering::SeqCst),
            Control::Resume => self
                .paused
                .store(false, std::sync::atomic::Ordering::SeqCst),
            Control::Seek(unit) if unit >= 5 => return Err(ControlError::NoSuchUnit),
            _ => {}
        }
        lock(&self.controls).push(control);
        Ok(())
    }
    fn place(&self) -> Option<ReadPlace> {
        Some(ReadPlace {
            reading: 1,
            unit: 2,
            units: 5,
            texts: (0..5)
                .map(|_| crate::service::UnitText {
                    text: "Secret words here.".into(),
                    language: "en",
                    paragraph_end: true,
                    kind: toolcrab_platform::BlockKind::Text,
                    marker: String::new(),
                })
                .collect(),
            heard: true,
            stalled: false,
        })
    }
}

/// A started feature over a `ReadsSeven`; `tell` gets the feature's `Tell`.
fn reading_seven(tell: Arc<Mutex<Option<Tell>>>) -> ReadAloudFeature {
    seven_over(Arc::default(), tell)
}

/// `reading_seven` over `model`.
fn seven_over(model: Arc<ReadsSeven>, tell: Arc<Mutex<Option<Tell>>>) -> ReadAloudFeature {
    let service = ReadAloudService::new(Box::new(move |_, hooks| {
        *lock(&tell) = Some(hooks.tell);
        Ok(model.clone() as Arc<dyn Model>)
    }));
    let mut feature = ReadAloudFeature {
        hold_selections: Holds::default().source(),
        ..ReadAloudFeature::new(service)
    };
    feature.start().unwrap();
    feature
}

fn as_agent(feature: &mut ReadAloudFeature, name: &str) -> Value {
    toolcrab_core::as_agent("claude", || run(feature, name)).unwrap()
}

#[test]
fn an_agent_is_never_told_whether_a_reading_runs_and_the_user_is() {
    let mut feature = reading_seven(Arc::default());
    for name in [STATUS, MODEL_DOWNLOAD, MODEL_CANCEL] {
        let answer = as_agent(&mut feature, name);
        assert!(answer.get("reading").is_none(), "{name}: {answer}");
        assert_eq!(answer["state"], "ready", "{name}: the rest stays");
    }
    assert_eq!(run(&mut feature, STATUS).unwrap()["reading"], true);
    assert_eq!(
        as_agent(&mut feature, STOP),
        json!({ "stopped": null }),
        "stopped, unsaid"
    );
    assert_eq!(run(&mut feature, STATUS).unwrap()["reading"], false);
    assert_eq!(as_agent(&mut feature, STOP), json!({ "stopped": null }));

    let mut feature = reading_seven(Arc::default());
    assert_eq!(run(&mut feature, STOP).unwrap(), json!({ "stopped": 7 }));
    assert_eq!(
        run(&mut feature, STOP).unwrap(),
        json!({ "stopped": null }),
        "none runs any more"
    );

    let model = Arc::new(ReadsSeven::default());
    *lock(&model.no_room) = Some(toolcrab_engine_kit::NoRoom {
        needs: 900,
        busy: 2_000,
    });
    let mut feature = seven_over(model.clone(), Arc::default());
    for name in [STATUS, MODEL_DOWNLOAD, MODEL_CANCEL] {
        let answer = as_agent(&mut feature, name);
        assert_eq!(
            answer["state"], "ready",
            "{name}: no reading's no_room: {answer}"
        );
        assert!(answer.get("reason").is_none(), "{name}: {answer}");
        assert!(answer.get("detail").is_none(), "{name}: {answer}");
    }
    let user = run(&mut feature, STATUS).unwrap();
    assert_eq!(
        (&user["state"], &user["reason"]),
        (&json!("unready"), &json!("no_room")),
        "the user is told: {user}"
    );
    assert!(
        lock(&model.no_room).is_some(),
        "the agent's look changed nothing"
    );
}

/// The saved settings with the speed `percent`.
fn at_speed(feature: &ReadAloudFeature, percent: i64) -> ReadAloudSettings {
    ReadAloudSettings {
        speed_percent: percent,
        ..lock(&feature.shared.settings).clone()
    }
}

#[test]
fn the_controls_reach_the_reading_and_answer_the_pause_asked_for() {
    let model = Arc::new(ReadsSeven::default());
    let mut feature = seven_over(model.clone(), Arc::default());
    for (name, paused) in [
        (PAUSE, true),
        (PREVIOUS, true),
        (REPEAT, true),
        (RESUME, false),
    ] {
        assert_eq!(
            run(&mut feature, name).unwrap(),
            json!({ "paused": paused }),
            "{name}"
        );
    }
    assert_eq!(
        *lock(&model.controls),
        [
            Control::Pause,
            Control::Previous,
            Control::Repeat,
            Control::Resume
        ]
    );
    let seek =
        |feature: &mut ReadAloudFeature, args: Value| feature.handle(Command::new(SEEK, args));
    for unit in [0, 4] {
        assert_eq!(
            seek(&mut feature, json!({ "unit": unit })).unwrap(),
            json!({ "paused": false }),
            "{unit}"
        );
    }
    for args in [
        json!({ "unit": 5 }),
        json!({ "unit": u64::MAX }),
        json!({ "unit": -1 }),
        json!({ "unit": "1" }),
        json!({}),
    ] {
        assert!(seek(&mut feature, args.clone()).is_err(), "{args}");
    }
    assert_eq!(
        lock(&model.controls)[4..],
        [Control::Seek(0), Control::Seek(4)],
        "a refused seek reaches nothing; an unknown unit is the model's refusal"
    );
    run(&mut feature, STOP).unwrap();
    for name in [PAUSE, RESUME, PREVIOUS, REPEAT] {
        let error = run(&mut feature, name).unwrap_err();
        assert_eq!(error.to_string(), "Nothing is being read aloud.", "{name}");
    }
    let error = seek(&mut feature, json!({ "unit": 0 })).unwrap_err();
    assert_eq!(error.to_string(), "Nothing is being read aloud.");
    assert!(
        feature
            .commands()
            .iter()
            .all(|spec| spec.name != "read_aloud.set_speed"),
        "the speed is a setting only"
    );
}

#[test]
fn the_duck_level_reaches_the_model_at_start_and_with_each_setting() {
    let model = Arc::new(ReadsSeven::default());
    let feature = seven_over(model.clone(), Arc::default());
    let shared = feature.shared();
    let duck = |duck_others, duck_percent| ReadAloudSettings {
        duck_others,
        duck_percent,
        ..ReadAloudSettings::default()
    };
    for (on, percent) in [
        (false, 20),
        (true, 0),
        (true, 100),
        (true, 50),
        (true, 101),
        (true, -1),
    ] {
        shared.set_settings(duck(on, percent));
    }
    assert_eq!(
        *lock(&model.ducks),
        [
            Some(0.2),
            None,
            Some(0.0),
            Some(1.0),
            Some(0.5),
            Some(0.2),
            Some(0.2)
        ],
        "the default at start, then each setting; out of range is the default"
    );
}

#[test]
fn a_new_speed_setting_reaches_the_reading_that_runs_and_only_a_change_does() {
    let model = Arc::new(ReadsSeven::default());
    let feature = seven_over(model.clone(), Arc::default());
    let shared = feature.shared();
    for percent in [MIN_SPEED_PERCENT, MAX_SPEED_PERCENT, 125] {
        shared.set_settings(at_speed(&feature, percent));
    }
    shared.set_settings(at_speed(&feature, 125));
    assert_eq!(
        *lock(&model.controls),
        [
            Control::Speed(0.5),
            Control::Speed(2.0),
            Control::Speed(1.25)
        ],
        "the same speed again sends nothing"
    );

    model
        .stopped
        .store(true, std::sync::atomic::Ordering::SeqCst);
    shared.set_settings(at_speed(&feature, 75));
    assert_eq!(
        lock(&feature.shared.settings).speed_percent,
        75,
        "with no reading only the setting changes"
    );
    assert_eq!(lock(&model.controls).len(), 3);
}

#[test]
fn an_agent_never_sees_the_pause_and_no_answer_carries_the_place() {
    let mut feature = reading_seven(Arc::default());
    run(&mut feature, PAUSE).unwrap();
    assert_eq!(run(&mut feature, STATUS).unwrap()["paused"], true);
    let place = feature.shared().place().unwrap();
    assert_eq!((place.unit, place.units), (2, 5), "the UI has it");
    let mut answers = vec![];
    for name in [STATUS, MODEL_DOWNLOAD, MODEL_CANCEL] {
        let answer = as_agent(&mut feature, name);
        assert!(answer.get("paused").is_none(), "{name}: {answer}");
        answers.push(answer);
    }
    for name in [STATUS, PAUSE, RESUME, PREVIOUS, REPEAT, READ_CLIPBOARD] {
        answers.push(run(&mut feature, name).unwrap());
    }
    answers.push(
        feature
            .handle(Command::new(SEEK, json!({ "unit": 3 })))
            .unwrap(),
    );
    answers.push(as_agent(&mut feature, STOP));
    for answer in answers {
        let text = answer.to_string();
        assert!(
            !text.contains("Secret") && !text.contains("units"),
            "{text}"
        );
    }
}

#[test]
fn what_the_service_tells_reaches_the_ui_only_while_the_feature_lives() {
    let given = Arc::<Mutex<Option<Tell>>>::default();
    let feature = reading_seven(given.clone());
    let tell = lock(&given).clone().unwrap();
    tell(ReadError::CopyFirst);
    let heard = Arc::<Mutex<Vec<ReadError>>>::default();
    let into = heard.clone();
    feature
        .shared()
        .set_on_refused(Arc::new(move |error| lock(&into).push(error)));
    tell(ReadError::FocusStayed);
    assert_eq!(
        *lock(&heard),
        [ReadError::FocusStayed],
        "none before the UI"
    );
    drop(feature);
    tell(ReadError::CopyFirst);
    assert_eq!(lock(&heard).len(), 1, "nothing once the feature is gone");
}

/// A started feature over the fakes whose clipboard is `sources`, with the model's files when
/// `files`.
fn reading_feature(
    name: &str,
    files: bool,
    sources: Arc<FakeSources>,
) -> (ReadAloudFeature, PathBuf) {
    let dir = folder(name);
    if files {
        install(&dir);
    }
    let at = dir.clone();
    let service = ReadAloudService::new(Box::new(move |keep, hooks| {
        let deps = Deps {
            sources: sources.clone(),
            ..deps(&at, true, Arc::new(FakeFetch::default()), None)
        };
        Ok(service::start(deps, keep, hooks.publish)? as Arc<dyn Model>)
    }));
    let mut feature = ReadAloudFeature {
        hold_selections: Holds::default().source(),
        ..ReadAloudFeature::new(service)
    };
    feature.start().unwrap();
    (feature, dir)
}

/// Asks `READ_RESULT` as the CLI does until the answer has no `poll`.
fn follow(feature: &mut ReadAloudFeature, mut answer: Value) -> Result<Value> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while let Some(poll) = answer.get("poll").cloned() {
        assert_eq!(poll["command"], READ_RESULT);
        assert!(Instant::now() < deadline, "no end: {answer}");
        std::thread::sleep(Duration::from_millis(1));
        answer = feature.handle(Command::new(READ_RESULT, poll["args"].clone()))?;
    }
    Ok(answer)
}

#[test]
fn a_read_command_answers_a_poll_until_the_speech_and_never_the_text() {
    let sources = Arc::new(FakeSources::default());
    sources.copy("Secret words here.");
    let (mut feature, dir) = reading_feature("feature-read", true, sources.clone());
    wait_for_state(&mut feature, "ready");
    let started = run(&mut feature, READ_CLIPBOARD).unwrap();
    let first = started["reading"].as_u64().unwrap();
    assert!(first > 0);
    let ended = follow(&mut feature, started).unwrap();
    assert!(
        ["speaking", "finished"].contains(&ended["state"].as_str().unwrap()),
        "{ended}"
    );
    assert_eq!(ended["cut"], false);
    assert!(!ended.to_string().contains("Secret"), "{ended}");
    let status = run(&mut feature, STATUS).unwrap();
    assert!(!status.to_string().contains("Secret"), "{status}");

    *lock(&sources.clipboard) = Ok(service::Found::Nothing);
    // It may end before the command answers: then the command answers the error itself.
    let ended = run(&mut feature, READ_CLIPBOARD).and_then(|started| {
        assert!(started["reading"].as_u64().unwrap() > first);
        follow(&mut feature, started)
    });
    assert_eq!(
        ended.unwrap_err().to_string(),
        "The clipboard holds no text to read."
    );
    assert_eq!(
        feature
            .handle(Command::new(READ_RESULT, json!({ "reading": first })))
            .unwrap(),
        json!({ "reading": first, "state": "replaced" })
    );
    let never = u64::MAX;
    assert_eq!(
        feature
            .handle(Command::new(READ_RESULT, json!({ "reading": never })))
            .unwrap_err()
            .to_string(),
        format!("no reading {never} was asked for")
    );
    for args in [
        json!({}),
        json!({ "reading": 0 }),
        json!({ "reading": "1" }),
    ] {
        assert_eq!(
            feature
                .handle(Command::new(READ_RESULT, args.clone()))
                .unwrap_err()
                .to_string(),
            "`reading` must be the number a read command answered",
            "{args}"
        );
    }
    assert_eq!(
        run(&mut feature, STOP).unwrap(),
        json!({ "stopped": null }),
        "the last reading ended by itself"
    );
    feature.stop();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn play_sample_reads_the_languages_sentence_in_the_voice_asked() {
    let model = Arc::new(ReadsSeven::default());
    let mut feature = seven_over(model.clone(), Arc::default());
    feature.shared.set_settings(ReadAloudSettings {
        speed_percent: 150,
        voice_uk: "uk-f2".into(),
        ..ReadAloudSettings::default()
    });
    let mut play = |args: Value| feature.handle(Command::new(PLAY_SAMPLE, args));
    let answer = play(json!({ "language": "uk", "voice": "uk-mlow" })).unwrap();
    assert_eq!(
        answer,
        json!({ "reading": 7, "state": "speaking", "cut": false })
    );
    let reading = *lock(&model.readings).last().unwrap();
    assert_eq!(reading.source, Source::Sample(sample("uk")));
    assert_eq!(reading.language, Language::Uk);
    let chosen: Vec<&str> = reading.voices.iter().flatten().map(|v| v.id).collect();
    assert_eq!(chosen, ["uk-mlow"], "the row's voice, not the stored one");

    play(json!({ "language": "en", "voice": "auto" })).unwrap();
    let reading = *lock(&model.readings).last().unwrap();
    assert_eq!(reading.source, Source::Sample(sample("en")));
    assert!(
        reading.voices.iter().all(Option::is_none),
        "auto: the recommended one"
    );

    let refusals = [
        json!({ "language": "uk", "voice": "ru-m1" }),
        json!({ "language": "uk", "voice": "" }),
        json!({ "language": "uk" }),
        json!({ "language": "ja", "voice": "auto" }),
        json!({ "voice": "en-f1" }),
    ];
    for args in refusals {
        assert!(play(args.clone()).is_err(), "{args}");
    }
    assert_eq!(lock(&model.readings).len(), 2, "a refusal reads nothing");
}

#[test]
fn a_sample_keeps_the_speed_set_for_the_next_reading() {
    let model = Arc::new(ReadsSeven::default());
    let mut feature = seven_over(model.clone(), Arc::default());
    for percent in [MIN_SPEED_PERCENT, 75, 100, MAX_SPEED_PERCENT] {
        feature.shared.set_settings(at_speed(&feature, percent));
        let args = json!({ "language": "en", "voice": "auto" });
        feature.handle(Command::new(PLAY_SAMPLE, args)).unwrap();
        assert_eq!(lock(&feature.shared.settings).speed_percent, percent);
        run(&mut feature, READ_CLIPBOARD).unwrap();
        let speed = lock(&model.readings).last().unwrap().speed;
        assert_eq!(speed, percent as f32 / 100.0, "the reading after it");
    }
}

#[test]
fn a_stop_of_one_reading_stops_only_that_one_and_tells_an_agent_nothing() {
    let model = Arc::new(ReadsSeven::default());
    let mut feature = seven_over(model.clone(), Arc::default());
    let stop =
        |feature: &mut ReadAloudFeature, args: Value| feature.handle(Command::new(STOP, args));
    for args in [
        json!({ "reading": 0 }),
        json!({ "reading": "7" }),
        json!({ "reading": -1 }),
    ] {
        assert!(stop(&mut feature, args.clone()).is_err(), "{args}");
    }
    assert_eq!(
        stop(&mut feature, json!({ "reading": 8 })).unwrap(),
        json!({ "stopped": null })
    );
    assert_eq!(
        run(&mut feature, STATUS).unwrap()["reading"],
        true,
        "7 still reads"
    );
    let agent = toolcrab_core::as_agent("claude", || stop(&mut feature, json!({ "reading": 7 })));
    assert_eq!(
        agent.unwrap(),
        json!({ "stopped": null }),
        "stopped, unsaid"
    );
    assert_eq!(run(&mut feature, STATUS).unwrap()["reading"], false);
}

#[test]
fn a_reading_uses_the_voices_stored_when_it_is_asked_for() {
    let model = Arc::new(ReadsSeven::default());
    let mut feature = seven_over(model.clone(), Arc::default());
    run(&mut feature, READ_CLIPBOARD).unwrap();
    feature.shared.set_settings(ReadAloudSettings {
        voice_ru: "ru-teen".into(),
        voice_de: "en-f1".into(),
        ..ReadAloudSettings::default()
    });
    run(&mut feature, READ_CLIPBOARD).unwrap();
    let readings = lock(&model.readings).clone();
    assert!(readings[0].voices.iter().all(Option::is_none));
    let chosen: Vec<&str> = readings[1].voices.iter().flatten().map(|v| v.id).collect();
    assert_eq!(
        chosen,
        ["ru-teen"],
        "another language's voice reads as auto"
    );
}

#[test]
fn a_reading_and_a_sample_ask_for_the_stored_countrys_portuguese() {
    let model = Arc::new(ReadsSeven::default());
    let mut feature = seven_over(model.clone(), Arc::default());
    for word in ["portugal", "brazil"] {
        feature.shared.set_settings(ReadAloudSettings {
            portuguese_numbers: word.into(),
            ..ReadAloudSettings::default()
        });
        run(&mut feature, READ_CLIPBOARD).unwrap();
        let sample = json!({ "language": "pt", "voice": AUTO });
        feature.handle(Command::new(PLAY_SAMPLE, sample)).unwrap();
    }
    let asked: Vec<Portuguese> = lock(&model.readings).iter().map(|r| r.portuguese).collect();
    assert_eq!(
        asked,
        [
            Portuguese::Portugal,
            Portuguese::Portugal,
            Portuguese::Brazil,
            Portuguese::Brazil
        ]
    );
}

#[test]
fn a_read_command_of_an_unready_model_is_refused_with_its_reason() {
    let (mut feature, dir) = reading_feature("feature-unready", false, Arc::default());
    wait_for_state(&mut feature, "no_model");
    assert_eq!(
        run(&mut feature, READ_SELECTION).unwrap_err().to_string(),
        "The voice model is not downloaded; download it in Settings → Read aloud."
    );
    assert_eq!(run(&mut feature, STATUS).unwrap()["reading"], false);
    feature.stop();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn no_room_shows_as_its_own_reason_in_the_status_and_a_reading_as_reading() {
    let status = Status {
        state: State::Ready,
        set: &SET,
        model: ModelState::Ready,
        delete_failure: None,
        reading: false,
        paused: false,
        sample: None,
        reading_number: None,
        no_room: Some(toolcrab_engine_kit::NoRoom {
            needs: 1_400_000_000,
            busy: 3_000_000_001,
        }),
    };
    let answer = status_json(&status, &ReadAloudSettings::default(), "en");
    assert_eq!(answer["state"], "unready");
    assert_eq!(answer["reason"], "no_room");
    assert_eq!(
        answer["detail"],
        "Not enough memory: the voice model needs 1400 MB, and other models in use take 3001 \
         MB. Try again once they are done."
    );
    let reading = Status {
        reading: true,
        paused: false,
        reading_number: None,
        no_room: None,
        ..status
    };
    let answer = status_json(&reading, &ReadAloudSettings::default(), "en");
    assert_eq!(
        (answer["state"].clone(), answer["reading"].clone()),
        (json!("ready"), json!(true))
    );
    let sample = Status {
        sample: Some(crate::service::Sampled {
            reading: 7,
            language: Language::En,
            voice: Some("en-m1"),
        }),
        ..reading
    };
    assert_eq!(
        status_json(&sample, &ReadAloudSettings::default(), "en"),
        answer,
        "a sample says no more than a reading"
    );
}

#[test]
fn every_read_error_is_translated_in_every_language() {
    use toolcrab_ui::i18n::LANGUAGES as UI_LANGUAGES;
    let failure = DownloadFailure {
        cause: FailureCause::Network,
        detail: "offline".into(),
    };
    let errors = [
        ReadError::Unready(Reason::Starting),
        ReadError::Unready(Reason::HelperMissing("/app/toolcrab-tts".into())),
        ReadError::Unready(Reason::EngineFailed(Fault::other("boom"))),
        ReadError::Unready(Reason::NoModel),
        ReadError::Unready(Reason::Downloading { done: 1, total: 2 }),
        ReadError::Unready(Reason::DownloadFailed(failure)),
        ReadError::NoRoom(toolcrab_engine_kit::NoRoom { needs: 1, busy: 2 }),
        ReadError::EmptyClipboard,
        ReadError::NothingSelected,
        ReadError::CopyFirst,
        ReadError::Recording,
        ReadError::FocusStayed,
        ReadError::Failed(Failure::NoOutput),
    ];
    for error in &errors {
        let english = read_error_text("en", error);
        for language in UI_LANGUAGES {
            let text = read_error_text(language.code, error);
            assert!(
                !text.starts_with("read_aloud.") && !text.contains("%{"),
                "{error:?} in {}: {text}",
                language.code
            );
            assert!(
                language.code == "en" || text != english,
                "{error:?} untranslated in {}",
                language.code
            );
        }
    }
}

#[test]
fn an_engine_that_did_not_start_keeps_its_raw_reason_for_the_answer_only() {
    let raw = "speech engine I/O: cannot start a thread (os error 35)";
    let error = ReadError::Unready(Reason::EngineFailed(Fault::other(raw)));
    assert_eq!(
        read_error_text("en", &error),
        "The speech engine did not start. Quit Toolcrab and open it again; the log says why."
    );
    for language in toolcrab_ui::i18n::LANGUAGES {
        let text = read_error_text(language.code, &error);
        assert!(!text.contains("os error"), "{}: {text}", language.code);
        assert!(!text.contains("speech engine I/O"), "{text}");
        assert!(text.contains("Toolcrab"), "{}: {text}", language.code);
        assert!(text.ends_with(['.', '。']), "{}: {text}", language.code);
    }
    let answer = outcome_json(1, Outcome::Failed(error)).unwrap_err();
    assert_eq!(
        answer.to_string(),
        format!("The speech engine did not start: {raw}")
    );
}

/// Every failure of a reading, its faults with `raw` as the reason.
fn failures(raw: &str) -> Vec<Failure> {
    let other = || Fault::other(raw);
    let caused = |cause| Fault {
        cause,
        reason: raw.into(),
    };
    let mut all = vec![
        Failure::NotRunning,
        Failure::Clipboard(other()),
        Failure::Selection(other()),
        Failure::NeedsAccessibility,
        Failure::NoOutput,
        Failure::Output(other()),
        Failure::EngineNotStarted(caused(Cause::NoPermission)),
        Failure::EngineNotStarted(other()),
        Failure::ModelNotLoaded(other()),
        Failure::EngineStopped(other()),
        Failure::Refused,
        Failure::Internal(other()),
    ];
    all.extend(
        Cause::ALL
            .into_iter()
            .filter(|cause| *cause != Cause::Other)
            .map(|cause| Failure::VoiceFile(caused(cause))),
    );
    all
}

#[test]
fn each_failure_of_a_reading_says_why_in_each_language_and_its_raw_reason_to_the_caller_only() {
    let raw = "raw detail (os error 13)";
    let all = failures(raw);
    let english: Vec<String> = all
        .iter()
        .map(|why| read_error_text("en", &ReadError::Failed(why.clone())))
        .collect();
    assert_eq!(
        english[3],
        "Reading aloud failed: Toolcrab is not allowed to read the selected text. Allow it in \
         System Settings → Privacy & Security → Accessibility, then try again."
    );
    for language in toolcrab_ui::i18n::LANGUAGES {
        let code = language.code;
        let mut seen: Vec<String> = Vec::new();
        for (why, english) in all.iter().zip(&english) {
            let error = ReadError::Failed(why.clone());
            let text = read_error_text(code, &error);
            assert!(!text.contains("raw detail"), "{code}: {text}");
            assert!(!text.contains("os error"), "{code}: {text}");
            assert!(!text.contains("%{"), "{code}: {text}");
            assert!(!text.contains("read_aloud."), "{code}: {text}");
            assert!(text.ends_with(['.', '。']), "{code}: {text}");
            assert!(!seen.contains(&text), "{code}: {text} twice");
            let said = failure_text(code, why);
            assert!(text.ends_with(&said), "{code}: {text}");
            assert!(
                code == "en" || !english.ends_with(&said),
                "{why:?} untranslated in {code}"
            );
            seen.push(text);
        }
    }
    for why in all {
        let detail = why.detail().to_owned();
        assert!(!detail.is_empty(), "{why:?}");
        let answer = outcome_json(1, Outcome::Failed(ReadError::Failed(why))).unwrap_err();
        assert_eq!(
            answer.to_string(),
            format!("Reading aloud failed: {detail}")
        );
    }
}

#[test]
fn a_reading_that_failed_logs_its_raw_reason_once_and_answers_with_it() {
    capture_logs();
    let raw = "the clipboard's owner of this test is gone (os error 32)";
    let sources = Arc::new(FakeSources::default());
    *sources.clipboard.lock().unwrap() = Err(Failure::Clipboard(Fault::other(raw)));
    let (mut feature, dir) = reading_feature("feature-unread", true, sources);
    wait_for_state(&mut feature, "ready");
    let answer = run(&mut feature, READ_CLIPBOARD).and_then(|begun| follow(&mut feature, begun));
    assert_eq!(
        answer.unwrap_err().to_string(),
        format!("Reading aloud failed: {raw}")
    );
    let lines: Vec<String> = logged()
        .into_iter()
        .filter(|line| line.contains(raw))
        .collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
    feature.stop();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_reading_refused_before_it_started_is_logged_too() {
    capture_logs();
    let sources = Arc::new(FakeSources::default());
    let (mut feature, dir) = reading_feature("feature-refused", true, sources);
    wait_for_state(&mut feature, "ready");
    let model = feature.service().model().unwrap();
    feature.stop();
    let refused = read(
        &*model,
        reading(&ReadAloudSettings::default(), Source::Clipboard),
    )
    .unwrap_err();
    assert_eq!(
        refused.to_string(),
        "Reading aloud failed: Read aloud is not running"
    );
    let lines = toolcrab_core::testing::logged_here();
    let told = |line: &&String| line.contains("a reading did not start: NotRunning");
    assert_eq!(lines.iter().filter(told).count(), 1, "{lines:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_failed_deletion_logs_the_error_once_with_its_file_and_answers_without_it() {
    capture_logs();
    let (mut feature, dir) =
        reading_feature("feature-undeleted", true, Arc::new(FakeSources::default()));
    wait_for_state(&mut feature, "ready");
    let codec = dir.join(service::testing::SET.codec.name);
    std::fs::remove_file(&codec).unwrap();
    std::fs::create_dir(&codec).unwrap();
    run(&mut feature, MODEL_DELETE).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let answer = loop {
        let answer = run(&mut feature, STATUS).unwrap();
        if answer.get("delete_error").is_some() {
            break answer;
        }
        assert!(Instant::now() < deadline, "no failure: {answer}");
        std::thread::sleep(Duration::from_millis(1));
    };
    let path = codec.display().to_string();
    assert!(!answer.to_string().contains(&path), "{answer}");
    let lines: Vec<String> = logged()
        .into_iter()
        .filter(|line| line.contains(&path))
        .collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("was not deleted"), "{lines:?}");
    feature.stop();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_reading_number_is_never_given_again_by_a_model_started_anew() {
    let sources = Arc::new(FakeSources::default());
    sources.copy("Words.");
    let (mut feature, dir) = reading_feature("feature-anew", true, sources.clone());
    wait_for_state(&mut feature, "ready");
    let started = run(&mut feature, READ_CLIPBOARD).unwrap();
    let old = started["reading"].as_u64().unwrap();
    follow(&mut feature, started).unwrap();
    feature.stop();
    feature.start().unwrap();
    wait_for_state(&mut feature, "ready");
    let new = run(&mut feature, READ_CLIPBOARD).unwrap()["reading"]
        .as_u64()
        .unwrap();
    assert!(new > old, "{new} after {old}");
    let asked = feature
        .handle(Command::new(READ_RESULT, json!({ "reading": old })))
        .unwrap();
    assert_eq!(
        asked,
        json!({ "reading": old, "state": "replaced" }),
        "never the new one's"
    );
    feature.stop();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_given_text_is_read_and_never_shows_in_an_answer_a_status_or_a_log() {
    capture_logs();
    let from = logged().len();
    let secret = "Quokka marmalade on the windowsill.";
    let (mut feature, dir) = reading_feature("feature-given", true, Arc::default());
    wait_for_state(&mut feature, "ready");
    let service = feature.service().clone();
    let id = service.read_text(secret.into(), Vec::new()).unwrap();
    let asked = feature
        .handle(Command::new(READ_RESULT, json!({ "reading": id })))
        .unwrap();
    let ended = follow(&mut feature, asked).unwrap();
    assert!(
        ["speaking", "finished"].contains(&ended["state"].as_str().unwrap()),
        "{ended}"
    );
    let status = run(&mut feature, STATUS).unwrap();
    let nothing = service.read_text(".".into(), Vec::new()).unwrap();
    let asked = feature.handle(Command::new(READ_RESULT, json!({ "reading": nothing })));
    let refused = asked
        .and_then(|asked| follow(&mut feature, asked))
        .unwrap_err()
        .to_string();
    assert_eq!(refused, "Nothing is selected.");

    let replaced = service.read_text(secret.into(), Vec::new()).unwrap();
    let last = service.read_text("Other words here.".into(), Vec::new());
    assert!(last.is_some_and(|last| last > replaced));
    let replaced = feature
        .handle(Command::new(READ_RESULT, json!({ "reading": replaced })))
        .unwrap();
    assert_eq!(replaced["state"], "replaced", "{replaced}");
    let model = Arc::downgrade(&service.model().unwrap());
    feature.stop();
    until("the readings' threads", || model.strong_count() == 0);

    let said = [
        ended.to_string(),
        status.to_string(),
        refused,
        replaced.to_string(),
    ];
    let logged = logged().split_off(from);
    assert!(
        logged.iter().any(|line| line.contains("NothingSelected")),
        "the reading's end is logged: {logged:?}"
    );
    for text in said.iter().chain(&logged) {
        assert!(!text.contains("Quokka"), "{text}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_given_text_is_not_read_while_the_voice_model_is_not_ready_or_the_module_is_off() {
    let (mut feature, dir) = reading_feature("feature-given-unready", false, Arc::default());
    wait_for_state(&mut feature, "no_model");
    assert_eq!(
        feature.service().read_text("Words.".into(), Vec::new()),
        None
    );
    feature.stop();
    std::fs::remove_dir_all(&dir).unwrap();
    let off = feature.service();
    assert_eq!(off.read_text("Words.".into(), Vec::new()), None);
}

#[test]
fn what_a_refused_reading_tells_may_take_the_settings() {
    let (done, wait) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let dir = folder("feature-hooks-settings");
        let at = dir.clone();
        let service = ReadAloudService::new(Box::new(move |keep, hooks| {
            let deps = Deps {
                sounds: Arc::new(FakeSounds {
                    tell: Some(hooks.tell),
                    ..FakeSounds::default()
                }),
                ..deps(&at, true, Arc::new(FakeFetch::default()), None)
            };
            Ok(service::start(deps, keep, hooks.publish)? as Arc<dyn Model>)
        }));
        let mut feature = ReadAloudFeature {
            hold_selections: Holds::default().source(),
            ..ReadAloudFeature::new(service)
        };
        feature.start().unwrap();
        wait_for_state(&mut feature, "no_model");
        let shared = feature.shared();
        let (changes, refusals) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (count, seen) = (changes.clone(), Arc::downgrade(&shared));
        shared.set_on_change(Arc::new(move || {
            let _ = lock(&seen.upgrade().unwrap().settings).speed();
            count.fetch_add(1, Ordering::SeqCst);
        }));
        let (count, seen) = (refusals.clone(), Arc::downgrade(&shared));
        shared.set_on_refused(Arc::new(move |_| {
            seen.upgrade()
                .unwrap()
                .set_settings(ReadAloudSettings::default());
            count.fetch_add(1, Ordering::SeqCst);
        }));
        for (asked, name) in [READ_SELECTION, READ_CLIPBOARD].into_iter().enumerate() {
            assert!(run(&mut feature, name).is_err(), "{name}: no model");
            assert_eq!(refusals.load(Ordering::SeqCst), asked + 1, "{name}");
        }
        assert!(changes.load(Ordering::SeqCst) >= 2);
        feature.stop();
        std::fs::remove_dir_all(&dir).unwrap();
        done.send(()).unwrap();
    });
    wait.recv_timeout(Duration::from_secs(10))
        .expect("the refused readings end");
}

#[test]
fn another_holders_stop_leaves_no_status_and_the_module_can_start_again() {
    let (mut feature, dir) = reading_feature("feature-foreign-stop", true, Arc::default());
    let shared = feature.shared();
    let holder = feature.service().clone();
    wait_for_state(&mut feature, "ready");
    until("the published status", || {
        shared
            .status()
            .is_some_and(|status| status.state == State::Ready)
    });
    let seen = Arc::<Mutex<Vec<bool>>>::default();
    let (into, of) = (seen.clone(), Arc::downgrade(&shared));
    shared.set_on_change(Arc::new(move || {
        lock(&into).push(of.upgrade().unwrap().status().is_some());
    }));

    holder.stop();
    assert!(shared.status().is_none(), "the page shows it not running");
    assert_eq!(*lock(&seen), [false], "the UI hears of it, with the truth");
    for name in [STATUS, READ_CLIPBOARD, STOP] {
        assert_eq!(
            run(&mut feature, name).unwrap_err().to_string(),
            "Read aloud is not running",
            "{name}"
        );
    }

    feature.stop();
    assert!(shared.status().is_none());
    feature.start().unwrap();
    wait_for_state(&mut feature, "ready");
    until("the status again", || shared.status().is_some());
    feature.stop();
    assert!(shared.status().is_none(), "its own stop too");
    std::fs::remove_dir_all(&dir).unwrap();
}
