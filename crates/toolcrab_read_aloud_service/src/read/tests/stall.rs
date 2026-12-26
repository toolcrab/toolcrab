//! A stall: the player played every unit it was given while the next one is still voiced. The
//! user's player prepares again; the status and the agents never see it.

use toolcrab_tts::fake::CHUNKS;

use super::controls::{LONG, control, controlled, paused, player_paused};
use super::*;

/// The place as the user's player gets it.
fn place(rig: &Rig) -> ReadPlace {
    Model::place(&*rig.model).unwrap()
}

/// Reads `LONG` with unit 0 heard, then lets it play out while unit 1 waits at the engine.
fn stalled_after_unit_zero(rig: &Rig) -> u64 {
    rig.gates.chunk.set(Some(CHUNKS));
    *lock(&rig.sounds.budget) = Some(0);
    let id = rig.read_text(LONG);
    until("unit 0 heard", || {
        Model::place(&*rig.model).is_some_and(|place| place.unit == 0 && place.heard)
    });
    until("unit 1 voicing", || {
        rig.gates.chunk.waits() && rig.spoken().len() == 2
    });
    *lock(&rig.sounds.budget) = None;
    until("the stall", || place(rig).stalled);
    id
}

#[test]
fn a_stall_after_a_heard_unit_prepares_again_until_the_next_unit_sounds() {
    let (rig, _, _) = controlled("stall", LONG.len());
    let id = stalled_after_unit_zero(&rig);
    let stalled = place(&rig);
    assert_eq!(
        (stalled.unit, stalled.heard),
        (0, false),
        "the last unit heard"
    );
    let status = rig.model.status();
    assert!(status.reading && !status.paused);
    assert_eq!(rig.outcome(id), Outcome::Speaking { cut: false });
    // Unit 1 voiced: it sounds and is heard.
    *lock(&rig.sounds.budget) = Some(0);
    rig.gates.chunk.set(Some(CHUNKS));
    until("unit 1 heard", || {
        let place = place(&rig);
        place.unit == 1 && place.heard
    });
    assert!(!place(&rig).stalled);
    assert_eq!(
        rig.model.status(),
        status,
        "the status never shows the stall"
    );
    let progress = job_of(&rig).progress.clone();
    *lock(&rig.sounds.budget) = None;
    rig.open();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(told(&progress), [0, 1, 2]);
    let played = lock(&progress.played);
    assert!(!played.dry, "no stall is left after the last unit");
    assert_eq!(played.waits.first(), Some(&true));
}

#[test]
fn every_unit_voiced_in_time_never_stalls_and_the_last_one_ends_the_reading() {
    let (rig, _, _) = controlled("no-stall", LONG.len());
    rig.sounds.hold.store(true, Ordering::SeqCst);
    let id = rig.read_text(LONG);
    // The model is let go right after the player is told no unit follows.
    until("every unit voiced", || {
        rig.spoken().len() == 3
            && rig.outcome(id) == Outcome::Speaking { cut: false }
            && !rig.loaded()
    });
    let progress = job_of(&rig).progress.clone();
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(told(&progress), [0, 1, 2]);
    assert!(
        lock(&progress.played).waits.is_empty(),
        "the pauses between units are no stall"
    );
}

#[test]
fn paused_in_a_stall_looks_paused_and_resumed_prepares_again() {
    let (rig, _, _) = controlled("stall-pause", LONG.len());
    let id = stalled_after_unit_zero(&rig);
    control(&rig, Control::Pause).unwrap();
    assert!(player_paused(&rig));
    assert!(paused(&rig), "the bar looks paused (`ui::player::bar`)");
    assert_eq!(place(&rig).unit, 0);
    control(&rig, Control::Resume).unwrap();
    assert!(!paused(&rig));
    until("the stall again", || place(&rig).stalled);
    assert_eq!(place(&rig).unit, 0);
    rig.open();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
}

#[test]
fn a_stop_in_a_stall_ends_the_reading_and_its_bar() {
    let (rig, _, _) = controlled("stall-stop", LONG.len());
    let id = stalled_after_unit_zero(&rig);
    Model::stop_reading(&*rig.model, None);
    assert_eq!(rig.ended(id), Outcome::Stopped);
    assert!(Model::place(&*rig.model).is_none());
    assert!(!rig.model.status().reading, "the bar goes");
    rig.silent();
    assert_eq!(
        rig.spoken().len(),
        2,
        "the unit in work is not followed by more"
    );
}

#[test]
fn a_seek_in_a_stall_prepares_the_unit_sought_as_any_seek() {
    let (rig, _, _) = controlled("stall-seek", LONG.len());
    let id = stalled_after_unit_zero(&rig);
    control(&rig, Control::Seek(2)).unwrap();
    let sought = place(&rig);
    assert_eq!(
        (sought.unit, sought.heard, sought.stalled),
        (2, false, false)
    );
    let progress = job_of(&rig).progress.clone();
    rig.open();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(told(&progress).last(), Some(&2));
    assert!(!lock(&progress.played).dry);
}
