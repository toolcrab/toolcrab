//! Pause and resume of a recording: one dictation across the pause, nothing heard meanwhile in
//! its text or audio, the times, the ways to end it while paused, the reminder, the island.

use super::*;

/// One 6 s piece (`one`), in samples.
const ONE: usize = 6 * S;
/// The default `pause_reminder_minutes`, in ms.
const EVERY: u64 = 5 * 60 * 1000;

fn samples_of(rig: &Rig, id: &str) -> u32 {
    wav::sample_count(&rig.store().audio_path(id).unwrap()).unwrap()
}

/// Waits until the controller has handled what came before (a clock tick included).
fn settle(handle: &DictationHandle) {
    handle.note_close().unwrap();
}

fn reminders(rig: &Rig) -> usize {
    rig.glances
        .notices()
        .iter()
        .filter(|key| **key == STILL_PAUSED)
        .count()
}

fn activities(rig: &Rig) -> Vec<Activity> {
    lock(&rig.glances.0)
        .iter()
        .filter_map(|glance| match glance {
            Glance::SetActivity(activity) => Some(activity.clone()),
            _ => None,
        })
        .collect()
}

/// Paused: a steady warning while quiet, a continuous one while speech is `heard`; its row
/// opens the dictation section.
fn held(heard: bool) -> Activity {
    Activity {
        id: ACTIVITY,
        glyph: Glyph::Dictation,
        text: Some(Label::key(PAUSED)),
        priority: Priority::High,
        left: None,
        attention: Some(Attention {
            tone: Tone::Warning,
            pulse: if heard {
                Pulse::Continuous
            } else {
                Pulse::Steady
            },
        }),
        target: Some(Target::Tool(crate::ID)),
    }
}

/// Recording: no attention, so no row and no target.
fn active() -> Activity {
    Activity {
        text: None,
        attention: None,
        target: None,
        ..held(false)
    }
}

#[test]
fn the_text_before_and_after_a_pause_is_one_dictation_without_what_was_said_meanwhile() {
    let rig = rig("pause-one");
    rig.install();
    let handle = rig.start();
    let id = handle.start_recording().unwrap();
    rig.record(&id, &one(1), ONE);
    handle.pause().unwrap();
    wait_for("the cut decoded during the pause", || {
        texts(&find(&handle, &id)) == ["w1."]
    });
    assert_eq!(find(&handle, &id).state, State::Recording);
    rig.mic.push(&one(2));
    assert_eq!(
        samples_of(&rig, &id),
        ONE as u32,
        "nothing written while paused"
    );
    handle.resume().unwrap();
    rig.record(&id, &one(3), 2 * ONE);
    handle.stop().unwrap();
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(texts(&d), ["w1.", "w3."]);
    assert_eq!(d.text, "w1. w3.");
    assert!(!rig.decoded().contains(&2), "{:?}", rig.decoded());
    assert_eq!(samples_of(&rig, &id), 2 * ONE as u32);
    assert_eq!(handle.snapshot().dictations.len(), 1);
    handle.shutdown();
}

#[test]
fn the_time_stands_still_while_paused_and_the_duration_leaves_the_pause_out() {
    let rig = rig("pause-time");
    let handle = rig.start();
    let id = handle.start_recording().unwrap();
    rig.record(&id, &audio(&[(1_000, Some(1))]), S);
    rig.clock.advance(1_000);
    assert_eq!(handle.paused_for(), None);
    handle.pause().unwrap();
    let since = T0 + 1_000;
    assert_eq!(
        handle.snapshot().paused,
        Some(PausedView {
            since_ms: since,
            heard: false
        })
    );
    assert_eq!(handle.snapshot().recording.as_deref(), Some(id.as_str()));
    rig.clock.advance(60_000);
    assert_eq!(handle.elapsed(), Some(Duration::from_millis(1_000)));
    assert_eq!(handle.paused_for(), Some(Duration::from_millis(60_000)));
    handle.resume().unwrap();
    assert_eq!(handle.snapshot().paused, None);
    assert_eq!(handle.paused_for(), None);
    assert_eq!(handle.elapsed(), Some(Duration::from_millis(1_000)));
    rig.clock.advance(500);
    assert_eq!(handle.elapsed(), Some(Duration::from_millis(1_500)));

    rig.clock.advance(500);
    handle.pause().unwrap();
    rig.clock.advance(30_000);
    handle.resume().unwrap();
    assert_eq!(
        handle.elapsed(),
        Some(Duration::from_millis(2_000)),
        "a second pause is left out too"
    );
    rig.record(&id, &audio(&[(1_000, Some(2))]), 2 * S);
    handle.stop().unwrap();
    assert_eq!(handle.elapsed(), None);
    assert_eq!(find(&handle, &id).duration_ms, 2_000);
    handle.shutdown();
}

