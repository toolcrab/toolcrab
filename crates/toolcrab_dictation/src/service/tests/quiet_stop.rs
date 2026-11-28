//! A quiet stop (Escape on the panel): the dictation is kept in the list and nothing else
//! happens; with no words a new one is gone, a continuation keeps its text.

use super::*;
use crate::service::actions::CLEAN_UP;
use crate::service::rewrite::fake::Answer;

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
