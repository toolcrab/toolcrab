//! `after_stop`: review after Stop (kept, edited, pasted into its app, copied, closed) and
//! paste-and-send.

use toolcrab_platform::PasteboardContent;

use super::*;
use crate::review::{ACTIVATE_WAIT_MS, SEND_DELAY_MS};

fn term() -> AppId {
    AppId::bundle("com.apple.Terminal")
}

fn with(after: AfterStop) -> DictationSettings {
    DictationSettings {
        after_stop: after.as_config().into(),
        ..settings()
    }
}

/// A rig whose front app is the terminal, pasting allowed, started with `after`.
fn started(name: &str, after: AfterStop) -> (Rig, DictationHandle) {
    let rig = rig(name);
    rig.install();
    *lock(&rig.outlet.frontmost) = Some(term());
    *lock(&rig.outlet.can_paste) = true;
    let handle = rig.start_with(with(after));
    (rig, handle)
}

/// The text and detail of the last notice.
fn last_notice(rig: &Rig) -> (Label, Option<Detail>) {
    match lock(&rig.glances.0).last() {
        Some(Glance::Notice(notice)) => (notice.text.clone(), notice.detail.clone()),
        other => panic!("a notice last, not {other:?}"),
    }
}

fn copied_because(key: &'static str) -> (Label, Option<Detail>) {
    (Label::key(COPIED), Some(Detail::Text(Label::key(key))))
}

fn review(handle: &DictationHandle) -> Option<Review> {
    handle.snapshot().review
}

fn state(handle: &DictationHandle) -> Option<ReviewState> {
    review(handle).map(|r| r.state)
}

/// Moves the clock by `ms` and waits for the controller to have looked at it.
fn tick(rig: &Rig, handle: &DictationHandle, ms: u64) {
    rig.clock.advance(ms);
    handle.apply_settings(with(AfterStop::Review)).unwrap();
}

/// A dictation in review, done, with the user in Toolcrab's panel and a third app noted.
fn in_review(rig: &Rig, handle: &DictationHandle, piece: u32) -> String {
    *lock(&rig.outlet.toolcrab_active) = false;
    let id = rig.dictate(handle, &one(piece));
    wait_state(handle, &id, State::Done);
    *lock(&rig.outlet.toolcrab_active) = true;
    id
}

#[test]
fn paste_mode_never_opens_a_review() {
    let (rig, handle) = started("review-off", AfterStop::Paste);
    let id = rig.dictate(&handle, &one(1));
    wait_state(&handle, &id, State::Done);
    assert_eq!(review(&handle), None);
    assert_eq!(rig.outlet.calls(), [Out::CopyKeeping("w1.".into())]);
    assert_eq!(
        handle.review_close(&id, None),
        Err(Error::NoReview(id.clone()))
    );
    handle.shutdown();
}

#[test]
fn without_the_panel_a_review_stop_pastes_as_paste_does() {
    let rig = rig("review-no-panel");
    rig.install();
    *lock(&rig.outlet.frontmost) = Some(term());
    *lock(&rig.outlet.can_paste) = true;
    *lock(&rig.outlet.no_panel) = true;
    let handle = rig.start_with(with(AfterStop::Review));
    let id = rig.dictate(&handle, &one(1));
    wait_state(&handle, &id, State::Done);
    assert_eq!(review(&handle), None, "nothing could show it");
    assert_eq!(rig.outlet.calls(), [Out::CopyKeeping("w1.".into())]);
    tick(&rig, &handle, PASTE_DELAY_MS);
    assert_eq!(rig.outlet.calls().last(), Some(&Out::Paste));

    // Started with Toolcrab in front: no review either, only a copy.
    *lock(&rig.outlet.toolcrab_active) = true;
    let own = rig.dictate(&handle, &one(2));
    wait_state(&handle, &own, State::Done);
    assert_eq!(review(&handle), None, "started in Toolcrab");
    assert_eq!(
        rig.outlet.calls().last(),
        Some(&Out::Copy("w2.".into())),
        "nothing to paste into"
    );
    handle.shutdown();
}

#[test]
fn without_the_panel_continue_from_the_list_opens_no_review_and_delivers_the_whole_text() {
    let rig = rig("review-no-panel-continue");
    rig.install();
    *lock(&rig.outlet.frontmost) = Some(term());
    *lock(&rig.outlet.can_paste) = true;
    *lock(&rig.outlet.no_panel) = true;
    let handle = rig.start_with(with(AfterStop::Review));
    let id = rig.dictate(&handle, &one(1));
    wait_state(&handle, &id, State::Done);
    tick(&rig, &handle, PASTE_DELAY_MS);
    assert_eq!(
        rig.outlet.calls(),
        [Out::CopyKeeping("w1.".into()), Out::Paste]
    );

    handle.review_continue(&id, None, None).unwrap();
    assert_eq!(review(&handle), None, "nothing could show it");
    let samples = one(2);
    rig.record(&id, &samples, 2 * samples.len());
    assert_eq!(handle.stop(), Ok(id.clone()));
    assert_eq!(review(&handle), None);
    wait_state(&handle, &id, State::Done);
    assert_eq!(find(&handle, &id).text, "w1. w2.");
    tick(&rig, &handle, PASTE_DELAY_MS);
    assert_eq!(
        rig.outlet.calls()[2..],
        [Out::CopyKeeping("w1. w2.".into()), Out::Paste],
        "delivered as a stop without review delivers"
    );
    assert_eq!(review(&handle), None);
    handle.shutdown();
}

/// Records `piece` into a new dictation, or into `id` going on after `before` samples, and stops
/// it to `ending`; its id once done.
fn stopped_to(
    rig: &Rig,
    handle: &DictationHandle,
    go_on: Option<(&str, usize)>,
    piece: u32,
    ending: Ending,
) -> String {
    let samples = one(piece);
    let id = match go_on {
        Some((id, before)) => {
            handle.review_continue(id, None, None).unwrap();
            rig.record(id, &samples, before + samples.len());
            id.to_string()
        }
        None => {
            let id = handle.start_recording().unwrap();
            rig.record(&id, &samples, samples.len());
            id
        }
    };
    assert_eq!(handle.stop_to(ending, false), Ok(id.clone()));
    wait_state(handle, &id, State::Done);
    tick(rig, handle, PASTE_DELAY_MS);
    tick(rig, handle, SEND_DELAY_MS);
    id
}

