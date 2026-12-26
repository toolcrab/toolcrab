//! Ducking: other apps are lowered from the start of a recording to its end, whichever way it
//! ends, at the level the settings say, and follow a settings change while it records.

use super::*;

/// One 6 s piece (`one`), in samples.
const ONE: usize = 6 * S;

/// Every level the rig's ducking hands its sink, the replay of the connect first.
fn levels(rig: &Rig) -> Arc<Mutex<Vec<Option<f32>>>> {
    let levels = Arc::new(Mutex::new(Vec::new()));
    let sink = levels.clone();
    rig.ducking
        .connect(Box::new(move |level| lock(&sink).push(level)));
    levels
}

fn ducking(on: bool, percent: i64) -> DictationSettings {
    DictationSettings {
        duck_others: on,
        duck_percent: percent,
        ..settings()
    }
}

#[test]
fn a_recording_lowers_other_apps_through_a_pause_until_it_stops() {
    let rig = rig("duck-stop");
    let handle = rig.start();
    let levels = levels(&rig);
    let id = handle.start_recording().unwrap();
    assert_eq!(rig.ducking.level(), Some(0.2), "the default level");
    handle.pause().unwrap();
    assert_eq!(rig.ducking.level(), Some(0.2), "the microphone stays on");
    handle.resume().unwrap();
    assert_eq!(handle.stop(), Ok(id));
    assert_eq!(*lock(&levels), [None, Some(0.2), None]);
    assert_eq!(handle.toggle().map(|_| ()), Ok(()));
    assert_eq!(rig.ducking.level(), Some(0.2), "a toggle starts");
    handle.toggle().unwrap();
    assert_eq!(rig.ducking.level(), None, "and stops");
    handle.shutdown();
}

#[test]
fn every_other_end_of_a_recording_brings_other_apps_back() {
    let rig = rig("duck-ends");
    let handle = rig.start();
    handle.start_recording().unwrap();
    handle.pause().unwrap();
    handle.discard().unwrap();
    assert_eq!(rig.ducking.level(), None, "a discard while paused");
    let id = handle.start_recording().unwrap();
    handle.delete(&id).unwrap();
    assert_eq!(rig.ducking.level(), None, "a delete");
    for event in [RecEvent::DiskFull, RecEvent::Failed("unplugged".into())] {
        handle.start_recording().unwrap();
        assert_eq!(rig.ducking.level(), Some(0.2));
        handle.inject(event.clone()).unwrap();
        assert_eq!(rig.ducking.level(), None, "{event:?}");
    }
    handle.start_recording().unwrap();
    handle.shutdown();
    assert_eq!(rig.ducking.level(), None, "a shutdown");
}

#[test]
fn a_continuation_lowers_other_apps_again() {
    let rig = rig("duck-continuation");
    rig.install();
    *lock(&rig.outlet.frontmost) = Some(AppId::bundle("com.apple.Terminal"));
    *lock(&rig.outlet.can_paste) = true;
    let handle = rig.start_with(DictationSettings {
        after_stop: AfterStop::Review.as_config().into(),
        ..ducking(true, 50)
    });
    let id = rig.dictate(&handle, &one(1));
    wait_state(&handle, &id, State::Done);
    assert_eq!(rig.ducking.level(), None);
    handle.review_continue(&id, None, None).unwrap();
    assert_eq!(rig.ducking.level(), Some(0.5));
    rig.record(&id, &one(2), 2 * ONE);
    assert_eq!(handle.stop(), Ok(id));
    assert_eq!(rig.ducking.level(), None);
    handle.shutdown();
}

#[test]
fn with_the_switch_off_nothing_is_lowered() {
    let rig = rig("duck-off");
    let handle = rig.start_with(ducking(false, 20));
    let levels = levels(&rig);
    let id = handle.start_recording().unwrap();
    assert_eq!(handle.stop(), Ok(id));
    assert_eq!(*lock(&levels), [None], "only the replay");
    handle.shutdown();
}

#[test]
fn the_held_level_is_the_settings_percent() {
    for (percent, level) in [(0, 0.0), (1, 0.01), (20, 0.2), (35, 0.35), (100, 1.0)] {
        let rig = rig("duck-percent");
        let handle = rig.start_with(ducking(true, percent));
        handle.start_recording().unwrap();
        assert_eq!(rig.ducking.level(), Some(level), "{percent}");
        handle.shutdown();
    }
}

#[test]
fn a_settings_change_while_recording_moves_the_level_and_one_while_idle_holds_nothing() {
    let rig = rig("duck-apply");
    let handle = rig.start();
    let levels = levels(&rig);
    handle.apply_settings(ducking(true, 50)).unwrap();
    assert_eq!(rig.ducking.level(), None, "idle");
    handle.start_recording().unwrap();
    handle.apply_settings(ducking(true, 0)).unwrap();
    assert_eq!(rig.ducking.level(), Some(0.0), "silent");
    handle.apply_settings(ducking(false, 0)).unwrap();
    assert_eq!(rig.ducking.level(), None, "switched off");
    handle.pause().unwrap();
    handle.apply_settings(ducking(true, 20)).unwrap();
    assert_eq!(rig.ducking.level(), Some(0.2), "switched on while paused");
    handle.stop().unwrap();
    handle.apply_settings(ducking(true, 50)).unwrap();
    assert_eq!(
        *lock(&levels),
        [None, Some(0.5), Some(0.0), None, Some(0.2), None]
    );
    handle.shutdown();
}

/// Waits until the controller took every message sent so far.
fn settle(handle: &DictationHandle) {
    handle.dismiss_language_hint().unwrap();
}

