//! A quiet stop (Escape on the panel): the dictation is kept in the list and nothing else
//! happens; with no words a new one is gone, a continuation keeps its text.

use super::*;
use crate::actions::CLEAN_UP;
use crate::rewrite::fake::{Answer, Step};

/// One 6 s piece (`one`), in samples.
const ONE: usize = 6 * S;

/// A rig with the terminal in front, pasting allowed and the rewriter ready, started with
/// `after_stop` and Clean up as an automatic action.
fn ready(name: &str, after: AfterStop) -> (Rig, DictationHandle) {
    let rig = rig(name);
    rig.install();
    *lock(&rig.outlet.frontmost) = Some(AppId::bundle("com.apple.Terminal"));
    *lock(&rig.outlet.can_paste) = true;
    *lock(&rig.rewrite.state) = RewriterState::Ready;
    lock(&rig.rewrite.answers).push_back(Answer::text("Clean."));
    let handle = rig.start_with(with(after));
    (rig, handle)
}

fn with(after: AfterStop) -> DictationSettings {
    DictationSettings {
        after_stop: after.as_config().into(),
        auto_actions: vec![CLEAN_UP.into()],
        ..settings()
    }
}

/// Asserts that nothing went out: no paste or copy, no notice, no action, no review.
fn nothing_happened(rig: &Rig, handle: &DictationHandle, what: &str) {
    assert!(
        rig.outlet.calls().is_empty(),
        "{what}: {:?}",
        rig.outlet.calls()
    );
    assert!(rig.glances.notices().is_empty(), "{what}");
    assert!(lock(&rig.rewrite.calls).is_empty(), "{what}: no action ran");
    let snapshot = handle.snapshot();
    assert_eq!(snapshot.review, None, "{what}");
    assert_eq!(snapshot.action, None, "{what}");
}

#[test]
fn words_are_kept_and_nothing_is_handed_on_whatever_the_ending() {
    for after in [AfterStop::Review, AfterStop::Paste, AfterStop::PasteAndSend] {
        let what = format!("{after:?}");
        let (rig, handle) = ready(&format!("quiet-{}", after.as_config()), after);
        let id = handle.start_recording().unwrap();
        let speech = one(1);
        rig.record(&id, &speech, speech.len());
        assert_eq!(handle.stop_quietly(), Ok(id.clone()), "{what}");
        assert_eq!(handle.snapshot().review, None, "{what}: no review opens");
        let d = wait_state(&handle, &id, State::Done);
        assert_eq!(d.text, "w1.", "{what}");
        nothing_happened(&rig, &handle, &what);
        handle.shutdown();
    }
}

#[test]
fn nothing_heard_leaves_no_entry_and_no_audio() {
    let (rig, handle) = ready("quiet-empty", AfterStop::Paste);
    let id = handle.start_recording().unwrap();
    let silence = audio(&[(2_000, None)]);
    rig.record(&id, &silence, silence.len());
    let path = rig.store().audio_path(&id).unwrap();
    assert_eq!(handle.stop_quietly(), Ok(id.clone()));
    wait_for("the removal", || {
        handle.snapshot().dictations.iter().all(|d| d.id != id)
    });
    assert!(!path.exists(), "the audio is deleted");
    nothing_happened(&rig, &handle, "empty");

    // A plain stop of the same leaves its entry.
    let id = rig.dictate(&handle, &silence);
    wait_state(&handle, &id, State::Done);
    handle.shutdown();
}

/// A dictation of piece 1 in review (its automatic action done) and a continuation of it
/// recording `samples`, stopped quietly; the id.
fn continued_quietly(rig: &Rig, handle: &DictationHandle, samples: &[f32]) -> String {
    let id = rig.dictate(handle, &one(1));
    wait_for("the action", || find(handle, &id).text == "Clean.");
    wait_for("the action to end", || handle.snapshot().action.is_none());
    handle.review_continue(&id, None, None).unwrap();
    rig.record(&id, samples, ONE + samples.len());
    assert_eq!(handle.stop_quietly(), Ok(id.clone()));
    assert_eq!(handle.snapshot().review, None, "the panel closes");
    id
}

#[test]
fn a_continuation_merges_its_words_and_closes() {
    let (rig, handle) = ready("quiet-continue", AfterStop::Review);
    let id = continued_quietly(&rig, &handle, &one(2));
    wait_for("the merge", || {
        let d = find(&handle, &id);
        d.state == State::Done && d.text == "Clean. w2."
    });
    assert_eq!(rig.outlet.calls(), [], "nothing handed on");
    assert_eq!(lock(&rig.rewrite.calls).len(), 1, "only the first action");
    assert_eq!(handle.snapshot().review, None);
    handle.shutdown();
}

#[test]
fn a_continuation_with_nothing_heard_keeps_its_text() {
    let (rig, handle) = ready("quiet-continue-empty", AfterStop::Review);
    let id = continued_quietly(&rig, &handle, &audio(&[(2_000, None)]));
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(d.text, "Clean.", "the dictation stays as it was");
    assert!(rig.store().audio_path(&id).unwrap().exists());
    assert_eq!(rig.outlet.calls(), []);
    assert_eq!(handle.snapshot().review, None);
    handle.shutdown();
}