#[test]
fn without_the_panel_a_continuation_is_sent_or_not_as_its_own_stop_says() {
    for (first, then) in [
        (Ending::PasteAndSend, Ending::AsSet),
        (Ending::AsSet, Ending::PasteAndSend),
        (Ending::PasteAndSend, Ending::PasteAndSend),
    ] {
        let name = format!("no-panel-continue-{}-{}", first.key(), then.key());
        let rig = rig(&name);
        rig.install();
        *lock(&rig.outlet.frontmost) = Some(term());
        *lock(&rig.outlet.can_paste) = true;
        *lock(&rig.outlet.no_panel) = true;
        let handle = rig.start_with(with(AfterStop::Review));
        let id = stopped_to(&rig, &handle, None, 1, first);
        let sent = |ending: Ending, text: &str| {
            let mut want = vec![Out::CopyKeeping(text.into()), Out::Paste];
            if ending == Ending::PasteAndSend {
                want.push(Out::Enter);
            }
            want
        };
        let before = rig.outlet.calls();
        assert_eq!(before, sent(first, "w1."), "{name}");
        stopped_to(&rig, &handle, Some((&id, one(1).len())), 2, then);
        assert_eq!(find(&handle, &id).text, "w1. w2.", "{name}");
        assert_eq!(
            rig.outlet.calls()[before.len()..],
            sent(then, "w1. w2."),
            "{name}: as the continuation's stop says"
        );
        handle.shutdown();
    }
}

#[test]
fn with_the_panel_a_continuation_stays_in_review_whatever_either_stop_said() {
    for (first, then) in [
        (Ending::PasteAndSend, Ending::AsSet),
        (Ending::Paste, Ending::PasteAndSend),
    ] {
        let name = format!("panel-continue-{}-{}", first.key(), then.key());
        let (rig, handle) = started(&name, AfterStop::Paste);
        let id = stopped_to(&rig, &handle, None, 1, first);
        let before = rig.outlet.calls().len();
        assert!(before > 0, "{name}: the first stop delivered");
        stopped_to(&rig, &handle, Some((&id, one(1).len())), 2, then);
        assert_eq!(find(&handle, &id).text, "w1. w2.", "{name}");
        assert_eq!(state(&handle), Some(ReviewState::Open), "{name}");
        assert_eq!(rig.outlet.calls().len(), before, "{name}: nothing more");
        handle.shutdown();
    }
}

#[test]
fn a_stop_keeps_the_dictation_in_review_and_delivers_nothing() {
    let (rig, handle) = started("review-stop", AfterStop::Review);
    let id = rig.dictate(&handle, &one(1));
    let opened = review(&handle).expect("open from the stop on, before the text");
    assert_eq!(
        opened,
        Review {
            id: id.clone(),
            app: Some(term()),
            can_paste: true,
            state: ReviewState::Open,
        }
    );
    assert_eq!(
        handle.review_paste(&id, None, false),
        Err(Error::NoText),
        "not before the text is done"
    );
    wait_state(&handle, &id, State::Done);
    tick(&rig, &handle, PASTE_DELAY_MS * 3);
    assert!(rig.outlet.calls().is_empty(), "nothing copied or pasted");
    assert!(rig.glances.notices().is_empty());
    assert_eq!(state(&handle), Some(ReviewState::Open));
    handle.shutdown();
}

#[test]
fn a_said_stop_opens_the_review_like_the_button() {
    let rig = rig("review-voice");
    rig.install();
    *lock(&rig.outlet.frontmost) = Some(term());
    *lock(&rig.outlet.can_paste) = true;
    rig.say(&[(2, " Закончить запись.")]);
    let handle = rig.start_with(with(AfterStop::Review));
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    let speech = pieces(&[1, 2, 3]);
    rig.record(&id, &speech, speech.len());
    wait_for("the stop", || {
        rig.clock.advance(LIVE_CHECK_MS);
        find(&handle, &id).state != State::Recording
    });
    wait_state(&handle, &id, State::Done);
    assert_eq!(review(&handle).map(|r| r.id), Some(id));
    assert!(rig.outlet.calls().is_empty());
    handle.shutdown();
}

#[test]
fn a_paste_activates_the_app_then_pastes_and_ends_the_review_as_a_prompt() {
    let (rig, handle) = started("review-paste", AfterStop::Review);
    let id = in_review(&rig, &handle, 1);
    handle.review_paste(&id, None, false).unwrap();
    assert_eq!(state(&handle), Some(ReviewState::Pasting { send: false }));
    assert_eq!(
        handle.review_copy(&id, None),
        Err(Error::Pasting),
        "one action at a time"
    );
    assert_eq!(
        rig.outlet.calls(),
        [Out::CopyKeeping("w1.".into()), Out::Activate(term())]
    );
    tick(&rig, &handle, PASTE_DELAY_MS);
    assert_eq!(
        rig.outlet.calls().len(),
        2,
        "in front now: the paste waits a delay"
    );
    tick(&rig, &handle, PASTE_DELAY_MS);
    assert_eq!(rig.outlet.calls()[2..], [Out::Paste]);
    assert_eq!(review(&handle), None);
    assert!(labels(&handle, &id).contains(&tags::PROMPT.to_string()));
    tick(&rig, &handle, SEND_DELAY_MS);
    assert_eq!(rig.outlet.calls().len(), 3, "no Enter without send");
    assert!(rig.glances.notices().is_empty(), "a paste says nothing");
    handle.shutdown();
}

#[test]
fn send_presses_enter_only_after_the_paste_and_its_delay() {
    let (rig, handle) = started("review-send", AfterStop::Review);
    let id = rig.dictate(&handle, &one(1));
    wait_state(&handle, &id, State::Done);
    // Still in the terminal (the panel never took the keyboard): no activation needed.
    handle.review_paste(&id, None, true).unwrap();
    assert_eq!(rig.outlet.calls(), [Out::CopyKeeping("w1.".into())]);
    tick(&rig, &handle, PASTE_DELAY_MS);
    assert_eq!(rig.outlet.calls()[1..], [Out::Paste]);
    assert_eq!(state(&handle), Some(ReviewState::Pasting { send: true }));
    tick(&rig, &handle, SEND_DELAY_MS - 1);
    assert_eq!(rig.outlet.calls().len(), 2, "not before the paste settled");
    tick(&rig, &handle, 1);
    assert_eq!(rig.outlet.calls()[2..], [Out::Enter]);
    assert_eq!(review(&handle), None);
    handle.shutdown();
}