fn call_mode(rig: &Rig, on: bool) {
    rig.call_mode.on.store(on, Ordering::SeqCst);
}

fn asked(rig: &Rig) -> usize {
    lock(&rig.call_mode.asked).len()
}

#[test]
fn a_headset_in_call_mode_from_the_start_is_not_lowered_and_is_asked_about_the_microphone() {
    let rig = rig("duck-call");
    call_mode(&rig, true);
    let handle = rig.start();
    let levels = levels(&rig);
    let id = handle.start_recording().unwrap();
    assert_eq!(rig.ducking.level(), None);
    assert_eq!(*lock(&rig.call_mode.asked), [Some(FAKE_MIC.to_string())]);
    handle.pause().unwrap();
    handle.resume().unwrap();
    assert_eq!(handle.stop(), Ok(id));
    assert_eq!(
        *lock(&levels),
        [None],
        "only the replay: nothing was ever lowered"
    );
    handle.shutdown();
}

#[test]
fn the_call_mode_is_looked_at_again_every_check_while_it_records_and_flips_the_level() {
    let rig = rig("duck-call-flip");
    let handle = rig.start();
    let levels = levels(&rig);
    let id = handle.start_recording().unwrap();
    assert_eq!(rig.ducking.level(), Some(0.2), "another microphone records");
    call_mode(&rig, true);
    rig.clock.advance(CALL_MODE_CHECK_MS - 1);
    settle(&handle);
    assert_eq!(rig.ducking.level(), Some(0.2), "not yet looked at again");
    assert_eq!(asked(&rig), 1);
    rig.clock.advance(1);
    wait_for("the call mode", || rig.ducking.level().is_none());
    handle.pause().unwrap();
    call_mode(&rig, false);
    rig.clock.advance(CALL_MODE_CHECK_MS);
    wait_for("the lowering again while paused", || {
        rig.ducking.level() == Some(0.2)
    });
    let before = asked(&rig);
    settle(&handle);
    assert_eq!(asked(&rig), before, "a message is no reason to ask");
    assert_eq!(handle.stop(), Ok(id));
    rig.clock.advance(10 * CALL_MODE_CHECK_MS);
    settle(&handle);
    assert_eq!(asked(&rig), before, "nothing records");
    assert_eq!(*lock(&levels), [None, Some(0.2), None, Some(0.2), None]);
    handle.shutdown();
}

#[test]
fn an_answer_that_changed_by_itself_moves_the_level_at_once() {
    let rig = rig("duck-call-wake");
    let handle = rig.start();
    let wake = || (lock(&rig.call_mode.wake).as_ref().expect("a wake"))();
    wake();
    settle(&handle);
    assert_eq!(asked(&rig), 0, "nothing records");
    handle.start_recording().unwrap();
    assert_eq!(rig.ducking.level(), Some(0.2));
    call_mode(&rig, true);
    wake();
    wait_for("the call mode", || rig.ducking.level().is_none());
    call_mode(&rig, false);
    wake();
    wait_for("the lowering again", || rig.ducking.level() == Some(0.2));
    handle.shutdown();
}

#[test]
fn a_clock_jumping_back_looks_again_at_once() {
    let rig = rig("duck-call-jump");
    let handle = rig.start();
    rig.clock.advance(10 * CALL_MODE_CHECK_MS);
    handle.start_recording().unwrap();
    call_mode(&rig, true);
    rig.clock
        .now
        .fetch_sub(CALL_MODE_CHECK_MS, Ordering::SeqCst);
    rig.clock.advance(0);
    wait_for("the call mode", || rig.ducking.level().is_none());
    handle.shutdown();
}

#[test]
fn a_settings_change_looks_at_the_call_mode_and_the_switch_off_never_asks() {
    let rig = rig("duck-call-settings");
    let handle = rig.start_with(ducking(false, 20));
    handle.start_recording().unwrap();
    rig.clock.advance(3 * CALL_MODE_CHECK_MS);
    settle(&handle);
    assert_eq!(asked(&rig), 0, "the switch is off");
    call_mode(&rig, true);
    handle.apply_settings(ducking(true, 50)).unwrap();
    assert_eq!(asked(&rig), 1);
    assert_eq!(rig.ducking.level(), None, "switched on in call mode");
    call_mode(&rig, false);
    handle.apply_settings(ducking(true, 35)).unwrap();
    assert_eq!(rig.ducking.level(), Some(0.35), "out of call mode");
    handle.apply_settings(ducking(false, 35)).unwrap();
    assert_eq!(rig.ducking.level(), None);
    assert_eq!(asked(&rig), 2, "not asked with the switch off");
    handle.shutdown();
}

#[test]
fn a_continuation_asks_again() {
    let rig = rig("duck-call-continuation");
    rig.install();
    *lock(&rig.outlet.frontmost) = Some(AppId::bundle("com.apple.Terminal"));
    *lock(&rig.outlet.can_paste) = true;
    let handle = rig.start_with(DictationSettings {
        after_stop: AfterStop::Review.as_config().into(),
        ..ducking(true, 50)
    });
    let id = rig.dictate(&handle, &one(1));
    wait_state(&handle, &id, State::Done);
    assert_eq!(asked(&rig), 1);
    call_mode(&rig, true);
    handle.review_continue(&id, None, None).unwrap();
    assert_eq!(asked(&rig), 2);
    assert_eq!(
        rig.ducking.level(),
        None,
        "the headset records the continuation"
    );
    rig.record(&id, &one(2), 2 * ONE);
    assert_eq!(handle.stop(), Ok(id));
    handle.shutdown();
}