fn note(handle: &DictationHandle) -> Option<SavedNote> {
    handle.snapshot().saved_note
}

fn note_state(handle: &DictationHandle) -> Option<NoteState> {
    note(handle).map(|n| n.state)
}

/// Moves the clock by `ms` and waits until the controller has looked at it.
fn tick(rig: &Rig, handle: &DictationHandle, ms: u64, settings: &DictationSettings) {
    rig.clock.advance(ms);
    for _ in 0..2 {
        handle.apply_settings(settings.clone()).unwrap();
    }
}

fn saved_for(id: &str, rig: &Rig, ms: u64) -> Option<SavedNote> {
    Some(SavedNote {
        id: id.into(),
        state: NoteState::Saved {
            until_ms: rig.clock.now_ms() + ms,
        },
    })
}

/// Records `samples` into a new dictation and stops it quietly; the id.
fn stopped_quietly(rig: &Rig, handle: &DictationHandle, samples: &[f32]) -> String {
    let id = handle.start_recording().unwrap();
    rig.record(&id, samples, samples.len());
    assert_eq!(handle.stop_quietly(), Ok(id.clone()));
    id
}

/// Waits until the note of a quiet stop knows whether its dictation is kept.
fn decided(handle: &DictationHandle) {
    wait_for("the note to decide", || {
        note_state(handle).is_some_and(|s| s != NoteState::Saving)
    });
}

#[test]
fn the_note_says_saved_once_decoded_for_exactly_the_set_time() {
    let (rig, handle) = ready("note-saved", AfterStop::Paste);
    let settings = with(AfterStop::Paste);
    let id = stopped_quietly(&rig, &handle, &one(1));
    assert_eq!(
        note(&handle).map(|n| n.id),
        Some(id.clone()),
        "from the stop on"
    );
    wait_state(&handle, &id, State::Done);
    decided(&handle);
    assert_eq!(
        note(&handle),
        saved_for(&id, &rig, 4_000),
        "4 s from the decode"
    );
    tick(&rig, &handle, 3_999, &settings);
    assert!(note(&handle).is_some(), "still there 1 ms before");
    tick(&rig, &handle, 1, &settings);
    assert_eq!(note(&handle), None, "gone on the dot");
    assert_eq!(find(&handle, &id).text, "w1.", "the dictation is kept");
    nothing_happened(&rig, &handle, "saved");
    handle.shutdown();
}

#[test]
fn the_note_is_saving_until_the_decode_ends_and_a_failed_one_is_saved() {
    let (rig, handle) = ready("note-saving", AfterStop::Paste);
    *lock(&rig.engines.hold) = Some(1);
    let id = stopped_quietly(&rig, &handle, &one(1));
    assert_eq!(
        note_state(&handle),
        Some(NoteState::Saving),
        "not saved before it is known to be kept"
    );
    *lock(&rig.engines.hold) = None;
    wait_state(&handle, &id, State::Done);
    decided(&handle);
    assert!(matches!(note_state(&handle), Some(NoteState::Saved { .. })));

    *lock(&rig.engines.fail) = Some(2);
    let id = stopped_quietly(&rig, &handle, &one(2));
    wait_state(&handle, &id, State::Failed);
    decided(&handle);
    assert!(
        matches!(note_state(&handle), Some(NoteState::Saved { .. })),
        "a failed one stays in the list to retry"
    );
    handle.shutdown();
}

#[test]
fn a_new_dictation_or_the_close_ends_the_note_at_once() {
    let (rig, handle) = ready("note-new", AfterStop::Paste);
    let id = stopped_quietly(&rig, &handle, &one(1));
    wait_state(&handle, &id, State::Done);
    decided(&handle);
    let next = handle.start_recording().unwrap();
    assert_eq!(note(&handle), None, "the next start ends it");
    rig.record(&next, &one(2), ONE);
    handle.stop_quietly().unwrap();
    assert_eq!(note(&handle).map(|n| n.id), Some(next));
    handle.note_close().unwrap();
    assert_eq!(note(&handle), None, "its ✕");
    assert_eq!(
        handle.note_close(),
        Ok(()),
        "a second close changes nothing"
    );
    handle.shutdown();
}

#[test]
fn nothing_heard_shows_for_the_same_time_and_leaves_no_entry() {
    let (rig, handle) = ready("note-empty", AfterStop::Paste);
    let settings = with(AfterStop::Paste);
    let id = stopped_quietly(&rig, &handle, &audio(&[(2_000, None)]));
    decided(&handle);
    assert_eq!(
        note(&handle),
        Some(SavedNote {
            id: id.clone(),
            state: NoteState::NothingHeard {
                until_ms: rig.clock.now_ms() + 4_000
            },
        })
    );
    assert!(handle.snapshot().dictations.is_empty(), "no history entry");
    tick(&rig, &handle, 4_000, &settings);
    assert_eq!(note(&handle), None);
    handle.shutdown();
}