#[test]
fn the_elapsed_time_stands_still_from_the_pause_and_never_runs_backwards() {
    assert_eq!(elapsed_ms(1_000, 1_000, None), 0);
    assert_eq!(elapsed_ms(5_000, 1_000, None), 4_000);
    assert_eq!(elapsed_ms(5_000, 1_000, Some(3_000)), 2_000);
    assert_eq!(elapsed_ms(9_000, 1_000, Some(1_000)), 0, "paused at once");
    assert_eq!(
        elapsed_ms(2_000, 1_000, Some(3_000)),
        1_000,
        "a clock set back before the pause"
    );
    assert_eq!(
        elapsed_ms(500, 1_000, None),
        0,
        "a clock set back before the start"
    );
}

#[test]
fn a_reminder_is_due_every_period_after_the_pause_and_never_at_zero() {
    let since = 1_000;
    assert_eq!(next_reminder(since, EVERY, since), Some(since + EVERY));
    assert_eq!(
        next_reminder(since, EVERY, since + EVERY - 1),
        Some(since + EVERY)
    );
    assert_eq!(
        next_reminder(since, EVERY, since + EVERY),
        Some(since + 2 * EVERY)
    );
    assert_eq!(
        next_reminder(since, EVERY, since + 3 * EVERY + 7),
        Some(since + 4 * EVERY),
        "a late wake skips what it missed"
    );
    assert_eq!(next_reminder(since, 0, since), None);
    assert_eq!(
        next_reminder(since, 1, 0),
        Some(since + 1),
        "a clock set back"
    );
}

#[test]
fn stop_quiet_stop_and_discard_work_while_paused() {
    let rig = rig("pause-ends");
    let handle = rig.start();

    let id = handle.start_recording().unwrap();
    rig.record(&id, &one(1), ONE);
    handle.pause().unwrap();
    rig.mic.push(&one(2));
    assert_eq!(handle.stop(), Ok(id.clone()));
    let snapshot = handle.snapshot();
    assert_eq!((snapshot.recording, snapshot.paused), (None, None));
    let d = find(&handle, &id);
    assert_eq!((d.state, d.duration_ms), (State::Pending, 6_000));
    assert_eq!(samples_of(&rig, &id), ONE as u32);
    assert_eq!(*lock(&rig.awake.0), [true, false], "held while paused");
    assert_eq!(
        lock(&rig.glances.0).last(),
        Some(&Glance::ClearActivity(ACTIVITY))
    );

    let quiet = handle.start_recording().unwrap();
    rig.record(&quiet, &one(3), ONE);
    handle.pause().unwrap();
    assert_eq!(handle.stop_quietly(), Ok(quiet.clone()));
    assert_eq!(handle.snapshot().paused, None);
    assert_eq!(find(&handle, &quiet).duration_ms, 6_000);

    let gone = handle.start_recording().unwrap();
    handle.pause().unwrap();
    handle.discard().unwrap();
    let snapshot = handle.snapshot();
    assert_eq!((snapshot.recording, snapshot.paused), (None, None));
    assert!(!rig.store().session_dir(&gone).unwrap().exists());
    assert_eq!(handle.elapsed(), None);
    handle.shutdown();
}