#[test]
fn an_edited_text_is_saved_as_an_edit_and_pasted_an_unchanged_one_is_no_edit() {
    let (rig, handle) = started("review-edit", AfterStop::Review);
    let same = in_review(&rig, &handle, 1);
    handle.review_paste(&same, Some("  w1.  "), false).unwrap();
    assert_eq!(
        find(&handle, &same).edited_at,
        None,
        "the same text trimmed"
    );
    tick(&rig, &handle, PASTE_DELAY_MS);
    tick(&rig, &handle, PASTE_DELAY_MS);
    assert_eq!(review(&handle), None);

    let edited = in_review(&rig, &handle, 2);
    assert_eq!(
        handle.review_paste(&edited, Some("   "), false),
        Err(Error::Refused(Refusal::EmptyText))
    );
    assert_eq!(
        state(&handle),
        Some(ReviewState::Open),
        "a refusal keeps it open"
    );
    handle
        .review_paste(&edited, Some("Mine, corrected."), false)
        .unwrap();
    let d = find(&handle, &edited);
    let now = rig.clock.now_ms();
    assert_eq!(
        (d.text.as_str(), d.edited_at),
        ("Mine, corrected.", Some(now))
    );
    assert_eq!(texts(&d), ["w2."], "the recognized text stays");
    assert_eq!(rig.store().load(&edited).unwrap().unwrap(), d, "saved");
    assert_eq!(
        rig.outlet.calls().last(),
        Some(&Out::Activate(term())),
        "the edit is what is copied first"
    );
    assert!(
        rig.outlet
            .calls()
            .contains(&Out::CopyKeeping("Mine, corrected.".into()))
    );
    handle.shutdown();
}

#[test]
fn a_gone_app_fails_with_the_text_on_the_clipboard_and_pastes_nowhere() {
    let (rig, handle) = started("review-gone", AfterStop::Review);
    let id = in_review(&rig, &handle, 1);
    *lock(&rig.outlet.gone) = true;
    handle.review_paste(&id, None, true).unwrap();
    let Some(ReviewState::Failed(ReviewFailure::AppGone(why))) = state(&handle) else {
        panic!("gone, not {:?}", state(&handle))
    };
    assert!(why.contains("not running"), "{why}");
    assert_eq!(rig.glances.notices(), [COPIED]);
    assert_eq!(last_notice(&rig), copied_because(NOT_PASTED_GONE));
    tick(&rig, &handle, ACTIVATE_WAIT_MS + SEND_DELAY_MS);
    assert_eq!(
        rig.outlet.calls(),
        [Out::CopyKeeping("w1.".into())],
        "no paste, no Enter"
    );

    *lock(&rig.outlet.gone) = false;
    handle.review_paste(&id, None, false).unwrap();
    assert_eq!(
        state(&handle),
        Some(ReviewState::Pasting { send: false }),
        "a failed review can try again"
    );
    handle.shutdown();
}

#[test]
fn an_app_that_stays_in_the_back_fails_at_the_end_of_the_wait() {
    let (rig, handle) = started("review-stuck", AfterStop::Review);
    let id = in_review(&rig, &handle, 1);
    *lock(&rig.outlet.stuck) = true;
    handle.review_paste(&id, None, false).unwrap();
    let steps = ACTIVATE_WAIT_MS / PASTE_DELAY_MS;
    for _ in 0..steps {
        tick(&rig, &handle, PASTE_DELAY_MS);
        assert_eq!(state(&handle), Some(ReviewState::Pasting { send: false }));
    }
    tick(&rig, &handle, PASTE_DELAY_MS);
    assert_eq!(
        state(&handle),
        Some(ReviewState::Failed(ReviewFailure::NotInFront))
    );
    assert_eq!(last_notice(&rig), copied_because(NOT_PASTED_APP));
    assert!(!rig.outlet.calls().contains(&Out::Paste));
    handle.shutdown();
}

#[test]
fn no_access_fails_before_any_activation() {
    let (rig, handle) = started("review-access", AfterStop::Review);
    let id = in_review(&rig, &handle, 1);
    *lock(&rig.outlet.can_paste) = false;
    handle.review_paste(&id, None, false).unwrap();
    assert_eq!(
        state(&handle),
        Some(ReviewState::Failed(ReviewFailure::NoAccess))
    );
    assert_eq!(last_notice(&rig), copied_because(NOT_PASTED_ACCESS));
    assert_eq!(rig.outlet.calls(), [Out::Copy("w1.".into())]);
    handle.shutdown();
}

#[test]
fn without_activation_a_paste_only_copies_and_closes() {
    let rig = rig("review-wayland");
    rig.install();
    *lock(&rig.outlet.frontmost) = Some(term());
    *lock(&rig.outlet.can_paste) = true;
    *lock(&rig.outlet.no_activation) = true;
    let handle = rig.start_with(with(AfterStop::Review));
    let id = in_review(&rig, &handle, 1);
    assert_eq!(review(&handle).map(|r| r.can_paste), Some(false));
    handle.review_paste(&id, None, true).unwrap();
    tick(&rig, &handle, ACTIVATE_WAIT_MS + SEND_DELAY_MS);
    assert_eq!(rig.outlet.calls(), [Out::Copy("w1.".into())]);
    assert_eq!(review(&handle), None);
    assert_eq!(rig.glances.notices(), [COPIED]);
    handle.shutdown();
}

#[test]
fn copy_and_close_end_the_review_and_keep_the_dictation() {
    let (rig, handle) = started("review-close", AfterStop::Review);
    let copied = in_review(&rig, &handle, 1);
    handle.review_copy(&copied, Some("Copied text.")).unwrap();
    assert_eq!(review(&handle), None);
    assert_eq!(rig.outlet.calls(), [Out::Copy("Copied text.".into())]);
    assert_eq!(rig.glances.notices(), [COPIED]);
    assert!(!labels(&handle, &copied).contains(&tags::PROMPT.to_string()));

    let closed = in_review(&rig, &handle, 2);
    handle.review_close(&closed, Some("  ")).unwrap();
    assert_eq!(review(&handle), None, "a close always closes");
    assert_eq!(
        find(&handle, &closed).text,
        "w2.",
        "an empty edit is dropped"
    );
    assert_eq!(rig.outlet.calls().len(), 1, "a close copies nothing");
    assert_eq!(
        handle.review_close(&closed, None),
        Err(Error::NoReview(closed.clone()))
    );

    let pasting = in_review(&rig, &handle, 3);
    *lock(&rig.outlet.stuck) = true;
    handle.review_paste(&pasting, None, false).unwrap();
    handle.review_close(&pasting, None).unwrap();
    tick(&rig, &handle, ACTIVATE_WAIT_MS * 2);
    assert!(
        !rig.outlet.calls().contains(&Out::Paste),
        "the close stopped it"
    );
    assert_eq!(handle.snapshot().dictations.len(), 3);
    handle.shutdown();
}