#[test]
fn a_plain_stop_shows_no_note() {
    for after in [AfterStop::Review, AfterStop::Paste] {
        let (rig, handle) = ready(&format!("note-plain-{}", after.as_config()), after);
        let id = rig.dictate(&handle, &one(1));
        wait_state(&handle, &id, State::Done);
        wait_for("the action", || handle.snapshot().action.is_none());
        assert_eq!(note(&handle), None, "{after:?}");
        handle.shutdown();
    }
}

#[test]
fn a_continuation_stopped_quietly_is_saved_at_once() {
    let (rig, handle) = ready("note-continue", AfterStop::Review);
    let id = continued_quietly(&rig, &handle, &audio(&[(2_000, None)]));
    assert_eq!(
        note(&handle),
        saved_for(&id, &rig, 4_000),
        "its text is kept whatever the new words"
    );
    wait_state(&handle, &id, State::Done);
    assert_eq!(note(&handle), saved_for(&id, &rig, 4_000), "even with none");
    handle.shutdown();
}

#[test]
fn the_set_time_applies_from_the_next_quiet_stop_and_zero_shows_none() {
    let (rig, handle) = ready("note-setting", AfterStop::Paste);
    let mut settings = with(AfterStop::Paste);
    settings.saved_note_seconds = 0;
    handle.apply_settings(settings.clone()).unwrap();
    let id = stopped_quietly(&rig, &handle, &one(1));
    assert_eq!(note(&handle), None, "off");
    wait_state(&handle, &id, State::Done);
    tick(&rig, &handle, 0, &settings);
    assert_eq!(note(&handle), None, "not after the decode either");

    settings.saved_note_seconds = 10;
    handle.apply_settings(settings.clone()).unwrap();
    let id = stopped_quietly(&rig, &handle, &one(2));
    wait_state(&handle, &id, State::Done);
    decided(&handle);
    assert_eq!(note(&handle), saved_for(&id, &rig, 10_000));
    tick(&rig, &handle, 9_999, &settings);
    assert!(note(&handle).is_some());
    tick(&rig, &handle, 1, &settings);
    assert_eq!(note(&handle), None);
    handle.shutdown();
}

/// `with(after)` and the model that `Rig::install` does not install.
fn with_turbo(after: AfterStop) -> DictationSettings {
    DictationSettings {
        model: TURBO.into(),
        ..with(after)
    }
}

/// Puts the files of `with_turbo` on the disk and has the service look.
fn model_arrives(rig: &Rig, handle: &DictationHandle) {
    let settings = with_turbo(AfterStop::PasteAndSend);
    install(&rig.models(), settings.model());
    handle.apply_settings(settings).unwrap();
    assert_eq!(handle.snapshot().model, ModelState::Ready);
}

fn assert_waits(handle: &DictationHandle, id: &str) {
    let d = find(handle, id);
    assert_eq!(
        (d.state, d.waiting),
        (State::Pending, Some(Waiting::NoModel))
    );
}

/// Stops the app and starts it again with `with_turbo`.
fn restart(rig: &Rig, handle: &DictationHandle) -> DictationHandle {
    handle.shutdown();
    rig.start_with(with_turbo(AfterStop::PasteAndSend))
}

/// Pieces 1 and 2 stopped by `stop` during a live job, waiting for the model chosen since; the
/// id.
fn waits_after_a_live_job(
    rig: &Rig,
    handle: &DictationHandle,
    stop: impl Fn(&DictationHandle) -> Result<String, Error>,
) -> String {
    let id = rig.hold_live_job(handle);
    assert_eq!(stop(handle), Ok(id.clone()));
    handle
        .apply_settings(with_turbo(AfterStop::PasteAndSend))
        .unwrap();
    rig.release_decode();
    rig.live_job_ends(handle);
    assert_waits(handle, &id);
    id
}

#[test]
fn a_quiet_stop_in_a_live_job_stays_quiet_when_the_model_comes_later() {
    for restarted in [false, true] {
        let what = format!("restarted: {restarted}");
        let (rig, mut handle) = ready(&format!("quiet-live-{restarted}"), AfterStop::PasteAndSend);
        let id = waits_after_a_live_job(&rig, &handle, DictationHandle::stop_quietly);
        if restarted {
            handle = restart(&rig, &handle);
            assert_waits(&handle, &id);
        }
        model_arrives(&rig, &handle);
        let d = wait_state(&handle, &id, State::Done);
        assert_eq!((d.text.as_str(), d.recovered), ("w1. w2.", false), "{what}");
        nothing_happened(&rig, &handle, &what);
        handle.shutdown();
    }
}

#[test]
fn a_plain_stop_in_a_live_job_is_handed_on_when_the_model_comes_later() {
    for restarted in [false, true] {
        let (rig, mut handle) = ready(&format!("plain-live-{restarted}"), AfterStop::PasteAndSend);
        let id = waits_after_a_live_job(&rig, &handle, DictationHandle::stop);
        if restarted {
            handle = restart(&rig, &handle);
        }
        model_arrives(&rig, &handle);
        wait_state(&handle, &id, State::Done);
        wait_for("the action", || find(&handle, &id).text == "Clean.");
        wait_for("the paste and its Enter", || {
            rig.clock.advance(1_000);
            rig.outlet.calls().contains(&Out::Enter)
        });
        assert_eq!(
            rig.outlet.calls()[..3],
            [Out::CopyKeeping("Clean.".into()), Out::Paste, Out::Enter],
            "restarted: {restarted}"
        );
        handle.shutdown();
    }
}

