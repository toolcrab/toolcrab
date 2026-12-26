//! A seek to a unit of the running reading: jumps inside the units voiced, voices on from a
//! unit past them, refuses one past the text, and ends clean with the reading.

use super::controls::{
    LONG, at, at_second_unit, control, controlled, paused, play, player_paused, unit,
};
use super::*;

/// The reading's progress, kept past its end.
fn progress(rig: &Rig) -> Arc<Progress> {
    job_of(rig).progress.clone()
}

/// Whether the place's speech is heard; `None` without a place.
fn heard(rig: &Rig) -> Option<bool> {
    Model::place(&*rig.model).map(|place| place.heard)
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
    assert_eq!(told(&trail), [0, 1, 0, 1, 1, 2]);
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
        told(&trail),
        [0, 2, 3, 4, 5],
        "nothing of unit 1 after the jump"
    );
    assert_eq!(rig.spoken().len(), 6);
}

#[test]
fn a_seek_past_the_window_drops_its_sound_and_never_voices_the_units_between() {
    let (rig, _, moves) = controlled("seek-past", SIX.len());
    let id = waiting(&rig);
    let trail = progress(&rig);
    assert_eq!(heard(&rig), Some(true), "unit 0 sounds");
    assert_eq!(control(&rig, Control::Seek(4)), Ok(()));
    assert_eq!(
        unit(&rig),
        Some(4),
        "the place moves before the sound is ready"
    );
    assert_eq!(Model::place(&*rig.model).unwrap().text(), "Five.");
    assert_eq!(heard(&rig), Some(false), "the seek waits for its sound");
    let moved = moves.count();
    until("units 4 and 5 voiced", || {
        spoken_is(&rig, &["One.", "Two.", "Three.", "Five.", "Six."])
    });
    until("unit 4 told", || told(&trail) == [0, 4]);
    assert_eq!(heard(&rig), Some(true), "unit 4 sounds");
    assert_eq!(
        moves.count(),
        moved + 1,
        "its sound tells the player, the unit unchanged"
    );
    assert_eq!(unit(&rig), Some(4), "never back to the old place");
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(told(&trail), [0, 4, 5]);
    assert_eq!(rig.spoken().len(), 5, "unit 3 never voiced");
    assert_eq!(rig.engine().loader().0.loads(), 1);
}

#[test]
fn a_repeat_or_previous_after_a_far_seek_waits_for_the_seeks_sound() {
    for (name, after) in [
        ("seek-repeat", Control::Repeat),
        ("seek-previous", Control::Previous),
    ] {
        let (rig, _, moves) = controlled(name, SIX.len());
        let id = waiting(&rig);
        let trail = progress(&rig);
        rig.gates.chunk.set(Some(0));
        assert_eq!(control(&rig, Control::Seek(4)), Ok(()), "{name}");
        assert_eq!(control(&rig, after), Ok(()), "{name}");
        assert_eq!(heard(&rig), Some(false), "{name}: unit 4 not voiced yet");
        until("the controls done, unit 4 voicing", || {
            !lock(&job_of(&rig).controls).1 && rig.gates.chunk.waits()
        });
        assert_eq!(heard(&rig), Some(false), "{name}: still nothing plays");
        assert_eq!(told(&trail), [0], "{name}");
        let moved = moves.count();
        rig.gates.chunk.set(None);
        until("unit 4 told", || told(&trail) == [0, 4]);
        until("the move told", || moves.count() > moved);
        assert_eq!(heard(&rig), Some(true), "{name}: unit 4 sounds");
        assert_eq!(unit(&rig), Some(4), "{name}");
        rig.sounds.hold.store(false, Ordering::SeqCst);
        assert_eq!(rig.ended(id), Outcome::Finished { cut: false }, "{name}");
    }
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
    assert_eq!(told(&trail), [0, 5]);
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
    assert_eq!(told(&trail), [0, 1, 2, 3, 4, 5]);
    assert_eq!(
        control(&rig, Control::Seek(0)),
        Err(ControlError::NothingRead)
    );
}

#[test]
fn a_seek_while_paused_stays_paused_and_the_resume_plays_from_its_unit() {
    let (rig, _, _) = controlled("seek-paused", SIX.len());
    let id = waiting(&rig);
    let trail = progress(&rig);
    assert_eq!(control(&rig, Control::Pause), Ok(()));
    assert_eq!(control(&rig, Control::Seek(4)), Ok(()));
    assert_eq!(
        heard(&rig),
        Some(false),
        "paused, the seek's unit not yet told"
    );
    until("units 4 and 5 voiced", || {
        spoken_is(&rig, &["One.", "Two.", "Three.", "Five.", "Six."])
    });
    assert!(paused(&rig) && player_paused(&rig));
    until("unit 4 told", || told(&trail) == [0, 4]);
    assert_eq!(heard(&rig), Some(true));
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert_eq!(
        rig.sounds.heard.load(Ordering::SeqCst),
        0,
        "nothing heard while paused"
    );
    assert_eq!(control(&rig, Control::Resume), Ok(()));
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(told(&trail), [0, 4, 5]);
}