/// Puts a folder in place of the saved file of `id`, so that no write of it succeeds; the path
/// to clear to make it writable again.
fn unwritable(rig: &Rig, id: &str) -> std::path::PathBuf {
    let file = rig.store().session_dir(id).unwrap().join("dictation.json");
    fs::remove_file(&file).unwrap();
    // The atomic rename onto a folder fails on every system.
    fs::create_dir_all(file.join("in-the-way")).unwrap();
    file
}

#[test]
fn an_edit_in_review_that_cannot_be_saved_keeps_the_review_open_and_says_so() {
    let (rig, handle) = started("review-unsaved", AfterStop::Review);
    let id = in_review(&rig, &handle, 1);
    let file = unwritable(&rig, &id);
    rig.clock.advance(1_000);
    let failed = |result: Result<(), Error>| matches!(result, Err(Error::Failed(_)));

    assert!(failed(handle.review_close(&id, Some("Mine."))), "close");
    assert!(failed(handle.review_copy(&id, Some("Mine."))), "copy");
    assert!(
        failed(handle.review_paste(&id, Some("Mine."), false)),
        "paste"
    );
    assert_eq!(
        state(&handle),
        Some(ReviewState::Open),
        "the edit stays in the panel"
    );
    assert_eq!(
        find(&handle, &id).text,
        "w1.",
        "nothing unsaved is taken as saved"
    );
    assert!(rig.outlet.calls().is_empty(), "nothing copied or pasted");
    assert_eq!(rig.glances.notices(), [SAVE_FAILED; 3]);

    handle.review_close(&id, Some("  ")).unwrap();
    assert_eq!(
        review(&handle),
        None,
        "an edit that is refused closes as before"
    );

    let again = in_review(&rig, &handle, 2);
    let file_again = unwritable(&rig, &again);
    assert!(failed(handle.review_close(&again, Some("Kept."))));
    fs::remove_dir_all(&file_again).unwrap();
    handle.review_close(&again, Some("Kept.")).unwrap();
    assert_eq!(review(&handle), None, "once writable, the close goes");
    assert_eq!(find(&handle, &again).text, "Kept.");
    assert_eq!(
        rig.store().load(&again).unwrap().map(|d| d.text),
        Some("Kept.".into()),
        "saved"
    );
    fs::remove_dir_all(&file).unwrap();
    handle.shutdown();
}

#[test]
fn an_unchanged_text_in_review_writes_nothing_so_an_unwritable_folder_blocks_no_way_out() {
    let (rig, handle) = started("review-unchanged-unsaved", AfterStop::Review);
    let closed = in_review(&rig, &handle, 1);
    let file = unwritable(&rig, &closed);
    rig.clock.advance(1_000);
    handle.review_close(&closed, Some("w1.")).unwrap();
    assert_eq!(review(&handle), None, "the same text closes");
    assert!(rig.glances.notices().is_empty(), "nothing to say");
    assert_eq!(find(&handle, &closed).edited_at, None, "no edit");
    assert_eq!(
        fs::read_dir(&file).unwrap().count(),
        1,
        "nothing written over the folder"
    );

    let spaced = in_review(&rig, &handle, 2);
    let spaced_file = unwritable(&rig, &spaced);
    handle.review_close(&spaced, Some(" \n w2.\t ")).unwrap();
    assert_eq!(review(&handle), None, "spaces at the ends are no change");
    assert!(rig.glances.notices().is_empty());

    let copied = in_review(&rig, &handle, 3);
    let copied_file = unwritable(&rig, &copied);
    handle.review_copy(&copied, Some("  w3.")).unwrap();
    assert_eq!(review(&handle), None);
    assert_eq!(rig.outlet.calls(), [Out::Copy("w3.".into())]);
    assert_eq!(rig.glances.notices(), [COPIED], "copied, no save notice");

    let pasted = in_review(&rig, &handle, 4);
    let pasted_file = unwritable(&rig, &pasted);
    handle.review_paste(&pasted, Some("w4.  "), false).unwrap();
    assert_eq!(state(&handle), Some(ReviewState::Pasting { send: false }));
    tick(&rig, &handle, PASTE_DELAY_MS);
    tick(&rig, &handle, PASTE_DELAY_MS);
    assert_eq!(rig.outlet.calls().last(), Some(&Out::Paste), "pasted");
    assert_eq!(review(&handle), None);
    assert_eq!(rig.glances.notices(), [COPIED], "no save notice");

    let changed = in_review(&rig, &handle, 5);
    let changed_file = unwritable(&rig, &changed);
    assert!(matches!(
        handle.review_close(&changed, Some("w5 changed.")),
        Err(Error::Failed(_))
    ));
    assert_eq!(
        state(&handle),
        Some(ReviewState::Open),
        "a change still holds it"
    );
    assert_eq!(rig.glances.notices(), [COPIED, SAVE_FAILED]);
    for path in [file, spaced_file, copied_file, pasted_file, changed_file] {
        fs::remove_dir_all(path).unwrap();
    }
    handle.shutdown();
}

#[test]
fn a_new_start_a_delete_or_a_restart_ends_the_review() {
    let (rig, handle) = started("review-ends", AfterStop::Review);
    let first = in_review(&rig, &handle, 1);
    let next = handle.start_recording().unwrap();
    assert_eq!(review(&handle), None, "the next dictation ends it");
    handle.discard().unwrap();
    assert_eq!(review(&handle), None, "a discard stays a discard");
    assert_eq!(
        handle.review_paste(&first, None, false),
        Err(Error::NoReview(first.clone()))
    );
    assert!(handle.snapshot().dictations.iter().all(|d| d.id != next));

    let deleted = in_review(&rig, &handle, 2);
    handle.delete(&deleted).unwrap();
    assert_eq!(review(&handle), None);

    let kept = in_review(&rig, &handle, 3);
    handle.shutdown();
    let handle = rig.start_with(with(AfterStop::Review));
    assert_eq!(review(&handle), None, "not kept across restarts");
    assert_eq!(find(&handle, &kept).state, State::Done);
    assert_eq!(find(&handle, &first).text, "w1.");
    handle.shutdown();
}

#[test]
fn an_empty_dictation_in_review_says_so_and_ends_it() {
    let (rig, handle) = started("review-empty", AfterStop::Review);
    let id = rig.dictate(&handle, &audio(&[(2_000, None)]));
    wait_state(&handle, &id, State::Done);
    wait_for("the notice", || rig.glances.notices() == [EMPTY]);
    assert_eq!(review(&handle), None);
    handle.shutdown();
}

