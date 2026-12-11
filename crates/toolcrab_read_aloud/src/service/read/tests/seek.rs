//! A seek to a unit of the running reading: jumps inside the units voiced, voices on from a
//! unit past them, refuses one past the text, and ends clean with the reading.

use super::controls::{
    LONG, at, at_second_unit, control, controlled, paused, play, player_paused, unit,
};
use super::*;

/// The reading's progress, kept past its end.
fn progress(rig: &Rig) -> Arc<Progress> {
    lock(&rig.model.inner).job.clone().unwrap().progress.clone()
}

/// Each unit the player told it plays, in order.
fn heard(progress: &Progress) -> Vec<usize> {
    lock(&progress.played).heard.clone()
}

fn spoken_is(rig: &Rig, texts: &[&str]) -> bool {
    rig.spoken() == texts && !rig.engine().state().busy
}

#[test]
fn a_seek_back_or_to_the_unit_playing_jumps_at_once_and_never_takes_the_model_again() {
    let (rig, _, moves) = controlled("seek-back", LONG.len());
    let id = at_second_unit(&rig, &moves, LONG);
    let trail = progress(&rig);
    until("every unit voiced, the model free", || {
        rig.spoken().len() == 3 && !rig.loaded()
    });
    play(&rig, 300);
    assert_eq!(
        control(&rig, Control::Seek(0)),
        Ok(()),
        "back one, to the first"
    );
    assert_eq!(unit(&rig), Some(0), "the place moves at once");
    until("unit 0's start", || at(&rig) == Some((0, 0)));
    play(&rig, 300);
    assert_eq!(
        control(&rig, Control::Seek(1)),
        Ok(()),
        "on, inside the units voiced"
    );
    until("unit 1's start", || {
        at(&rig) == Some((1, 0)) && unit(&rig) == Some(1)
    });
    play(&rig, 300);
    assert!(matches!(at(&rig), Some((1, sample)) if sample > 0));
    assert_eq!(control(&rig, Control::Seek(1)), Ok(()), "the unit playing");
    until("unit 1's start again", || at(&rig) == Some((1, 0)));
    *lock(&rig.sounds.budget) = None;
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(heard(&trail), [0, 1, 0, 1, 1, 2]);
    assert_eq!(rig.spoken().len(), 3, "nothing voiced again");
    assert_eq!(
        rig.engine().loader().0.loads(),
        1,
        "the model never loads again"
    );
}

#[test]
fn a_seek_on_inside_the_window_jumps_and_the_window_follows() {
    let (rig, _, _) = controlled("seek-window", SIX.len());
    let id = waiting(&rig);
    let trail = progress(&rig);
    assert_eq!(control(&rig, Control::Seek(2)), Ok(()));
    assert_eq!(unit(&rig), Some(2));
    until("unit 2, two ahead of it", || {
        at(&rig) == Some((2, 0)) && spoken_is(&rig, &["One.", "Two.", "Three.", "Four.", "Five."])
    });
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(
        heard(&trail),
        [0, 2, 3, 4, 5],
        "nothing of unit 1 after the jump"
    );
    assert_eq!(rig.spoken().len(), 6);
}

#[test]
fn a_seek_past_the_window_drops_its_sound_and_never_voices_the_units_between() {
    let (rig, _, _) = controlled("seek-past", SIX.len());
    let id = waiting(&rig);
    let trail = progress(&rig);
    assert_eq!(control(&rig, Control::Seek(4)), Ok(()));
    assert_eq!(
        unit(&rig),
        Some(4),
        "the place moves before the sound is ready"
    );
    assert_eq!(Model::place(&*rig.model).unwrap().text, "Five.");
    until("units 4 and 5 voiced", || {
        spoken_is(&rig, &["One.", "Two.", "Three.", "Five.", "Six."])
    });
    assert_eq!(unit(&rig), Some(4), "never back to the old place");
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(heard(&trail), [0, 4, 5]);
    assert_eq!(rig.spoken().len(), 5, "unit 3 never voiced");
    assert_eq!(rig.engine().loader().0.loads(), 1);
}

#[test]
fn a_seek_to_the_last_unit_plays_it_and_ends() {
    let (rig, _, _) = controlled("seek-last", SIX.len());
    let id = waiting(&rig);
    let trail = progress(&rig);
    assert_eq!(control(&rig, Control::Seek(5)), Ok(()));
    until("unit 5 voiced", || {
        spoken_is(&rig, &["One.", "Two.", "Three.", "Six."])
    });
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(heard(&trail), [0, 5]);
}

#[test]
fn a_seek_at_or_past_the_units_count_is_refused_and_changes_nothing() {
    let (rig, _, _) = controlled("seek-refused", SIX.len());
    let id = waiting(&rig);
    let trail = progress(&rig);
    for n in [6, 7, usize::MAX] {
        assert_eq!(
            control(&rig, Control::Seek(n)),
            Err(ControlError::NoSuchUnit),
            "{n}"
        );
    }
    assert_eq!(unit(&rig), Some(0));
    assert!(lock(&job_of(&rig).controls).0.is_empty(), "nothing queued");
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(heard(&trail), [0, 1, 2, 3, 4, 5]);
    assert_eq!(
        control(&rig, Control::Seek(0)),
        Err(ControlError::NothingRead)
    );
}

fn job_of(rig: &Rig) -> Arc<Job> {
    lock(&rig.model.inner).job.clone().unwrap()
}