#[test]
fn pause_and_resume_need_a_recording_and_repeat_as_no_ops() {
    let rig = rig("pause-refused");
    let handle = rig.start();
    let empty = handle.snapshot();
    assert_eq!(handle.pause(), Err(Error::NotRecording));
    assert_eq!(handle.resume(), Err(Error::NotRecording));
    assert_eq!(handle.snapshot(), empty);

    let id = handle.start_recording().unwrap();
    handle.resume().unwrap();
    assert_eq!(handle.snapshot().paused, None, "a resume while writing");
    handle.pause().unwrap();
    let paused = handle.snapshot().paused;
    rig.clock.advance(1_000);
    handle.pause().unwrap();
    assert_eq!(
        handle.snapshot().paused,
        paused,
        "a second pause keeps the first"
    );
    handle.resume().unwrap();
    handle.resume().unwrap();
    assert_eq!(handle.snapshot().paused, None);
    handle.stop().unwrap();
    assert_eq!(handle.pause(), Err(Error::NotRecording));
    assert_eq!(find(&handle, &id).state, State::Pending);
    handle.shutdown();
}

#[test]
fn a_pause_before_any_audio_records_only_what_comes_after_it() {
    let rig = rig("pause-at-zero");
    rig.install();
    let handle = rig.start();
    let id = handle.start_recording().unwrap();
    handle.pause().unwrap();
    rig.clock.advance(LIVE_CHECK_MS);
    settle(&handle);
    assert_eq!(samples_of(&rig, &id), 0);
    assert!(find(&handle, &id).chunks.is_empty());
    handle.resume().unwrap();
    rig.record(&id, &one(1), ONE);
    handle.stop().unwrap();
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!((d.text.as_str(), d.duration_ms), ("w1.", 6_000));
    handle.shutdown();
}

#[test]
fn a_pause_inside_a_continuation_then_cancel_drops_only_the_new_part() {
    let rig = rig("pause-continuation");
    rig.install();
    *lock(&rig.outlet.frontmost) = Some(AppId::bundle("com.apple.Terminal"));
    *lock(&rig.outlet.can_paste) = true;
    let handle = rig.start_with(DictationSettings {
        after_stop: AfterStop::Review.as_config().into(),
        ..settings()
    });
    let id = rig.dictate(&handle, &one(1));
    let before = wait_state(&handle, &id, State::Done);
    handle.review_continue(&id, None, None).unwrap();
    rig.record(&id, &one(2), 2 * ONE);
    handle.pause().unwrap();
    assert_eq!(
        handle.snapshot().review.map(|r| r.state),
        Some(ReviewState::Continuing)
    );
    handle.discard().unwrap();
    let snapshot = handle.snapshot();
    assert_eq!((snapshot.recording, snapshot.paused), (None, None));
    assert_eq!(
        snapshot.review.map(|r| r.state),
        Some(ReviewState::Open),
        "the review goes on"
    );
    assert_eq!(find(&handle, &id), before);
    assert_eq!(samples_of(&rig, &id), ONE as u32, "the new audio cut off");
    handle.shutdown();
}

#[test]
fn a_paused_recording_reminds_every_period_until_it_resumes() {
    let rig = rig("pause-remind");
    let handle = rig.start();
    handle.start_recording().unwrap();
    handle.pause().unwrap();
    rig.clock.advance(EVERY - 1);
    settle(&handle);
    assert_eq!(reminders(&rig), 0, "a ms early");
    rig.clock.advance(1);
    settle(&handle);
    assert_eq!(reminders(&rig), 1);
    rig.clock.advance(EVERY - 1);
    settle(&handle);
    assert_eq!(reminders(&rig), 1);
    rig.clock.advance(1);
    settle(&handle);
    assert_eq!(reminders(&rig), 2, "the second at twice the period");
    handle.resume().unwrap();
    rig.clock.advance(3 * EVERY);
    settle(&handle);
    assert_eq!(reminders(&rig), 2, "none while writing");

    handle.pause().unwrap();
    rig.clock.advance(EVERY);
    settle(&handle);
    assert_eq!(reminders(&rig), 3, "a new pause counts from its own start");
    handle
        .apply_settings(DictationSettings {
            pause_reminder_minutes: 0,
            ..settings()
        })
        .unwrap();
    rig.clock.advance(5 * EVERY);
    settle(&handle);
    assert_eq!(reminders(&rig), 3, "turned off during the pause");
    handle.shutdown();
}