#[test]
fn a_quiet_stop_without_the_model_stays_quiet_after_a_restart() {
    let (rig, handle) = ready("quiet-no-model", AfterStop::PasteAndSend);
    handle
        .apply_settings(with_turbo(AfterStop::PasteAndSend))
        .unwrap();
    let words = stopped_quietly(&rig, &handle, &one(1));
    rig.clock.advance(1_000);
    let silent = stopped_quietly(&rig, &handle, &audio(&[(2_000, None)]));
    let audio_of_silent = rig.store().audio_path(&silent).unwrap();
    let handle = restart(&rig, &handle);
    assert_waits(&handle, &words);
    assert_waits(&handle, &silent);
    assert!(audio_of_silent.exists(), "not decoded yet");

    model_arrives(&rig, &handle);
    assert_eq!(wait_state(&handle, &words, State::Done).text, "w1.");
    wait_for("the removal", || {
        handle.snapshot().dictations.iter().all(|d| d.id != silent)
    });
    assert!(!audio_of_silent.exists(), "the audio is deleted");
    nothing_happened(&rig, &handle, "after the restart");
    handle.shutdown();
}

#[test]
fn a_review_closed_before_its_text_stays_closed_after_a_restart() {
    let (rig, handle) = ready("closed-no-model", AfterStop::Review);
    handle
        .apply_settings(with_turbo(AfterStop::Review))
        .unwrap();
    let close = |samples: &[f32]| {
        let id = rig.dictate(&handle, samples);
        handle.review_close(&id, None).unwrap();
        rig.clock.advance(1_000);
        id
    };
    let words = close(&one(1));
    let silent = close(&audio(&[(2_000, None)]));
    let handle = restart(&rig, &handle);
    model_arrives(&rig, &handle);
    assert_eq!(wait_state(&handle, &words, State::Done).text, "w1.");
    let kept = wait_state(&handle, &silent, State::Done);
    assert_eq!(kept.text, "", "only a quiet stop deletes one without words");
    nothing_happened(&rig, &handle, "closed");
    handle.shutdown();
}

#[test]
fn a_quiet_dictation_interrupted_while_it_was_decoded_is_deleted_without_words() {
    let (rig, handle) = ready("quiet-interrupted", AfterStop::Paste);
    handle.shutdown();
    let store = rig.store();
    let silence = audio(&[(2_000, None)]);
    let silent = "20261120T000000-0001";
    let plain = "20261120T000000-0002";
    let words = "20261120T000000-0003";
    for (id, quiet, samples) in [
        (silent, Some(Quiet::Stopped), &silence),
        (plain, None, &silence),
        (words, Some(Quiet::Stopped), &one(1)),
    ] {
        let mut d = saved(&store, id, State::Transcribing, Some(samples));
        d.quiet = quiet;
        store.save(&d).unwrap();
    }
    let handle = rig.start_with(with(AfterStop::Paste));
    let d = wait_state(&handle, words, State::Done);
    assert_eq!((d.text.as_str(), d.recovered), ("w1.", true));
    let ids: Vec<String> = handle
        .snapshot()
        .dictations
        .iter()
        .map(|d| d.id.clone())
        .collect();
    assert!(!ids.contains(&silent.to_string()), "deleted: {ids:?}");
    assert!(!store.audio_path(silent).unwrap().exists());
    assert_eq!(find(&handle, plain).state, State::Done, "not quiet: kept");
    nothing_happened(&rig, &handle, "interrupted");
    handle.shutdown();
}

#[test]
fn a_waiting_dictation_from_a_file_without_the_quiet_field_is_handed_on() {
    let rig = rig("quiet-old-file");
    rig.install();
    let store = rig.store();
    let id = "20261120T000000-0001";
    saved(&store, id, State::Pending, Some(&one(1)));
    let file = store.session_dir(id).unwrap().join("dictation.json");
    assert!(!fs::read_to_string(file).unwrap().contains("quiet"));
    let handle = rig.start();
    let d = wait_state(&handle, id, State::Done);
    assert_eq!((d.quiet, d.recovered), (None, false));
    assert_eq!(rig.outlet.calls(), [Out::Copy("w1.".into())]);
    handle.shutdown();
}

