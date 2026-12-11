//! Other apps lowered while a reading sounds: from its player's start to its end, never while
//! paused, at the level the settings give at that moment.

use super::controls::{control, controlled};
use super::*;

const LEVEL: Option<f32> = Some(0.2);

/// Each level the ducking applied, from the one applied when this is called.
fn applied(rig: &Rig) -> Receiver<Option<f32>> {
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    rig.ducking.connect(Box::new(move |level| {
        let _ = lock(&tx).send(level);
    }));
    rx
}

fn ducked(rig: &Rig, level: Option<f32>) -> Receiver<Option<f32>> {
    Model::set_duck(&*rig.model, level);
    applied(rig)
}

#[test]
fn other_apps_are_lowered_once_the_speech_sounds_and_come_back_when_it_finishes() {
    let rig = Rig::new("duck-finish");
    let levels = ducked(&rig, LEVEL);
    rig.gates.chunk.set(Some(0));
    let id = rig.read_text("First one here. Second one here.");
    until("the first piece", || rig.gates.chunk.waits());
    assert_eq!(
        rig.ducking.level(),
        None,
        "nothing sounds while it prepares"
    );
    rig.gates.chunk.set(Some(toolcrab_tts::fake::CHUNKS));
    until("the sound", || {
        rig.outcome(id) == Outcome::Speaking { cut: false }
    });
    assert_eq!(rig.ducking.level(), LEVEL);
    rig.open();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(rig.ducking.level(), None);
    assert_eq!(levels.try_iter().collect::<Vec<_>>(), [None, LEVEL, None]);
}

/// Ends the reading of the given number.
type End = fn(&Rig, u64);

#[test]
fn every_other_end_gives_the_apps_back() {
    let ends: [(&str, End); 4] = [
        ("duck-stop", |rig, _| {
            Model::stop_reading(&*rig.model);
        }),
        ("duck-panic", |rig, id| {
            rig.gates.panic.store(true, Ordering::SeqCst);
            rig.open();
            assert!(matches!(rig.ended(id), Outcome::Failed(_)));
        }),
        ("duck-module-stop", |rig, _| Model::stop(&*rig.model)),
        ("duck-overtaken", |rig, _| {
            rig.open();
            let id = rig.read_text("Next.");
            assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
        }),
    ];
    for (name, end) in ends {
        let rig = Rig::new(name);
        Model::set_duck(&*rig.model, LEVEL);
        let id = rig.speaking();
        assert_eq!(rig.ducking.level(), LEVEL, "{name}");
        end(&rig, id);
        until("the release", || rig.ducking.level().is_none());
        rig.silent();
        assert_eq!(rig.ducking.level(), None, "{name}");
        rig.gates.panic.store(false, Ordering::SeqCst);
        rig.open();
    }
}

#[test]
fn a_pause_gives_the_apps_back_and_a_resume_lowers_them_again() {
    let rig = Rig::new("duck-pause");
    let levels = ducked(&rig, LEVEL);
    let id = rig.speaking();
    assert_eq!(control(&rig, Control::Pause), Ok(()));
    assert_eq!(rig.ducking.level(), None, "at once");
    Model::set_duck(&*rig.model, Some(0.5));
    assert_eq!(
        rig.ducking.level(),
        None,
        "a new level waits for the resume"
    );
    assert_eq!(control(&rig, Control::Resume), Ok(()));
    assert_eq!(rig.ducking.level(), Some(0.5));
    rig.open();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(
        levels.try_iter().collect::<Vec<_>>(),
        [None, LEVEL, None, Some(0.5), None]
    );
}

#[test]
fn a_reading_ended_by_the_pause_limit_leaves_the_apps_as_they_are() {
    let (rig, hand, _) = controlled("duck-limit", SIX.len());
    let levels = ducked(&rig, LEVEL);
    rig.sounds.hold.store(true, Ordering::SeqCst);
    let id = rig.read_text(SIX);
    until("the sound", || {
        rig.outcome(id) == Outcome::Speaking { cut: false }
    });
    assert_eq!(control(&rig, Control::Pause), Ok(()));
    hand.ms.store(1_000, Ordering::SeqCst);
    assert_eq!(rig.ended(id), Outcome::Stopped);
    assert_eq!(levels.try_iter().collect::<Vec<_>>(), [None, LEVEL, None]);
}

#[test]
fn with_the_setting_off_other_apps_are_never_lowered() {
    let rig = Rig::new("duck-off");
    let levels = ducked(&rig, None);
    let id = rig.speaking();
    assert_eq!(control(&rig, Control::Pause), Ok(()));
    assert_eq!(control(&rig, Control::Resume), Ok(()));
    rig.open();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(levels.try_iter().collect::<Vec<_>>(), [None]);
}

#[test]
fn a_setting_changed_mid_reading_applies_at_once() {
    let rig = Rig::new("duck-change");
    let levels = ducked(&rig, LEVEL);
    let id = rig.speaking();
    for level in [Some(0.0), Some(1.0), None, Some(0.5)] {
        Model::set_duck(&*rig.model, level);
        assert_eq!(rig.ducking.level(), level);
    }
    rig.open();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(
        levels.try_iter().collect::<Vec<_>>(),
        [None, LEVEL, Some(0.0), Some(1.0), None, Some(0.5), None]
    );
}

#[test]
fn with_a_dictation_holding_too_the_lowest_level_wins_and_each_release_is_its_own() {
    let rig = Rig::new("duck-both");
    Model::set_duck(&*rig.model, LEVEL);
    let dictation = rig.ducking.holder();
    dictation.set(Some(0.5));
    let id = rig.speaking();
    assert_eq!(rig.ducking.level(), LEVEL, "the reading's is lower");
    assert_eq!(control(&rig, Control::Pause), Ok(()));
    assert_eq!(rig.ducking.level(), Some(0.5), "the dictation's stays");
    assert_eq!(control(&rig, Control::Resume), Ok(()));
    dictation.set(Some(0.1));
    assert_eq!(rig.ducking.level(), Some(0.1), "the dictation's is lower");
    dictation.set(None);
    assert_eq!(rig.ducking.level(), LEVEL, "the reading still holds");
    dictation.set(Some(0.5));
    Model::stop_reading(&*rig.model);
    assert_eq!(rig.ducking.level(), Some(0.5), "the dictation still holds");
    drop(dictation);
    assert_eq!(rig.ducking.level(), None);
    rig.silent();
    assert_ne!(rig.outcome(id), Outcome::Speaking { cut: false });
}