#[test]
fn paste_and_send_presses_enter_once_after_a_paste_that_happened() {
    let (rig, handle) = started("send-auto", AfterStop::PasteAndSend);
    let sync = |rig: &Rig, ms| {
        rig.clock.advance(ms);
        handle
            .apply_settings(with(AfterStop::PasteAndSend))
            .unwrap();
    };
    let id = rig.dictate(&handle, &one(1));
    wait_state(&handle, &id, State::Done);
    assert_eq!(review(&handle), None);
    sync(&rig, PASTE_DELAY_MS);
    assert_eq!(
        rig.outlet.calls(),
        [Out::CopyKeeping("w1.".into()), Out::Paste]
    );
    sync(&rig, SEND_DELAY_MS - 1);
    assert_eq!(rig.outlet.calls().len(), 2);
    sync(&rig, 1);
    sync(&rig, RESTORE_AFTER_SEND_MS);
    assert_eq!(
        rig.outlet.calls()[2..],
        [Out::Enter, Out::PutBack(None)],
        "once, then the empty clipboard comes back"
    );

    // The app changed: copied only, no Enter.
    let switched = handle.start_recording().unwrap();
    *lock(&rig.outlet.frontmost) = Some(AppId::bundle("com.apple.Safari"));
    let samples = one(2);
    rig.mic.push(&samples);
    let path = rig.store().audio_path(&switched).unwrap();
    wait_for("the writer", || {
        wav::sample_count(&path).is_ok_and(|n| n as usize == samples.len())
    });
    handle.stop().unwrap();
    wait_state(&handle, &switched, State::Done);
    sync(&rig, PASTE_DELAY_MS + SEND_DELAY_MS * 2);
    assert_eq!(rig.outlet.calls()[4..], [Out::Copy("w2.".into())]);

    // Pasting not allowed: no paste, no Enter.
    *lock(&rig.outlet.frontmost) = Some(term());
    *lock(&rig.outlet.can_paste) = false;
    let denied = rig.dictate(&handle, &one(3));
    wait_state(&handle, &denied, State::Done);
    sync(&rig, PASTE_DELAY_MS + SEND_DELAY_MS * 2);
    assert_eq!(rig.outlet.calls()[5..], [Out::Copy("w3.".into())]);

    // A manual paste of a dictation never sends.
    *lock(&rig.outlet.can_paste) = true;
    handle.paste(&id).unwrap();
    sync(&rig, PASTE_DELAY_MS + SEND_DELAY_MS * 2);
    assert_eq!(
        rig.outlet.calls()[6..],
        [Out::CopyKeeping("w1.".into()), Out::Paste]
    );
    handle.shutdown();
}

#[test]
fn the_choice_changed_while_recording_decides_at_its_stop() {
    for (before, after, opens) in [
        (AfterStop::Paste, AfterStop::Review, true),
        (AfterStop::Review, AfterStop::Paste, false),
        (AfterStop::PasteAndSend, AfterStop::Review, true),
    ] {
        let name = format!("review-switch-{}-{}", before.as_config(), after.as_config());
        let (rig, handle) = started(&name, before);
        let id = handle.start_recording().unwrap();
        let speech = one(1);
        rig.record(&id, &speech, speech.len());
        handle.apply_settings(with(after)).unwrap();
        assert_eq!(handle.stop(), Ok(id.clone()));
        assert_eq!(
            review(&handle).map(|r| r.id),
            opens.then(|| id.clone()),
            "{before:?} then {after:?}"
        );
        wait_state(&handle, &id, State::Done);
        rig.clock.advance(PASTE_DELAY_MS * 3);
        handle.apply_settings(with(after)).unwrap();
        assert_eq!(
            rig.outlet.calls().is_empty(),
            opens,
            "{before:?} then {after:?}: delivered only without the review"
        );
        handle.shutdown();
    }
}

#[test]
fn a_second_paste_while_one_is_under_way_is_refused_and_the_text_goes_in_once() {
    let (rig, handle) = started("review-twice", AfterStop::Review);
    let id = in_review(&rig, &handle, 1);
    handle.review_paste(&id, Some("Mine."), true).unwrap();
    for send in [true, false] {
        assert_eq!(
            handle.review_paste(&id, Some("Mine."), send),
            Err(Error::Pasting),
            "a second press, send={send}"
        );
    }
    tick(&rig, &handle, PASTE_DELAY_MS);
    tick(&rig, &handle, PASTE_DELAY_MS);
    tick(&rig, &handle, SEND_DELAY_MS);
    assert_eq!(review(&handle), None);
    assert_eq!(
        rig.outlet.calls(),
        [
            Out::CopyKeeping("Mine.".into()),
            Out::Activate(term()),
            Out::Paste,
            Out::Enter
        ]
    );
    handle.shutdown();
}

/// A rig with Toolcrab itself in front (its main window, as macOS names it), started with
/// `after`.
fn in_toolcrab(name: &str, after: AfterStop) -> (Rig, DictationHandle) {
    let (rig, handle) = started(name, after);
    *lock(&rig.outlet.frontmost) = Some(AppId::bundle("dev.toolcrab"));
    *lock(&rig.outlet.toolcrab_active) = true;
    (rig, handle)
}

#[test]
fn a_dictation_started_in_toolcrab_stays_in_review_without_paste_in_every_mode() {
    for after in AfterStop::ALL {
        let (rig, handle) = in_toolcrab(&format!("review-home-{}", after.as_config()), after);
        let id = handle.start_recording().unwrap();
        assert!(handle.snapshot().recording_in_toolcrab, "{after:?}");
        let speech = one(1);
        rig.record(&id, &speech, speech.len());
        handle.stop().unwrap();
        assert!(!handle.snapshot().recording_in_toolcrab);
        assert_eq!(
            review(&handle),
            Some(Review {
                id: id.clone(),
                app: None,
                can_paste: false,
                state: ReviewState::Open,
            }),
            "{after:?}: Toolcrab is no app to paste into"
        );
        assert_eq!(find(&handle, &id).app, None);
        wait_state(&handle, &id, State::Done);
        tick(&rig, &handle, PASTE_DELAY_MS + SEND_DELAY_MS * 3);
        assert!(rig.outlet.calls().is_empty(), "{after:?}: nothing copied");
        assert!(rig.glances.notices().is_empty(), "{after:?}");
        assert_eq!(state(&handle), Some(ReviewState::Open), "{after:?}");

        handle.review_close(&id, Some("Mine, kept.")).unwrap();
        assert_eq!(review(&handle), None);
        assert_eq!(
            find(&handle, &id).text,
            "Mine, kept.",
            "{after:?}: the edit is saved"
        );
        assert!(
            rig.outlet.calls().is_empty(),
            "{after:?}: a close copies nothing"
        );
        handle.shutdown();
    }
}