#[test]
fn a_continuation_is_never_deleted_and_its_plain_stop_ends_the_quiet() {
    // Without a panel a continuation is delivered as a new dictation is.
    let (rig, handle) = ready("quiet-continue-no-panel", AfterStop::Paste);
    *lock(&rig.outlet.no_panel) = true;
    let silence = audio(&[(2_000, None)]);
    let id = rig.dictate(&handle, &silence);
    wait_state(&handle, &id, State::Done);
    let notices = rig.glances.notices().len();
    handle.review_continue(&id, None, None).unwrap();
    rig.record(&id, &silence, 2 * silence.len());
    handle.stop_quietly().unwrap();
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!((d.text.as_str(), d.quiet), ("", Some(Quiet::Stopped)));
    assert!(rig.store().audio_path(&id).unwrap().exists());
    assert_eq!(rig.outlet.calls(), []);
    assert_eq!(rig.glances.notices().len(), notices, "nothing said");

    handle.review_continue(&id, None, None).unwrap();
    rig.record(&id, &one(2), 2 * silence.len() + ONE);
    handle.stop().unwrap();
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!((d.text.as_str(), d.quiet), ("w2.", None));
    wait_for("the copy", || {
        rig.outlet.calls().first() == Some(&Out::CopyKeeping("w2.".into()))
    });
    handle.shutdown();
}

#[test]
fn the_note_is_saved_for_the_set_time_once_the_dictation_waits_for_the_model() {
    let (rig, handle) = ready("note-live-model-gone", AfterStop::PasteAndSend);
    let settings = with_turbo(AfterStop::PasteAndSend);
    let id = rig.hold_live_job(&handle);
    handle.stop_quietly().unwrap();
    handle.apply_settings(settings.clone()).unwrap();
    tick(&rig, &handle, 60_000, &settings);
    assert_eq!(
        note_state(&handle),
        Some(NoteState::Saving),
        "the live job still runs"
    );
    rig.release_decode();
    rig.live_job_ends(&handle);
    assert_waits(&handle, &id);
    decided(&handle);
    assert_eq!(note(&handle), saved_for(&id, &rig, 4_000));
    tick(&rig, &handle, 3_999, &settings);
    assert!(note(&handle).is_some(), "still there 1 ms before");
    tick(&rig, &handle, 1, &settings);
    assert_eq!(note(&handle), None, "gone on the dot");
    model_arrives(&rig, &handle);
    wait_state(&handle, &id, State::Done);
    assert_eq!(note(&handle), None, "the late decode brings no note back");
    handle.shutdown();
}

#[test]
fn the_note_of_one_queued_behind_another_is_saved_when_the_model_goes_missing() {
    let (rig, handle) = ready("note-queued-model-gone", AfterStop::Paste);
    let settings = with_turbo(AfterStop::Paste);
    let running = rig.hold_decode(&handle, 1);
    let id = stopped_quietly(&rig, &handle, &one(2));
    tick(&rig, &handle, 60_000, &with(AfterStop::Paste));
    assert_eq!(
        note_state(&handle),
        Some(NoteState::Saving),
        "queued with the model there"
    );
    handle.apply_settings(settings.clone()).unwrap();
    assert_waits(&handle, &id);
    decided(&handle);
    assert_eq!(note(&handle), saved_for(&id, &rig, 4_000));
    assert_eq!(find(&handle, &running).state, State::Transcribing);
    tick(&rig, &handle, 4_000, &settings);
    assert_eq!(note(&handle), None);
    rig.release_decode();
    handle.shutdown();
}

#[test]
fn the_note_goes_with_its_dictation_deleted_while_it_was_decoded() {
    let (rig, handle) = ready("note-deleted", AfterStop::Paste);
    *lock(&rig.engines.hold) = Some(1);
    let id = stopped_quietly(&rig, &handle, &one(1));
    assert_eq!(note_state(&handle), Some(NoteState::Saving));
    handle.delete(&id).unwrap();
    wait_for("the end of the note", || note(&handle).is_none());
    rig.release_decode();
    handle.shutdown();
}

#[test]
fn a_saved_note_turns_to_nothing_heard_when_the_late_decode_finds_no_words() {
    for (name, samples, heard) in [
        ("silent", audio(&[(2_000, None)]), false),
        ("words", one(2), true),
    ] {
        let (rig, handle) = ready(&format!("note-late-{name}"), AfterStop::Paste);
        let held = rig.hold_decode(&handle, 1);
        let id = stopped_quietly(&rig, &handle, &samples);
        handle.apply_settings(with_turbo(AfterStop::Paste)).unwrap();
        decided(&handle);
        let saved = saved_for(&id, &rig, 4_000);
        assert_eq!(note(&handle), saved, "{name}: it waits for the model");

        let settings = with(AfterStop::Paste);
        tick(&rig, &handle, 3_000, &settings);
        // Its text actions would open a review, which keeps the note silent.
        handle.delete(&held).unwrap();
        rig.release_decode();
        if heard {
            wait_state(&handle, &id, State::Done);
            assert_eq!(note(&handle), saved, "{name}: its time goes on");
        } else {
            wait_for("the removal", || {
                handle.snapshot().dictations.iter().all(|d| d.id != id)
            });
            let until_ms = rig.clock.now_ms() + 4_000;
            let state = NoteState::NothingHeard { until_ms };
            assert_eq!(note(&handle), Some(SavedNote { id, state }), "{name}");
            tick(&rig, &handle, 3_999, &settings);
            assert!(note(&handle).is_some(), "still there 1 ms before");
            tick(&rig, &handle, 1, &settings);
            assert_eq!(note(&handle), None, "gone on the dot");
        }
        handle.shutdown();
    }
}