#[test]
fn the_speech_is_heard_from_the_players_start_and_the_start_is_published() {
    let (rig, _, _) = controlled("heard-start", SIX.len());
    rig.gates.load.set(Some(0));
    let id = rig.read_text(SIX);
    until("the load", || rig.gates.load.waits());
    assert_eq!(heard(&rig), Some(false), "prepared, the model loads");
    let published = lock(&rig.published).len();
    rig.sounds.hold.store(true, Ordering::SeqCst);
    rig.gates.load.set(None);
    until("the player started", || heard(&rig) == Some(true));
    assert!(
        lock(&rig.published).len() > published,
        "the start is published, so the player looks again"
    );
    assert_eq!(
        heard(&rig),
        Some(true),
        "still heard while the output holds"
    );
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(heard(&rig), None, "no place once it ends");
}

#[test]
fn a_seek_while_the_model_loads_voices_from_its_unit_only() {
    let (rig, _, _) = controlled("seek-load", SIX.len());
    rig.gates.load.set(Some(0));
    let id = rig.read_text(SIX);
    until("the load", || rig.gates.load.waits());
    let trail = progress(&rig);
    assert_eq!(
        heard(&rig),
        Some(false),
        "the model loads: nothing heard yet"
    );
    assert_eq!(control(&rig, Control::Seek(3)), Ok(()), "before any sound");
    assert_eq!(unit(&rig), Some(3));
    assert_eq!(heard(&rig), Some(false));
    rig.gates.load.set(None);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(told(&trail), [3, 4, 5], "nothing of unit 0 heard");
    assert_eq!(
        rig.spoken(),
        ["One.", "Four.", "Five.", "Six."],
        "unit 0 was under way, then dropped; units 1 and 2 never voiced"
    );
}

#[test]
fn of_quick_seeks_the_last_wins() {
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
    assert_eq!(told(&trail), [0, 5], "unit 4 never heard");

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
    assert_eq!(told(&again), [0, 1, 2, 3, 4, 5]);
}