#[test]
fn a_dictation_started_in_another_app_with_toolcrab_in_the_back_pastes_as_set() {
    let (rig, handle) = started("review-away", AfterStop::Paste);
    let id = handle.start_recording().unwrap();
    assert!(!handle.snapshot().recording_in_toolcrab);
    let speech = one(1);
    rig.record(&id, &speech, speech.len());
    handle.stop().unwrap();
    assert_eq!(review(&handle), None);
    wait_state(&handle, &id, State::Done);
    assert_eq!(find(&handle, &id).app, Some(term()));
    assert_eq!(rig.outlet.calls(), [Out::CopyKeeping("w1.".into())]);
    handle.shutdown();
}

#[test]
fn a_review_closed_before_its_text_delivers_nothing_once_the_text_comes() {
    for (name, after, home) in [
        ("review-early-home", AfterStop::Paste, true),
        ("review-early-set", AfterStop::Review, false),
    ] {
        let (rig, handle) = if home {
            in_toolcrab(name, after)
        } else {
            started(name, after)
        };
        *lock(&rig.engines.hold) = Some(1);
        let id = rig.dictate(&handle, &one(1));
        wait_for("the decode", || rig.engines.held.load(Ordering::SeqCst) > 0);
        handle.review_close(&id, Some("too early")).unwrap();
        *lock(&rig.engines.hold) = None;
        wait_state(&handle, &id, State::Done);
        tick(&rig, &handle, PASTE_DELAY_MS * 3);
        assert_eq!(
            find(&handle, &id).text,
            "w1.",
            "{name}: no text to edit yet"
        );
        assert!(
            rig.outlet.calls().is_empty(),
            "{name}: not copied, not pasted"
        );
        assert!(rig.glances.notices().is_empty(), "{name}");

        let next = rig.dictate(&handle, &one(2));
        wait_state(&handle, &next, State::Done);
        assert!(
            review(&handle).is_some(),
            "{name}: only the closed one was held back"
        );
        handle.shutdown();
    }
}

/// Where the front went between the copy and a key of the paste.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Turn {
    Stays,
    Safari,
    Toolcrab,
    Unknown,
}

fn turn(rig: &Rig, to: Turn) {
    match to {
        Turn::Stays => {}
        Turn::Safari => *lock(&rig.outlet.frontmost) = Some(AppId::bundle("com.apple.Safari")),
        Turn::Toolcrab => *lock(&rig.outlet.toolcrab_active) = true,
        Turn::Unknown => *lock(&rig.outlet.frontmost) = None,
    }
}

#[test]
fn a_paste_or_its_enter_goes_out_only_while_the_app_it_is_for_is_in_front() {
    // (where the front goes, before the paste keys or else before the Enter)
    for to in [Turn::Stays, Turn::Safari, Turn::Toolcrab, Turn::Unknown] {
        for before_paste in [true, false] {
            let name = format!("front-auto-{to:?}-{before_paste}");
            let (rig, handle) = started(&name, AfterStop::PasteAndSend);
            let sync = |ms| {
                rig.clock.advance(ms);
                handle
                    .apply_settings(with(AfterStop::PasteAndSend))
                    .unwrap();
            };
            let id = rig.dictate(&handle, &one(1));
            wait_state(&handle, &id, State::Done);
            if before_paste {
                turn(&rig, to);
            }
            sync(PASTE_DELAY_MS);
            if !before_paste {
                turn(&rig, to);
            }
            sync(SEND_DELAY_MS);
            sync(RESTORE_AFTER_SEND_MS);
            let case = format!("{to:?}, before the paste {before_paste}");
            let calls = rig.outlet.calls();
            let goes = matches!(to, Turn::Stays | Turn::Unknown);
            let mut want = vec![Out::CopyKeeping("w1.".into())];
            if goes || !before_paste {
                want.push(Out::Paste);
            }
            if goes {
                want.extend([Out::Enter, Out::PutBack(None)]);
                assert_eq!(labels(&handle, &id), [tags::PROMPT], "{case}");
                assert!(rig.glances.notices().is_empty(), "{case}");
            } else if !before_paste {
                want.push(Out::PutBack(None));
                assert_eq!(
                    rig.outlet.board.held(),
                    None,
                    "{case}: what the clipboard held goes back as after a paste"
                );
                assert_eq!(last_notice(&rig), (Label::key(NOT_SENT), None), "{case}");
                assert_eq!(labels(&handle, &id), [tags::PROMPT], "{case}: pasted");
            } else {
                assert_eq!(
                    rig.outlet.board.held(),
                    Some((PasteboardContent::Text("w1.".into()), false)),
                    "{case}: the text stays as a plain copy"
                );
                assert_eq!(last_notice(&rig), copied_because(NOT_PASTED_APP), "{case}");
                assert!(labels(&handle, &id).is_empty(), "{case}: no prompt");
            }
            assert_eq!(calls, want, "{case}");
            handle.shutdown();
        }
    }
}

#[test]
fn a_paste_from_review_or_its_enter_goes_out_only_while_its_app_is_in_front() {
    for to in [Turn::Stays, Turn::Safari, Turn::Toolcrab, Turn::Unknown] {
        for before_paste in [true, false] {
            let name = format!("front-review-{to:?}-{before_paste}");
            let (rig, handle) = started(&name, AfterStop::Review);
            let id = in_review(&rig, &handle, 1);
            handle.review_paste(&id, None, true).unwrap();
            tick(&rig, &handle, PASTE_DELAY_MS);
            assert_eq!(*lock(&rig.outlet.frontmost), Some(term()), "activated");
            if before_paste {
                turn(&rig, to);
            }
            tick(&rig, &handle, PASTE_DELAY_MS);
            if !before_paste {
                turn(&rig, to);
            }
            tick(&rig, &handle, SEND_DELAY_MS);
            tick(&rig, &handle, RESTORE_AFTER_SEND_MS);
            let case = format!("{to:?}, before the paste {before_paste}");
            let calls = rig.outlet.calls();
            let goes = matches!(to, Turn::Stays | Turn::Unknown);
            let mut want = vec![Out::CopyKeeping("w1.".into()), Out::Activate(term())];
            if goes || !before_paste {
                want.push(Out::Paste);
            }
            if goes {
                want.extend([Out::Enter, Out::PutBack(None)]);
                assert_eq!(review(&handle), None, "{case}: delivered");
                assert_eq!(labels(&handle, &id), [tags::PROMPT], "{case}");
            } else if !before_paste {
                want.push(Out::PutBack(None));
                assert_eq!(review(&handle), None, "{case}: pasted, so closed");
                assert_eq!(
                    rig.outlet.board.held(),
                    None,
                    "{case}: what the clipboard held goes back as after a paste"
                );
                assert_eq!(last_notice(&rig), (Label::key(NOT_SENT), None), "{case}");
                assert_eq!(labels(&handle, &id), [tags::PROMPT], "{case}: pasted");
            } else {
                assert_eq!(
                    state(&handle),
                    Some(ReviewState::Failed(ReviewFailure::NotInFront)),
                    "{case}"
                );
                assert_eq!(last_notice(&rig), copied_because(NOT_PASTED_APP), "{case}");
                assert_eq!(
                    rig.outlet.board.held(),
                    Some((PasteboardContent::Text("w1.".into()), false)),
                    "{case}: the text stays as a plain copy"
                );
                assert!(labels(&handle, &id).is_empty(), "{case}: no prompt");
            }
            assert_eq!(calls, want, "{case}");
            handle.shutdown();
        }
    }
}