#[test]
fn an_empty_decode_leaves_the_note_of_another_dictation_alone() {
    let (rig, handle) = ready("note-other", AfterStop::Paste);
    rig.hold_decode(&handle, 1);
    let silent = stopped_quietly(&rig, &handle, &audio(&[(2_000, None)]));
    rig.clock.advance(1_000);
    let words = stopped_quietly(&rig, &handle, &one(2));
    handle.apply_settings(with_turbo(AfterStop::Paste)).unwrap();
    decided(&handle);
    let saved = saved_for(&words, &rig, 4_000);
    assert_eq!(note(&handle), saved);
    handle.apply_settings(with(AfterStop::Paste)).unwrap();
    rig.release_decode();
    wait_for("the removal", || {
        handle.snapshot().dictations.iter().all(|d| d.id != silent)
    });
    wait_state(&handle, &words, State::Done);
    assert_eq!(note(&handle), saved);
    handle.shutdown();
}

/// Stops the app and starts it again as `ready` did.
fn restart_as_before(rig: &Rig, handle: &DictationHandle) -> DictationHandle {
    handle.shutdown();
    rig.start_with(with(AfterStop::PasteAndSend))
}

#[test]
fn a_quiet_dictation_that_failed_stays_quiet_when_it_is_retried() {
    for restarted in [false, true] {
        let what = format!("restarted: {restarted}");
        let name = format!("quiet-retried-{restarted}");
        let (rig, mut handle) = ready(&name, AfterStop::PasteAndSend);
        *lock(&rig.engines.fail) = Some(1);
        let id = stopped_quietly(&rig, &handle, &one(1));
        let failed = wait_state(&handle, &id, State::Failed);
        assert_eq!(failed.quiet, Some(Quiet::Stopped), "{what}");
        let notices = rig.glances.notices();
        assert_eq!(notices, [FAILED], "{what}");
        *lock(&rig.engines.fail) = None;
        if restarted {
            handle = restart_as_before(&rig, &handle);
        }
        handle.retry(&id, false).unwrap();
        let d = wait_state(&handle, &id, State::Done);
        assert_eq!(
            (d.text.as_str(), d.quiet),
            ("w1.", Some(Quiet::ReviewClosed)),
            "{what}: quiet, and kept whatever its words"
        );
        assert_eq!(rig.outlet.calls(), [], "{what}");
        assert_eq!(rig.glances.notices(), notices, "{what}: nothing new said");
        assert!(lock(&rig.rewrite.calls).is_empty(), "{what}: no action ran");
        assert_eq!(handle.snapshot().review, None, "{what}");
        handle.copy(&id).unwrap();
        assert_eq!(rig.outlet.calls(), [Out::Copy("w1.".into())], "{what}");
        handle.shutdown();
    }
}

#[test]
fn a_quiet_dictation_without_words_is_kept_once_retried() {
    // Alone, and with the others that failed: both retries are asked for.
    for all in [false, true] {
        let what = format!("all: {all}");
        let (rig, handle) = ready(&format!("quiet-retried-empty-{all}"), AfterStop::Paste);
        *lock(&rig.engines.fail) = Some(1);
        let id = stopped_quietly(&rig, &handle, &one(1));
        wait_state(&handle, &id, State::Failed);
        *lock(&rig.engines.fail) = None;
        lock(&rig.engines.words).push((1, " "));
        if all {
            assert_eq!(handle.retry_failed(false), Ok(1));
        } else {
            handle.retry(&id, false).unwrap();
        }
        wait_for("the decode", || {
            handle
                .snapshot()
                .dictations
                .iter()
                .all(|d| d.id != id || d.state == State::Done)
        });
        assert_eq!(find(&handle, &id).text, "", "{what}: kept");
        assert!(rig.store().audio_path(&id).unwrap().exists(), "{what}");
        assert_eq!(rig.outlet.calls(), [], "{what}");
        assert_eq!(rig.glances.notices(), [FAILED], "{what}");
        handle.shutdown();
    }
}

#[test]
fn a_retry_leaves_a_dictation_that_was_not_quiet_to_be_handed_on() {
    let (rig, handle) = ready("plain-retried", AfterStop::Paste);
    *lock(&rig.engines.fail) = Some(1);
    let id = rig.dictate(&handle, &one(1));
    wait_state(&handle, &id, State::Failed);
    *lock(&rig.engines.fail) = None;
    handle.retry(&id, false).unwrap();
    wait_for("the action and the copy", || {
        rig.outlet.calls().first() == Some(&Out::CopyKeeping("Clean.".into()))
    });
    assert_eq!(find(&handle, &id).quiet, None);
    handle.shutdown();
}

/// What happens between the note that says saved and the empty decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Meanwhile {
    Expired,
    Restarted,
    Closed,
    /// Closed, but that was the note of another dictation.
    OtherClosed,
    Recording,
    Off,
}