#[test]
fn a_seek_while_paused_stays_paused_and_the_resume_plays_from_its_unit() {
    let (rig, _, _) = controlled("seek-paused", SIX.len());
    let id = waiting(&rig);
    let trail = progress(&rig);
    assert_eq!(control(&rig, Control::Pause), Ok(()));
    assert_eq!(control(&rig, Control::Seek(4)), Ok(()));
    until("units 4 and 5 voiced", || {
        spoken_is(&rig, &["One.", "Two.", "Three.", "Five.", "Six."])
    });
    assert!(paused(&rig) && player_paused(&rig));
    until("unit 4 told", || heard(&trail) == [0, 4]);
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert_eq!(
        rig.sounds.heard.load(Ordering::SeqCst),
        0,
        "nothing heard while paused"
    );
    assert_eq!(control(&rig, Control::Resume), Ok(()));
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(heard(&trail), [0, 4, 5]);
}

#[test]
fn a_seek_while_the_model_loads_voices_from_its_unit_only() {
    let (rig, _, _) = controlled("seek-load", SIX.len());
    rig.gates.load.set(Some(0));
    let id = rig.read_text(SIX);
    until("the load", || rig.gates.load.waits());
    let trail = progress(&rig);
    assert_eq!(control(&rig, Control::Seek(3)), Ok(()), "before any sound");
    assert_eq!(unit(&rig), Some(3));
    rig.gates.load.set(None);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(heard(&trail), [3, 4, 5], "nothing of unit 0 heard");
    assert_eq!(
        rig.spoken(),
        ["One.", "Four.", "Five.", "Six."],
        "unit 0 was under way, then dropped; units 1 and 2 never voiced"
    );
}

#[test]
fn quick_seeks_reach_the_player_in_order_and_the_last_wins() {
    let (rig, _, _) = controlled("seek-quick", SIX.len());
    let id = waiting(&rig);
    let trail = progress(&rig);
    for n in [4, 5] {
        assert_eq!(control(&rig, Control::Seek(n)), Ok(()));
    }
    assert_eq!(unit(&rig), Some(5));
    until("unit 5 voiced", || {
        rig.spoken().last().is_some_and(|text| text == "Six.") && !rig.engine().state().busy
    });
    // Unit 4 is voiced only when the first seek's voicing got under way before the second.
    let spoken = rig.spoken();
    assert!(
        spoken == ["One.", "Two.", "Three.", "Six."]
            || spoken == ["One.", "Two.", "Three.", "Five.", "Six."],
        "{spoken:?}"
    );
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(heard(&trail), [0, 5], "unit 4 never heard");

    let id = waiting(&rig);
    let again = progress(&rig);
    for n in [2, 1] {
        assert_eq!(control(&rig, Control::Seek(n)), Ok(()));
    }
    until("unit 1", || {
        at(&rig) == Some((1, 0)) && unit(&rig) == Some(1)
    });
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(heard(&again), [0, 1, 2, 3, 4, 5]);
}

#[test]
fn a_stop_or_the_pause_limit_after_a_seek_ends_the_reading_clean() {
    let (rig, hand, _) = controlled("seek-stop", SIX.len());
    let id = waiting(&rig);
    assert_eq!(control(&rig, Control::Seek(4)), Ok(()));
    Model::stop_reading(&*rig.model);
    assert!(!rig.reading(), "at once");
    assert_eq!(rig.outcome(id), Outcome::Stopped);
    rig.silent();
    until("the unload", || !rig.loaded());
    assert!(
        Model::place(&*rig.model).is_none(),
        "the texts go with the end"
    );

    let id = waiting(&rig);
    assert_eq!(control(&rig, Control::Pause), Ok(()));
    assert_eq!(control(&rig, Control::Seek(5)), Ok(()));
    hand.ms.store(1_000, Ordering::SeqCst);
    assert_eq!(rig.ended(id), Outcome::Stopped);
    rig.silent();
    until("the unload", || !rig.loaded());
    assert_eq!(rig.cues(), [Cue::Accepted, Cue::Accepted], "no error cue");
}

#[test]
fn a_seek_back_past_the_sound_kept_after_the_model_was_freed_takes_it_again() {
    let (rig, _, _) = controlled("seek-reload", SIX.len());
    let id = waiting(&rig);
    let trail = progress(&rig);
    assert_eq!(control(&rig, Control::Seek(4)), Ok(()));
    until("every unit voiced, the model free", || {
        spoken_is(&rig, &["One.", "Two.", "Three.", "Five.", "Six."]) && !rig.loaded()
    });
    assert_eq!(control(&rig, Control::Seek(1)), Ok(()));
    until("units 1 to 3 voiced again", || {
        spoken_is(
            &rig,
            &[
                "One.", "Two.", "Three.", "Five.", "Six.", "Two.", "Three.", "Four.",
            ],
        )
    });
    assert_eq!(rig.engine().loader().0.loads(), 2, "loaded again for them");
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(heard(&trail), [0, 4, 1, 2, 3, 4, 5]);
    until("the unload", || !rig.loaded());
}

#[test]
fn seeks_racing_the_end_of_the_reading_end_it_clean() {
    let (rig, _, _) = controlled("seek-race", SIX.len());
    let id = rig.read_text(SIX);
    for n in 0..200 {
        match control(&rig, Control::Seek(5 - n % 2)) {
            Ok(()) | Err(ControlError::NoSuchUnit) => {}
            Err(ControlError::NothingRead) => break,
        }
    }
    assert!(matches!(
        rig.ended(id),
        Outcome::Finished { cut: false } | Outcome::Stopped
    ));
    rig.silent();
    until("the unload", || !rig.loaded());
    assert!(Model::place(&*rig.model).is_none());
}