#[test]
fn a_pause_reminder_of_zero_never_reminds() {
    let rig = rig("pause-remind-off");
    let handle = rig.start_with(DictationSettings {
        pause_reminder_minutes: 0,
        ..settings()
    });
    handle.start_recording().unwrap();
    handle.pause().unwrap();
    for _ in 0..4 {
        rig.clock.advance(EVERY);
        settle(&handle);
    }
    assert_eq!(reminders(&rig), 0);
    handle
        .apply_settings(DictationSettings {
            pause_reminder_minutes: 2,
            ..settings()
        })
        .unwrap();
    rig.clock.advance(2 * 60 * 1000);
    settle(&handle);
    assert_eq!(
        reminders(&rig),
        1,
        "turned on during the pause, the period counts from its start"
    );
    handle.shutdown();
}

#[test]
fn a_shutdown_while_paused_recovers_the_audio_before_the_pause() {
    let rig = rig("pause-shutdown");
    let handle = rig.start();
    let id = handle.start_recording().unwrap();
    rig.record(&id, &one(1), ONE);
    handle.pause().unwrap();
    rig.mic.push(&one(2));
    handle.shutdown();
    assert_eq!(*lock(&rig.awake.0), [true, false]);
    assert_eq!(
        rig.store().load(&id).unwrap().unwrap().state,
        State::Recording
    );
    let handle = rig.start();
    let d = wait_state(&handle, &id, State::Pending);
    assert_eq!((d.recovered, d.duration_ms), (true, 6_000));
    assert_eq!(samples_of(&rig, &id), ONE as u32);
    assert_eq!(handle.snapshot().paused, None);
    handle.shutdown();
}

#[test]
fn the_activity_is_held_while_paused_and_stirs_while_speech_is_heard() {
    let rig = rig("pause-activity");
    let handle = rig.start();
    handle.start_recording().unwrap();
    handle.inject(RecEvent::Heard(true)).unwrap();
    assert_eq!(
        activities(&rig),
        [active()],
        "heard only counts while paused"
    );
    assert_eq!(handle.snapshot().paused, None);

    handle.pause().unwrap();
    handle.inject(RecEvent::Heard(true)).unwrap();
    assert_eq!(handle.snapshot().paused.map(|p| p.heard), Some(true));
    handle.inject(RecEvent::Heard(true)).unwrap();
    handle.inject(RecEvent::Heard(false)).unwrap();
    assert_eq!(handle.snapshot().paused.map(|p| p.heard), Some(false));
    handle.inject(RecEvent::Heard(true)).unwrap();
    handle.resume().unwrap();
    assert_eq!(
        activities(&rig),
        [
            active(),
            held(false),
            held(true),
            held(false),
            held(true),
            active()
        ],
        "a repeated heard changes nothing"
    );
    assert_eq!(*lock(&rig.awake.0), [true], "keep awake stays held");

    handle.pause().unwrap();
    assert_eq!(
        handle.snapshot().paused.map(|p| p.heard),
        Some(false),
        "each pause starts unheard"
    );
    assert_eq!(activities(&rig).last(), Some(&held(false)));
    handle.stop().unwrap();
    assert_eq!(
        lock(&rig.glances.0).last(),
        Some(&Glance::ClearActivity(ACTIVITY))
    );
    handle.shutdown();
}

fn sounding() -> DictationSettings {
    DictationSettings {
        pause_sound: true,
        ..settings()
    }
}

fn heard(handle: &DictationHandle, on: bool) -> Option<bool> {
    handle.inject(RecEvent::Heard(on)).unwrap();
    handle.snapshot().paused.map(|p| p.heard)
}

#[test]
fn the_heard_sound_has_a_linux_sound() {
    assert!(toolcrab_platform::linux::sound::event_id(HEARD_SOUND).is_some());
}

#[test]
fn speech_while_paused_plays_no_sound_by_default() {
    let rig = rig("pause-sound-off");
    let handle = rig.start();
    handle.start_recording().unwrap();
    handle.pause().unwrap();
    assert_eq!(heard(&handle, true), Some(true));
    assert_eq!(rig.sounds.played(), 0);
    handle.shutdown();
}