#[test]
fn nothing_heard_is_said_after_the_saved_note_expired_unless_closed_recording_or_off() {
    use Meanwhile::*;
    for (what, said) in [
        (Expired, true),
        (Restarted, true),
        (OtherClosed, true),
        (Closed, false),
        (Recording, false),
        (Off, false),
    ] {
        let (rig, mut handle) = ready(&format!("note-gone-{what:?}"), AfterStop::Paste);
        let mut settings = with_turbo(AfterStop::Paste);
        handle.apply_settings(settings.clone()).unwrap();
        let id = stopped_quietly(&rig, &handle, &audio(&[(2_000, None)]));
        assert_waits(&handle, &id);
        assert_eq!(note(&handle), saved_for(&id, &rig, 4_000), "{what:?}");
        if what == Closed {
            handle.note_close().unwrap();
        }
        tick(&rig, &handle, 4_000, &settings);
        assert_eq!(note(&handle), None, "{what:?}: gone");
        match what {
            Expired | Closed => {}
            Restarted => {
                handle.shutdown();
                handle = rig.start_with(settings.clone());
            }
            OtherClosed => {
                let other = stopped_quietly(&rig, &handle, &one(1));
                handle.note_close().unwrap();
                handle.delete(&other).unwrap();
            }
            Recording => drop(handle.start_recording().unwrap()),
            Off => settings.saved_note_seconds = 0,
        }
        rig.clock.advance(60_000);
        install(&rig.models(), settings.model());
        handle.apply_settings(settings.clone()).unwrap();
        wait_for("the removal", || {
            handle.snapshot().dictations.iter().all(|d| d.id != id)
        });
        let until_ms = rig.clock.now_ms() + 4_000;
        let state = NoteState::NothingHeard { until_ms };
        assert_eq!(
            note(&handle),
            said.then_some(SavedNote { id, state }),
            "{what:?}"
        );
        tick(&rig, &handle, 3_999, &settings);
        assert_eq!(note(&handle).is_some(), said, "{what:?}: 1 ms before");
        tick(&rig, &handle, 1, &settings);
        assert_eq!(note(&handle), None, "{what:?}: gone on the dot");
        handle.shutdown();
    }
}

/// Installs the turbo model and waits until `id`, which has no words, is removed.
fn decoded_empty(rig: &Rig, handle: &DictationHandle, id: &str, settings: &DictationSettings) {
    install(&rig.models(), settings.model());
    handle.apply_settings(settings.clone()).unwrap();
    wait_for("the removal", || {
        handle.snapshot().dictations.iter().all(|d| d.id != id)
    });
}

fn nothing_heard_for(id: &str, rig: &Rig) -> Option<SavedNote> {
    Some(SavedNote {
        id: id.into(),
        state: NoteState::NothingHeard {
            until_ms: rig.clock.now_ms() + 4_000,
        },
    })
}

#[test]
fn nothing_heard_of_an_older_dictation_is_not_said_while_a_newer_one_is_decoded() {
    let (rig, handle) = ready("note-older-empty", AfterStop::Paste);
    let settings = with_turbo(AfterStop::Paste);
    handle.apply_settings(settings.clone()).unwrap();
    let empty = stopped_quietly(&rig, &handle, &audio(&[(2_000, None)]));
    rig.clock.advance(1_000);
    let words = rig.dictate(&handle, &one(2));
    assert_eq!(note(&handle), None, "the start closed it");
    *lock(&rig.engines.hold) = Some(2);
    decoded_empty(&rig, &handle, &empty, &settings);
    wait_for("the held decode", || {
        rig.engines.held.load(Ordering::SeqCst) == 1
    });
    let state = find(&handle, &words).state;
    assert_eq!(state, State::Transcribing, "the panel shows this one");
    assert_eq!(note(&handle), None);
    rig.release_decode();
    wait_state(&handle, &words, State::Done);
    assert_eq!(note(&handle), None, "nor afterwards");
    handle.shutdown();
}

#[test]
fn nothing_heard_is_not_said_over_the_review_of_another_dictation_nor_once_it_closes() {
    let (rig, handle) = ready("note-review", AfterStop::Paste);
    let words = stopped_quietly(&rig, &handle, &one(1));
    wait_state(&handle, &words, State::Done);
    let settings = with_turbo(AfterStop::Paste);
    handle.apply_settings(settings.clone()).unwrap();
    rig.clock.advance(1_000);
    let empty = stopped_quietly(&rig, &handle, &audio(&[(2_000, None)]));
    // Its review alone, its text done: a continuation given up.
    handle.review_continue(&words, None, None).unwrap();
    handle.discard().unwrap();
    assert_eq!(find(&handle, &words).state, State::Done);
    decoded_empty(&rig, &handle, &empty, &settings);
    assert_eq!(handle.snapshot().review.map(|r| r.id), Some(words.clone()));
    assert_eq!(note(&handle), None);
    handle.review_close(&words, None).unwrap();
    assert_eq!(note(&handle), None, "nor once it closes");
    handle.shutdown();
}

