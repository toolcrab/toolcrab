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
    let handle = rig.start_with(DictationSettings {
        after_stop: after.as_config().into(),
        auto_actions: vec![CLEAN_UP.into()],
        ..settings()
    });
    (rig, handle)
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