#[test]
fn a_stop_or_the_pause_limit_after_a_seek_ends_the_reading_clean() {
    let (rig, hand, _) = controlled("seek-stop", SIX.len());
    let id = waiting(&rig);
    assert_eq!(control(&rig, Control::Seek(4)), Ok(()));
    Model::stop_reading(&*rig.model, None);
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
    until("every unit voiced, the model free, unit 4 told", || {
        spoken_is(&rig, &["One.", "Two.", "Three.", "Five.", "Six."])
            && !rig.loaded()
            && told(&trail) == [0, 4]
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
    assert_eq!(told(&trail), [0, 4, 1, 2, 3, 4, 5]);
    until("the unload", || !rig.loaded());
}

#[test]
fn seeks_racing_the_end_of_the_reading_end_it_clean() {
    let (rig, _, _) = controlled("seek-race", SIX.len());
    rig.sounds.hold.store(true, Ordering::SeqCst);
    let id = rig.read_text(SIX);
    until("the place", || unit(&rig).is_some());
    rig.sounds.hold.store(false, Ordering::SeqCst);
    let (mut sought, mut n) = (0, 0_u64);
    let refused = loop {
        n += 1;
        // Back to the last unit ever further apart, so the reading ends; past the count between.
        let unit = if n.is_power_of_two() { 5 } else { 6 };
        match control(&rig, Control::Seek(unit)) {
            Ok(()) => sought += 1,
            Err(ControlError::NoSuchUnit) => {}
            Err(refused) => break refused,
        }
    };
    assert_eq!(refused, ControlError::NothingRead);
    assert!(sought > 0, "some seeks were done");
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    rig.silent();
    until("the unload", || !rig.loaded());
    assert!(Model::place(&*rig.model).is_none());
}

#[test]
fn a_push_that_drops_the_old_place_leaves_no_jump_for_the_controls_after_it() {
    let (rig, _, _) = controlled("seek-push-first", SIX.len());
    let id = waiting(&rig);
    let job = job_of(&rig);
    let trail = job.progress.clone();
    // As if a control were under way: the seek waits in the queue until done here.
    lock(&job.controls).1 = true;
    assert_eq!(control(&rig, Control::Seek(4)), Ok(()));
    until("unit 4 pushed, the old place dropped", || {
        !lock(&trail.played).stale && told(&trail) == [0, 4]
    });
    job.do_controls();
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(told(&trail), [0, 4, 5], "unit 4 never started again");
}

#[test]
fn a_seek_back_out_of_the_units_kept_while_the_last_one_ends_reads_on_from_it() {
    let (rig, hand, _) = controlled("seek-at-end", SIX.len());
    let id = waiting(&rig);
    let job = job_of(&rig);
    let trail = job.progress.clone();
    assert_eq!(control(&rig, Control::Seek(4)), Ok(()));
    until("every unit voiced, the model free, unit 4 told", || {
        spoken_is(&rig, &["One.", "Two.", "Three.", "Five.", "Six."])
            && !rig.loaded()
            && told(&trail) == [0, 4]
    });
    // A paused reading's wait looks at the clock: two looks are past the player's `end`.
    assert_eq!(control(&rig, Control::Pause), Ok(()));
    hand.set(1);
    assert_eq!(control(&rig, Control::Resume), Ok(()));
    assert!(!player_paused(&rig));
    {
        // Neither the feeder nor the controls reach the player until it finished.
        let _floor = lock(&job.floor);
        assert_eq!(control(&rig, Control::Seek(1)), Ok(()));
        rig.sounds.hold.store(false, Ordering::SeqCst);
        until("the old player's finish", || {
            lock(&trail.played).end == Some(PlayEnd::Finished)
        });
    }
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(told(&trail), [0, 4, 1, 2, 3, 4, 5]);
    assert_eq!(
        rig.spoken()[5..],
        ["Two.", "Three.", "Four.", "Five.", "Six."]
    );
    assert_eq!(rig.engine().loader().0.loads(), 2, "loaded again for them");
}

#[test]
fn an_output_that_fails_to_start_after_a_seek_reopens_the_player_ends_the_reading_as_failed() {
    let (rig, hand, _) = controlled("seek-reopen-fails", SIX.len());
    let id = waiting(&rig);
    let job = job_of(&rig);
    let trail = job.progress.clone();
    assert_eq!(control(&rig, Control::Seek(4)), Ok(()));
    until("every unit voiced, the model free", || {
        spoken_is(&rig, &["One.", "Two.", "Three.", "Five.", "Six."]) && !rig.loaded()
    });
    assert_eq!(control(&rig, Control::Pause), Ok(()));
    hand.set(1);
    assert_eq!(control(&rig, Control::Resume), Ok(()));
    assert!(!player_paused(&rig));
    {
        let _floor = lock(&job.floor);
        assert_eq!(control(&rig, Control::Seek(1)), Ok(()));
        rig.sounds.fail_start.store(true, Ordering::SeqCst);
        rig.sounds.hold.store(false, Ordering::SeqCst);
        until("the old player's finish", || {
            lock(&trail.played).end == Some(PlayEnd::Finished)
        });
    }
    let failed = ReadError::Failed("the device is gone".into());
    assert_eq!(rig.ended(id), Outcome::Failed(failed.clone()));
    assert_eq!(rig.cues(), [Cue::Accepted, Cue::Error]);
    assert_eq!(rig.sounds.notices(), [failed]);
    assert_eq!(rig.spoken().last().map(String::as_str), Some("Two."));
}

#[test]
fn a_seek_once_the_end_is_decided_is_refused_and_the_reading_finishes() {
    let (rig, _, _) = controlled("seek-too-late", SIX.len());
    let id = waiting(&rig);
    let job = job_of(&rig);
    assert_eq!(control(&rig, Control::Seek(4)), Ok(()));
    until("every unit voiced, the model free", || {
        spoken_is(&rig, &["One.", "Two.", "Three.", "Five.", "Six."]) && !rig.loaded()
    });
    let seek = {
        // The feeder decides the end, then waits here for the reading's lock in `end_job`.
        let inner = lock(&rig.model.inner);
        rig.sounds.hold.store(false, Ordering::SeqCst);
        until("the end decided", || lock(&job.progress.played).over);
        let model = rig.model.clone();
        let seek = std::thread::spawn(move || Model::control(&*model, Control::Seek(1)));
        drop(inner);
        seek
    };
    assert_eq!(seek.join().unwrap(), Err(ControlError::NothingRead));
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
}

#[test]
fn a_seek_before_the_text_is_prepared_or_after_it_is_gone_is_refused_as_nothing_read() {
    let (rig, _, _) = controlled("seek-unprepared", SIX.len());
    let (reached, read_reached) = std::sync::mpsc::channel();
    let (go, gone) = std::sync::mpsc::channel::<()>();
    *lock(&rig.sources.on_read) = Some(Box::new(move || {
        reached.send(()).unwrap();
        gone.recv().unwrap();
    }));
    rig.sounds.hold.store(true, Ordering::SeqCst);
    let id = rig.read_text(SIX);
    read_reached.recv().unwrap();
    assert_eq!(
        control(&rig, Control::Seek(0)),
        Err(ControlError::NothingRead)
    );
    go.send(()).unwrap();
    until("the text", || unit(&rig) == Some(0));
    assert_eq!(
        control(&rig, Control::Seek(6)),
        Err(ControlError::NoSuchUnit)
    );
    // The texts go before the reading lets go of the job.
    silence(job_of(&rig).halt());
    assert_eq!(
        control(&rig, Control::Seek(0)),
        Err(ControlError::NothingRead)
    );
    assert_eq!(rig.ended(id), Outcome::Stopped);
    rig.silent();
    until("the unload", || !rig.loaded());
}