#[test]
fn a_paste_asked_for_by_hand_goes_to_whatever_app_is_in_front() {
    let (rig, handle) = started("front-by-hand", AfterStop::Paste);
    *lock(&rig.outlet.can_paste) = false;
    let id = rig.dictate(&handle, &one(1));
    wait_state(&handle, &id, State::Done);
    *lock(&rig.outlet.can_paste) = true;
    handle.paste(&id).unwrap();
    *lock(&rig.outlet.frontmost) = Some(AppId::bundle("com.apple.Safari"));
    rig.clock.advance(PASTE_DELAY_MS);
    handle.apply_settings(with(AfterStop::Paste)).unwrap();
    assert!(rig.outlet.calls().ends_with(&[Out::Paste]));
    handle.shutdown();
}

/// `with(after)` and a model that `Rig::install` does not install.
fn without_model(after: AfterStop) -> DictationSettings {
    DictationSettings {
        after_stop: after.as_config().into(),
        ..turbo()
    }
}

/// Puts the model of `without_model` on the disk and has the service look.
fn model_arrives(rig: &Rig, handle: &DictationHandle, after: AfterStop) {
    let settings = without_model(after);
    install(&rig.models(), settings.model());
    handle.apply_settings(settings).unwrap();
}

#[test]
fn after_a_restart_only_a_text_that_was_to_be_reviewed_is_saved_and_not_handed_on() {
    for (name, set, ending, panel, saved) in [
        ("set", AfterStop::Review, Ending::AsSet, true, true),
        ("own", AfterStop::Paste, Ending::Review, true, true),
        ("send", AfterStop::PasteAndSend, Ending::Review, true, true),
        ("other", AfterStop::Review, Ending::Paste, true, false),
        ("paste", AfterStop::Paste, Ending::AsSet, true, false),
        ("no-panel", AfterStop::Review, Ending::AsSet, false, false),
    ] {
        let (rig, handle) = started(&format!("review-restart-{name}"), set);
        *lock(&rig.outlet.no_panel) = !panel;
        handle.apply_settings(without_model(set)).unwrap();
        let id = handle.start_recording().unwrap();
        rig.record(&id, &one(1), 6 * S);
        handle.stop_to(ending, false).unwrap();
        assert_eq!(review(&handle).is_some(), saved, "{name}: before");
        handle.shutdown();

        let handle = rig.start_with(without_model(set));
        assert_eq!(review(&handle), None, "{name}: the restart ends it");
        model_arrives(&rig, &handle, set);
        assert_eq!(wait_state(&handle, &id, State::Done).text, "w1.", "{name}");
        if saved {
            assert_eq!(rig.glances.notices(), [SAVED], "{name}");
            rig.clock.advance(PASTE_DELAY_MS);
            handle.apply_settings(without_model(set)).unwrap();
            assert_eq!(rig.outlet.calls(), [], "{name}");
            assert_eq!(review(&handle), None, "{name}");
            handle.copy(&id).unwrap();
            assert_eq!(rig.outlet.calls(), [Out::Copy("w1.".into())], "{name}");
        } else {
            assert_eq!(
                rig.outlet.calls(),
                [Out::CopyKeeping("w1.".into())],
                "{name}"
            );
        }
        handle.shutdown();
    }
}

#[test]
fn a_text_whose_review_gave_way_to_a_newer_one_is_saved_and_not_handed_on() {
    let (rig, handle) = started("review-replaced", AfterStop::Review);
    handle
        .apply_settings(without_model(AfterStop::Review))
        .unwrap();
    let older = rig.dictate(&handle, &one(1));
    rig.clock.advance(1_000);
    let newer = rig.dictate(&handle, &one(2));
    model_arrives(&rig, &handle, AfterStop::Review);
    wait_state(&handle, &older, State::Done);
    wait_state(&handle, &newer, State::Done);
    assert_eq!(review(&handle).map(|r| r.id), Some(newer));
    assert_eq!(rig.glances.notices(), [SAVED], "the older one only");
    assert_eq!(rig.outlet.calls(), []);
    handle.shutdown();
}

#[test]
fn a_text_whose_review_is_open_is_not_handed_on_when_no_panel_is_offered_any_more() {
    let (rig, handle) = started("review-panel-lost", AfterStop::Review);
    let id = rig.hold_decode(&handle, 1);
    *lock(&rig.outlet.no_panel) = true;
    rig.release_decode();
    wait_state(&handle, &id, State::Done);
    rig.clock.advance(PASTE_DELAY_MS);
    handle
        .apply_settings(without_model(AfterStop::Review))
        .unwrap();
    assert_eq!(review(&handle).map(|r| r.id), Some(id));
    assert_eq!(rig.outlet.calls(), []);
    assert!(rig.glances.notices().is_empty());
    handle.shutdown();
}

#[test]
fn a_failed_dictation_that_was_to_be_reviewed_is_saved_once_retried() {
    let (rig, handle) = started("review-retried", AfterStop::Review);
    *lock(&rig.engines.fail) = Some(1);
    let id = rig.dictate(&handle, &one(1));
    wait_state(&handle, &id, State::Failed);
    assert_eq!(review(&handle), None, "the failure ended it");
    *lock(&rig.engines.fail) = None;
    handle.retry(&id, false).unwrap();
    wait_state(&handle, &id, State::Done);
    assert_eq!(rig.glances.notices(), [FAILED, SAVED]);
    assert_eq!(rig.outlet.calls(), []);
    handle.shutdown();
}