#[test]
fn a_note_still_shown_goes_without_nothing_heard_when_the_actions_of_another_open_its_review() {
    for shown in ["saving", "saved"] {
        let (rig, handle) = ready(&format!("note-under-review-{shown}"), AfterStop::Paste);
        *lock(&rig.rewrite.answers) = [Answer {
            steps: vec![Step::Until(1_000)],
            end: Ok("Clean.".into()),
        }]
        .into();
        let settings = with(AfterStop::Paste);
        let other = rig.hold_decode(&handle, 1);
        let empty = stopped_quietly(&rig, &handle, &audio(&[(2_000, None)]));
        if shown == "saved" {
            handle.apply_settings(with_turbo(AfterStop::Paste)).unwrap();
            decided(&handle);
            assert_eq!(note(&handle), saved_for(&empty, &rig, 4_000));
            handle.apply_settings(settings.clone()).unwrap();
        } else {
            assert_eq!(note_state(&handle), Some(NoteState::Saving));
        }
        rig.release_decode();
        wait_for("the removal", || {
            handle.snapshot().dictations.iter().all(|d| d.id != empty)
        });
        let review = handle.snapshot().review.map(|r| r.id);
        assert_eq!(review, Some(other), "{shown}: its action still runs");
        assert_eq!(note(&handle), None, "{shown}");

        wait_for("the action at work", || {
            rig.rewrite.waiting.load(Ordering::SeqCst)
        });
        rig.clock.advance(1_000);
        wait_for("the end of the review", || {
            handle.snapshot().review.is_none()
        });
        tick(&rig, &handle, PASTE_DELAY_MS, &settings);
        let pasted = [Out::CopyKeeping("Clean.".into()), Out::Paste];
        assert_eq!(rig.outlet.calls(), pasted, "{shown}");
        assert_eq!(note(&handle), None, "{shown}: nor once the review closed");
        handle.shutdown();
    }
}

#[test]
fn a_recovered_dictation_still_to_be_decoded_does_not_hold_back_nothing_heard() {
    for recovered in [true, false] {
        let (rig, handle) = ready(&format!("note-recovered-{recovered}"), AfterStop::Paste);
        let settings = with_turbo(AfterStop::Paste);
        handle.apply_settings(settings.clone()).unwrap();
        let empty = stopped_quietly(&rig, &handle, &audio(&[(2_000, None)]));
        rig.clock.advance(1_000);
        let words = rig.dictate(&handle, &one(2));
        handle.shutdown();
        let mut d = rig.store().load(&words).unwrap().unwrap();
        d.recovered = recovered;
        rig.store().save(&d).unwrap();
        let handle = rig.start_with(settings.clone());
        decoded_empty(&rig, &handle, &empty, &settings);
        let said = nothing_heard_for(&empty, &rig).filter(|_| recovered);
        assert_eq!(note(&handle), said, "recovered: {recovered}");
        wait_state(&handle, &words, State::Done);
        assert_eq!(note(&handle), said, "recovered: {recovered}, at its end");
        handle.shutdown();
    }
}

#[test]
fn of_two_empty_dictations_in_a_row_the_last_is_reported() {
    let (rig, handle) = ready("note-two-empty", AfterStop::Paste);
    let settings = with_turbo(AfterStop::Paste);
    handle.apply_settings(settings.clone()).unwrap();
    let silence = audio(&[(2_000, None)]);
    let first = stopped_quietly(&rig, &handle, &silence);
    rig.clock.advance(1_000);
    let last = stopped_quietly(&rig, &handle, &silence);
    tick(&rig, &handle, 4_000, &settings);
    assert_eq!(note(&handle), None, "both notes are gone");
    decoded_empty(&rig, &handle, &last, &settings);
    assert!(handle.snapshot().dictations.iter().all(|d| d.id != first));
    assert_eq!(note(&handle), nothing_heard_for(&last, &rig));
    handle.shutdown();
}

/// What comes after two dictations without words whose notes were both closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Then {
    Decoded,
    /// The second is deleted, so the first is the last to be decoded and could speak.
    SecondDeleted,
    /// A third one, whose note is not closed.
    Third,
}

#[test]
fn each_note_the_user_closed_stays_closed_and_one_not_closed_is_said() {
    for then in [Then::Decoded, Then::SecondDeleted, Then::Third] {
        let (rig, handle) = ready(&format!("notes-closed-{then:?}"), AfterStop::Paste);
        let settings = with_turbo(AfterStop::Paste);
        handle.apply_settings(settings.clone()).unwrap();
        let silence = audio(&[(2_000, None)]);
        let [first, second] = [(); 2].map(|()| {
            let id = stopped_quietly(&rig, &handle, &silence);
            handle.note_close().unwrap();
            rig.clock.advance(1_000);
            id
        });
        let last = match then {
            Then::Decoded => second,
            Then::SecondDeleted => {
                handle.delete(&second).unwrap();
                first
            }
            Then::Third => {
                let third = stopped_quietly(&rig, &handle, &silence);
                tick(&rig, &handle, 4_000, &settings);
                third
            }
        };
        assert_eq!(note(&handle), None, "{then:?}");
        decoded_empty(&rig, &handle, &last, &settings);
        assert!(handle.snapshot().dictations.is_empty(), "{then:?}");
        let said = nothing_heard_for(&last, &rig).filter(|_| then == Then::Third);
        assert_eq!(note(&handle), said, "{then:?}");
        handle.shutdown();
    }
}