#[test]
fn the_heard_sound_plays_on_a_rising_edge_at_most_every_thirty_seconds() {
    let rig = rig("pause-sound-every");
    let handle = rig.start_with(sounding());
    handle.start_recording().unwrap();
    heard(&handle, true);
    assert_eq!(rig.sounds.played(), 0, "only while paused");
    heard(&handle, false);

    handle.pause().unwrap();
    assert_eq!(heard(&handle, true), Some(true));
    assert_eq!(rig.sounds.played(), 1);
    heard(&handle, true);
    rig.clock.advance(HEARD_SOUND_DEAF_MS);
    assert_eq!(heard(&handle, false), Some(false));
    assert_eq!(
        rig.sounds.played(),
        1,
        "a repeat or a falling edge plays nothing"
    );

    rig.clock
        .advance(HEARD_SOUND_EVERY_MS - HEARD_SOUND_DEAF_MS - 1);
    assert_eq!(heard(&handle, true), Some(true), "heard, though silent");
    assert_eq!(rig.sounds.played(), 1, "1 ms before the period");
    heard(&handle, false);
    rig.clock.advance(1);
    heard(&handle, true);
    assert_eq!(rig.sounds.played(), 2, "at the period");
    handle.shutdown();
}

#[test]
fn speech_just_after_the_sound_is_the_sound_itself_and_is_ignored() {
    let rig = rig("pause-sound-deaf");
    let handle = rig.start_with(sounding());
    handle.start_recording().unwrap();
    handle.pause().unwrap();
    heard(&handle, true);
    assert_eq!(
        heard(&handle, false),
        Some(false),
        "a falling edge always counts"
    );
    let shown = activities(&rig).len();

    rig.clock.advance(HEARD_SOUND_DEAF_MS - 1);
    assert_eq!(heard(&handle, true), Some(false), "999 ms after the sound");
    assert_eq!(activities(&rig).len(), shown, "the island does not stir");
    heard(&handle, false);
    rig.clock.advance(1);
    assert_eq!(heard(&handle, true), Some(true), "1 s after the sound");
    assert_eq!(activities(&rig).last(), Some(&held(true)));
    assert_eq!(rig.sounds.played(), 1);
    handle.shutdown();
}

#[test]
fn turning_the_sound_off_during_a_pause_stops_it_at_once() {
    let rig = rig("pause-sound-switch");
    let handle = rig.start_with(sounding());
    handle.start_recording().unwrap();
    handle.pause().unwrap();
    heard(&handle, true);
    heard(&handle, false);
    rig.clock.advance(HEARD_SOUND_EVERY_MS);
    handle.apply_settings(settings()).unwrap();
    assert_eq!(heard(&handle, true), Some(true));
    assert_eq!(rig.sounds.played(), 1);

    heard(&handle, false);
    handle.apply_settings(sounding()).unwrap();
    heard(&handle, true);
    assert_eq!(rig.sounds.played(), 2, "on again");
    handle.shutdown();
}

#[test]
fn the_sound_period_spans_the_pauses_of_one_recording_only() {
    let rig = rig("pause-sound-recordings");
    let handle = rig.start_with(sounding());
    handle.start_recording().unwrap();
    handle.pause().unwrap();
    heard(&handle, true);
    assert_eq!(rig.sounds.played(), 1);

    handle.resume().unwrap();
    rig.clock.advance(10_000);
    handle.pause().unwrap();
    assert_eq!(heard(&handle, true), Some(true));
    assert_eq!(rig.sounds.played(), 1, "a new pause within the period");
    heard(&handle, false);
    rig.clock.advance(HEARD_SOUND_EVERY_MS - 10_000);
    heard(&handle, true);
    assert_eq!(rig.sounds.played(), 2);

    handle.discard().unwrap();
    handle.start_recording().unwrap();
    handle.pause().unwrap();
    assert_eq!(heard(&handle, true), Some(true), "no deafness carried over");
    assert_eq!(rig.sounds.played(), 3, "a new recording starts afresh");
    handle.shutdown();
}