#[test]
fn a_close_before_the_text_that_cannot_be_written_ends_the_review_and_says_so_once() {
    for (restart, set) in [
        (false, AfterStop::Review),
        (false, AfterStop::Paste),
        (true, AfterStop::Review),
    ] {
        let name = format!("review-close-unsaved-{restart}-{}", set.as_config());
        let (rig, mut handle) = started(&name, set);
        handle.apply_settings(without_model(set)).unwrap();
        let id = handle.start_recording().unwrap();
        rig.record(&id, &one(1), one(1).len());
        handle.stop_to(Ending::Review, false).unwrap();
        let file = unwritable(&rig, &id);
        let failed = handle.review_close(&id, None);
        assert!(
            matches!(&failed, Err(Error::Failed(why)) if why.contains(&id)),
            "{name}: {failed:?}"
        );
        assert_eq!(review(&handle), None, "{name}: closed all the same");
        assert_eq!(find(&handle, &id).quiet, Some(Quiet::ReviewClosed));
        assert_eq!(
            handle.review_close(&id, None),
            Err(Error::NoReview(id.clone())),
            "{name}: nothing left to close"
        );
        assert_eq!(rig.glances.notices(), [SAVE_FAILED], "{name}: once");

        if restart {
            handle.shutdown();
        }
        fs::remove_dir_all(&file).unwrap();
        if restart {
            // The file as it was before the close.
            let mut d = in_state(State::Pending);
            d.id = id.clone();
            d.app = Some(term());
            d.duration_ms = 1_000;
            d.stopped_by = Some(StopWith::default().pinned(AfterStop::Review));
            rig.store().save(&d).unwrap();
            handle = rig.start_with(without_model(set));
        }
        model_arrives(&rig, &handle, set);
        wait_state(&handle, &id, State::Done);
        rig.clock.advance(PASTE_DELAY_MS);
        handle.apply_settings(without_model(set)).unwrap();
        assert_eq!(rig.outlet.calls(), [], "{name}: not handed on");
        let mut said = vec![SAVE_FAILED];
        said.extend(restart.then_some(SAVED));
        assert_eq!(rig.glances.notices(), said, "{name}");
        let saved = rig.store().load(&id).unwrap().unwrap();
        assert_eq!(saved.text, "w1.", "{name}: it stays in the list");
        assert_eq!(saved.quiet, (!restart).then_some(Quiet::ReviewClosed));
        handle.shutdown();
    }
}

#[test]
fn a_dictation_ends_as_set_at_its_stop_whatever_is_chosen_before_its_text_is_ready() {
    use AfterStop::{Paste, PasteAndSend, Review};
    for (set, later) in [
        (Review, Paste),
        (Review, PasteAndSend),
        (Paste, Review),
        (Paste, PasteAndSend),
        (PasteAndSend, Paste),
        (PasteAndSend, Review),
    ] {
        for restart in [false, true] {
            let name = format!(
                "ending-at-stop-{}-{}-{restart}",
                set.as_config(),
                later.as_config()
            );
            let (rig, mut handle) = started(&name, set);
            handle.apply_settings(without_model(set)).unwrap();
            let id = rig.dictate(&handle, &one(1));
            rig.clock.advance(1_000);
            if restart {
                handle.shutdown();
                handle = rig.start_with(without_model(later));
            } else {
                handle.apply_settings(without_model(later)).unwrap();
                handle.start_recording().unwrap();
            }
            model_arrives(&rig, &handle, later);
            wait_state(&handle, &id, State::Done);
            for ms in [PASTE_DELAY_MS, SEND_DELAY_MS] {
                rig.clock.advance(ms);
                handle.apply_settings(without_model(later)).unwrap();
            }
            let mut want = vec![Out::CopyKeeping("w1.".into()), Out::Paste];
            match set {
                Paste => {}
                PasteAndSend => want.push(Out::Enter),
                Review => want.clear(),
            }
            assert_eq!(rig.outlet.calls(), want, "{name}");
            let saved = rig.glances.notices().contains(&SAVED);
            assert_eq!(saved, set == Review, "{name}: says it is only saved");
            handle.shutdown();
        }
    }
}

#[test]
fn a_dictation_started_in_toolcrab_whose_review_is_gone_leaves_the_clipboard_alone() {
    for gone in ["newer", "restart", "retry"] {
        for after in [AfterStop::Paste, AfterStop::PasteAndSend] {
            let name = format!("review-home-{gone}-{}", after.as_config());
            let (rig, mut handle) = in_toolcrab(&name, after);
            let id = if gone == "retry" {
                *lock(&rig.engines.fail) = Some(1);
                let id = rig.dictate(&handle, &one(1));
                wait_state(&handle, &id, State::Failed);
                *lock(&rig.engines.fail) = None;
                handle.retry(&id, false).unwrap();
                id
            } else {
                handle.apply_settings(without_model(after)).unwrap();
                let id = rig.dictate(&handle, &one(1));
                assert!(review(&handle).is_some(), "{name}: opened at the stop");
                rig.clock.advance(1_000);
                if gone == "restart" {
                    handle.shutdown();
                    handle = rig.start_with(without_model(after));
                } else {
                    handle.start_recording().unwrap();
                }
                model_arrives(&rig, &handle, after);
                id
            };
            assert_eq!(wait_state(&handle, &id, State::Done).text, "w1.", "{name}");
            assert_eq!(review(&handle), None, "{name}");
            assert_eq!(rig.outlet.calls(), [], "{name}");
            assert_eq!(rig.glances.notices().last(), Some(&SAVED), "{name}");
            handle.shutdown();
        }
    }
}

#[test]
fn a_waiting_dictation_from_a_file_without_its_ending_ends_as_the_setting_says_now() {
    for stopped_by in [None, Some(StopWith::default())] {
        for set in AfterStop::ALL {
            let name = format!("ending-old-{}-{}", stopped_by.is_some(), set.as_config());
            let rig = rig(&name);
            rig.install();
            *lock(&rig.outlet.frontmost) = Some(term());
            *lock(&rig.outlet.can_paste) = true;
            let store = rig.store();
            let id = "20261120T000000-0001";
            let mut d = saved(&store, id, State::Pending, Some(&one(1)));
            d.app = Some(term());
            d.stopped_by = stopped_by.clone();
            store.save(&d).unwrap();
            let file = store.session_dir(id).unwrap().join("dictation.json");
            assert_eq!(
                fs::read_to_string(file).unwrap().contains("stopped_by"),
                stopped_by.is_some()
            );
            let handle = rig.start_with(with(set));
            wait_state(&handle, id, State::Done);
            for ms in [PASTE_DELAY_MS, SEND_DELAY_MS] {
                rig.clock.advance(ms);
                handle.apply_settings(with(set)).unwrap();
            }
            let mut want = vec![Out::CopyKeeping("w1.".into()), Out::Paste];
            match set {
                AfterStop::Paste => {}
                AfterStop::PasteAndSend => want.push(Out::Enter),
                AfterStop::Review => want.clear(),
            }
            assert_eq!(rig.outlet.calls(), want, "{name}");
            handle.shutdown();
        }
    }
}
