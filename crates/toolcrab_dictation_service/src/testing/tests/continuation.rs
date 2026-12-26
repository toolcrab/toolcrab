//! "Continue recording" from review: more words recorded into the same dictation, appended to
//! its audio and chunks and put into its text at the caret; cancel, empty results, refusals.

use super::*;
use crate::actions::CLEAN_UP;
use crate::dictation::Continuation;
use crate::rewrite::fake::{Answer, Step};

/// One 6 s piece (`one`), in samples.
const ONE: usize = 6 * S;

fn term() -> AppId {
    AppId::bundle("com.apple.Terminal")
}

fn with(after: AfterStop, chain: &[&str]) -> DictationSettings {
    DictationSettings {
        after_stop: after.as_config().into(),
        auto_actions: chain.iter().map(|id| id.to_string()).collect(),
        ..settings()
    }
}

/// A rig with the terminal in front and pasting allowed, started with `settings`, and a
/// dictation of piece 1 in review, done ("w1.").
fn reviewed(name: &str, settings: DictationSettings) -> (Rig, DictationHandle, String) {
    let rig = rig(name);
    rig.install();
    *lock(&rig.outlet.frontmost) = Some(term());
    *lock(&rig.outlet.can_paste) = true;
    let handle = rig.start_with(settings);
    let id = rig.dictate(&handle, &one(1));
    wait_state(&handle, &id, State::Done);
    assert_eq!(review_state(&handle), Some(ReviewState::Open));
    (rig, handle, id)
}

fn review_state(handle: &DictationHandle) -> Option<ReviewState> {
    handle.snapshot().review.map(|r| r.state)
}

/// Records `samples` into the continuation of `id`, whose file held `before` samples, stops
/// it and waits until it is merged and the review open again.
fn go_on(rig: &Rig, handle: &DictationHandle, id: &str, before: usize, samples: &[f32]) {
    rig.record(id, samples, before + samples.len());
    assert_eq!(handle.stop(), Ok(id.to_string()));
    assert_eq!(review_state(handle), Some(ReviewState::Continuing));
    wait_for("the merge", || {
        review_state(handle) == Some(ReviewState::Open)
    });
    assert_eq!(find(handle, id).state, State::Done);
}

fn samples_of(rig: &Rig, id: &str) -> u32 {
    wav::sample_count(&rig.store().audio_path(id).unwrap()).unwrap()
}

#[test]
fn continued_words_go_in_at_the_caret_of_the_field_and_undo_takes_them_out() {
    let (rig, handle, id) = reviewed("continue-flow", with(AfterStop::Review, &[]));
    handle
        .review_continue(&id, Some(" w1. tail "), Some(4))
        .unwrap();
    let snapshot = handle.snapshot();
    assert_eq!(snapshot.recording.as_deref(), Some(id.as_str()));
    assert_eq!(
        snapshot.review.as_ref().map(|r| (&r.id, &r.state)),
        Some((&id, &ReviewState::Continuing)),
        "the review stays, recording"
    );
    let d = find(&handle, &id);
    assert_eq!((d.state, d.text.as_str()), (State::Recording, "w1. tail"));
    assert_eq!(
        d.continued,
        Some(Continuation {
            from: ONE as u32,
            text: "w1. tail".into(),
            at: 3,
        }),
        "the caret moved into the trimmed text"
    );
    for refused in [
        handle.review_copy(&id, None),
        handle.review_close(&id, None),
        handle.review_paste(&id, None, false),
    ] {
        assert_eq!(refused, Err(Error::Continuing));
    }
    assert_eq!(handle.review_hold(&id), Err(Error::Continuing));
    assert!(handle.undo(&id).is_err());
    assert!(handle.edit(&id, "Typed.").is_err());

    go_on(&rig, &handle, &id, ONE, &one(2));
    let d = find(&handle, &id);
    assert_eq!(d.text, "w1. w2 tail", "before a lower-case word: no period");
    assert_eq!(
        texts(&d),
        ["w1.", "w2."],
        "one dictation, its chunks appended"
    );
    assert!(d.chunks[1].start >= ONE as u32);
    assert_eq!(d.duration_ms, 12_000);
    assert_eq!(samples_of(&rig, &id), 2 * ONE as u32);
    assert_eq!(handle.snapshot().dictations.len(), 1);
    assert!(rig.outlet.calls().is_empty(), "nothing pasted or copied");
    assert!(rig.glances.notices().is_empty());

    handle.undo(&id).unwrap();
    assert_eq!(
        find(&handle, &id).text,
        "w1. tail",
        "the text before the words"
    );
    handle.review_copy(&id, None).unwrap();
    assert_eq!(rig.outlet.calls(), [Out::Copy("w1. tail".into())]);
    handle.shutdown();
}

#[test]
fn the_merged_dictation_reads_back_whole_after_a_restart() {
    let (rig, handle, id) = reviewed("continue-restart", with(AfterStop::Review, &[]));
    handle.review_continue(&id, None, Some(0)).unwrap();
    go_on(&rig, &handle, &id, ONE, &one(2));
    let merged = find(&handle, &id);
    assert_eq!(merged.text, "w2 w1.");
    handle.shutdown();

    let handle = rig.start_with(with(AfterStop::Review, &[]));
    let back = find(&handle, &id);
    assert_eq!(back, merged, "as it was");
    assert_eq!(back.continued, None);
    let last = back.chunks.last().unwrap();
    assert_eq!(
        (last.end <= samples_of(&rig, &id), back.consumed),
        (true, 2 * ONE as u32),
        "the chunks lie inside the audio"
    );
    assert_eq!(
        back.duration_ms,
        u64::from(samples_of(&rig, &id)) * 1000 / 16_000
    );
    let playing = handle.play(&id, Some(11_000)).unwrap();
    assert_eq!(playing.duration_ms, 12_000, "the new part plays too");
    handle.shutdown();
}

#[test]
fn a_cancel_drops_only_the_new_part_and_the_review_goes_on() {
    let (rig, handle, id) = reviewed("continue-cancel", with(AfterStop::Review, &[]));
    let before = find(&handle, &id);
    handle.review_continue(&id, None, None).unwrap();
    assert!(rig.arbiter.recording(), "a continuation is a recording");
    rig.record(&id, &one(2), 2 * ONE);
    handle.discard().unwrap();
    assert!(!rig.arbiter.recording());
    assert_eq!(handle.snapshot().recording, None);
    assert_eq!(review_state(&handle), Some(ReviewState::Open));
    assert_eq!(
        find(&handle, &id),
        before,
        "the text, chunks and audio length as before"
    );
    assert_eq!(samples_of(&rig, &id), ONE as u32, "the new audio cut off");
    assert_eq!(rig.store().load(&id).unwrap().unwrap(), before);

    handle.review_continue(&id, None, None).unwrap();
    go_on(&rig, &handle, &id, ONE, &one(3));
    assert_eq!(
        find(&handle, &id).text,
        "w1. w3.",
        "it goes on after a cancel"
    );
    assert_eq!(samples_of(&rig, &id), 2 * ONE as u32);
    handle.shutdown();
}

#[test]
fn a_delete_during_a_continuation_removes_the_whole_dictation() {
    let (rig, handle, id) = reviewed("continue-delete", with(AfterStop::Review, &[]));
    handle.review_continue(&id, None, None).unwrap();
    handle.delete(&id).unwrap();
    let snapshot = handle.snapshot();
    assert!(snapshot.dictations.is_empty() && snapshot.recording.is_none());
    assert_eq!(snapshot.review, None);
    assert!(!rig.store().session_dir(&id).unwrap().exists());
    handle.shutdown();
}

#[test]
fn nothing_heard_leaves_the_text_and_the_undo_as_they_were() {
    let (rig, handle, id) = reviewed("continue-empty", with(AfterStop::Review, &[]));
    handle.review_continue(&id, Some("Mine."), None).unwrap();
    go_on(&rig, &handle, &id, ONE, &audio(&[(2_000, None)]));
    let d = find(&handle, &id);
    assert_eq!(d.text, "Mine.", "the edit saved at the start stays");
    assert!(d.versions.is_empty(), "nothing to undo");
    assert!(
        rig.glances.notices().is_empty(),
        "no empty notice: the review goes on"
    );

    handle.review_continue(&id, Some("   "), None).unwrap();
    assert_eq!(
        find(&handle, &id).text,
        "Mine.",
        "an emptied field is no edit"
    );
    go_on(&rig, &handle, &id, ONE + 2 * S, &one(2));
    let d = find(&handle, &id);
    assert_eq!(d.text, "w2.", "the words alone in the emptied field");
    handle.undo(&id).unwrap();
    assert_eq!(find(&handle, &id).text, "Mine.");
    handle.shutdown();
}

#[test]
fn a_caret_off_a_char_or_past_the_end_puts_the_words_at_the_end_twice_in_a_row() {
    let (rig, handle, id) = reviewed("continue-caret", with(AfterStop::Review, &[]));
    handle
        .review_continue(&id, Some("Привіт w1."), Some(1))
        .unwrap();
    go_on(&rig, &handle, &id, ONE, &one(2));
    assert_eq!(find(&handle, &id).text, "Привіт w1. w2.");
    handle.review_continue(&id, None, Some(usize::MAX)).unwrap();
    go_on(&rig, &handle, &id, 2 * ONE, &one(3));
    handle.review_continue(&id, None, Some(12)).unwrap();
    go_on(&rig, &handle, &id, 3 * ONE, &one(4));
    let d = find(&handle, &id);
    assert_eq!(d.text, "Привіт w4 w1. w2. w3.");
    assert_eq!(texts(&d), ["w1.", "w2.", "w3.", "w4."]);
    assert_eq!(samples_of(&rig, &id), 4 * ONE as u32);
    for back in ["Привіт w1. w2. w3.", "Привіт w1. w2.", "Привіт w1."] {
        handle.undo(&id).unwrap();
        assert_eq!(find(&handle, &id).text, back);
    }
    handle.shutdown();
}

#[test]
fn the_hotkey_stops_it_and_voice_commands_and_replacements_act_on_the_new_words() {
    let (rig, handle, id) = reviewed("continue-voice", with(AfterStop::Review, &[]));
    rig.say(&[(3, " New paragraph!")]);
    handle.replacement_add("w4", "four").unwrap();
    handle.review_continue(&id, None, None).unwrap();
    let speech = pieces(&[2, 3, 4]);
    rig.record(&id, &speech, ONE + speech.len());
    assert_eq!(handle.toggle(), Ok(Toggled::Stopped(id.clone())));
    wait_for("the merge", || {
        review_state(&handle) == Some(ReviewState::Open)
    });
    assert_eq!(find(&handle, &id).text, "w1. w2.\n\nfour.");
    assert!(rig.outlet.calls().is_empty());
    handle.shutdown();
}

#[test]
fn no_automatic_action_runs_on_a_continuation_but_it_follows_an_action() {
    let rig = rig("continue-after-action");
    rig.install();
    *lock(&rig.outlet.frontmost) = Some(term());
    *lock(&rig.rewrite.state) = RewriterState::Ready;
    lock(&rig.rewrite.answers).push_back(Answer::text("Clean w1."));
    let settings = with(AfterStop::Review, &[CLEAN_UP]);
    let handle = rig.start_with(settings);
    let id = rig.dictate(&handle, &one(1));
    wait_for("the action", || find(&handle, &id).text == "Clean w1.");
    wait_for("the action to end", || handle.snapshot().action.is_none());
    handle.review_continue(&id, None, None).unwrap();
    go_on(&rig, &handle, &id, ONE, &one(2));
    assert_eq!(find(&handle, &id).text, "Clean w1. w2.");
    assert_eq!(lock(&rig.rewrite.calls).len(), 1, "only the first time");
    assert_eq!(handle.snapshot().action, None);
    handle.undo(&id).unwrap();
    assert_eq!(find(&handle, &id).text, "Clean w1.");
    handle.undo(&id).unwrap();
    assert_eq!(find(&handle, &id).text, "w1.");
    handle.shutdown();
}

/// Asserts that `refused` is what a continuation of `id` meets, and that it changed nothing.
fn refused(handle: &DictationHandle, id: &str, text: Option<&str>, want: Error) {
    let (before, review) = (find(handle, id), handle.snapshot().review);
    assert_eq!(handle.review_continue(id, text, None), Err(want.clone()));
    assert_eq!(find(handle, id), before, "{want:?}");
    assert_eq!(handle.snapshot().review, review, "{want:?}");
}

#[test]
fn a_continuation_is_refused_where_it_cannot_go_on_and_changes_nothing() {
    let (rig, handle, id) = reviewed("continue-refused", with(AfterStop::Review, &[]));
    assert_eq!(
        handle.review_continue("20261125T000000-0000", None, None),
        Err(Error::NoReview("20261125T000000-0000".into()))
    );
    handle.review_continue(&id, None, None).unwrap();
    assert_eq!(
        handle.review_continue(&id, None, None),
        Err(Refusal::AlreadyRecording.into()),
        "it records already"
    );
    handle.discard().unwrap();

    rig.mic.no_device.store(true, Ordering::SeqCst);
    refused(
        &handle,
        &id,
        Some("Not saved."),
        Error::Mic(MicProblem::NoDevice),
    );
    rig.mic.no_device.store(false, Ordering::SeqCst);

    *lock(&rig.outlet.stuck) = true;
    handle.review_paste(&id, None, false).unwrap();
    refused(&handle, &id, None, Error::Pasting);
    handle.review_close(&id, None).unwrap();
    // Closed, it opens its review again, into the terminal that still runs.
    handle.review_continue(&id, None, None).unwrap();
    let review = handle.snapshot().review.unwrap();
    assert_eq!(
        (
            review.id.as_str(),
            review.app,
            review.can_paste,
            review.state
        ),
        (id.as_str(), Some(term()), true, ReviewState::Continuing)
    );
    handle.discard().unwrap();
    assert_eq!(review_state(&handle), Some(ReviewState::Open));
    handle.review_close(&id, None).unwrap();

    // Still being transcribed.
    *lock(&rig.engines.hold) = Some(2);
    let next = handle.start_recording().unwrap();
    rig.record(&next, &one(2), ONE);
    handle.stop().unwrap();
    wait_for("the decode", || rig.engines.held.load(Ordering::SeqCst) > 0);
    let state = find(&handle, &next).state;
    refused(
        &handle,
        &next,
        None,
        Refusal::Wrong {
            action: Action::Continue,
            state,
        }
        .into(),
    );
    *lock(&rig.engines.hold) = None;
    wait_state(&handle, &next, State::Done);
    refused(&handle, &id, None, Error::NoReview(id.clone()));

    // Its audio is gone.
    fs::remove_file(rig.store().audio_path(&next).unwrap()).unwrap();
    let Err(Error::Failed(why)) = handle.review_continue(&next, None, None) else {
        panic!("a continuation without its audio");
    };
    assert!(why.contains("cannot be read"), "{why}");
    assert_eq!(review_state(&handle), Some(ReviewState::Open));
    assert_eq!(find(&handle, &next).state, State::Done);
    handle.shutdown();
}

#[test]
fn a_running_action_or_a_send_countdown_refuses_a_continuation() {
    let rig = rig("continue-busy");
    rig.install();
    *lock(&rig.outlet.frontmost) = Some(term());
    *lock(&rig.outlet.can_paste) = true;
    *lock(&rig.rewrite.state) = RewriterState::Ready;
    lock(&rig.rewrite.answers).push_back(Answer {
        steps: vec![Step::Until(60_000)],
        end: Ok("Slow.".into()),
    });
    lock(&rig.rewrite.answers).push_back(Answer::text("Sent soon."));
    let settings = DictationSettings {
        send_preview: true,
        ..with(AfterStop::PasteAndSend, &[CLEAN_UP])
    };
    let handle = rig.start_with(settings.clone());
    let id = rig.dictate(&handle, &one(1));
    wait_for("the action", || handle.snapshot().action.is_some());
    refused(&handle, &id, None, Error::ActionRunning);
    handle.action_cancel().unwrap();
    wait_for("the cancel", || handle.snapshot().action.is_none());

    let sent = rig.dictate(&handle, &one(2));
    wait_for("the preview", || {
        matches!(review_state(&handle), Some(ReviewState::Sending { .. }))
    });
    refused(&handle, &sent, None, Error::Sending);
    assert_eq!(handle.review_hold(&sent), Ok(true));
    handle.review_continue(&sent, None, None).unwrap();
    assert_eq!(review_state(&handle), Some(ReviewState::Continuing));
    handle.shutdown();
}

/// Toolcrab in front, as it is when the user clicks into the review field.
fn toolcrab_in_front(rig: &Rig) {
    *lock(&rig.outlet.frontmost) = Some(AppId::bundle("dev.toolcrab"));
    *lock(&rig.outlet.toolcrab_active) = true;
}

#[test]
fn a_continuation_from_toolcrab_keeps_the_paste_target_of_the_first_start() {
    let (rig, handle, id) = reviewed("continue-target", with(AfterStop::Review, &[]));
    toolcrab_in_front(&rig);
    handle.review_continue(&id, None, None).unwrap();
    assert!(
        !handle.snapshot().recording_in_toolcrab,
        "there is still an app to paste into"
    );
    go_on(&rig, &handle, &id, ONE, &one(2));
    let review = handle.snapshot().review.unwrap();
    assert_eq!(
        (review.app, review.can_paste),
        (Some(term()), true),
        "the review still pastes into the terminal"
    );
    assert_eq!(find(&handle, &id).app, Some(term()));
    handle.shutdown();
}

#[test]
fn a_continuation_of_a_dictation_started_in_toolcrab_still_has_no_paste_target() {
    let rig = rig("continue-home");
    rig.install();
    toolcrab_in_front(&rig);
    *lock(&rig.outlet.can_paste) = true;
    let handle = rig.start_with(with(AfterStop::Paste, &[]));
    let id = rig.dictate(&handle, &one(1));
    wait_state(&handle, &id, State::Done);
    handle.review_continue(&id, None, None).unwrap();
    assert!(handle.snapshot().recording_in_toolcrab);
    go_on(&rig, &handle, &id, ONE, &one(2));
    let review = handle.snapshot().review.unwrap();
    assert_eq!((review.app, review.can_paste), (None, false));
    assert_eq!(find(&handle, &id).app, None);
    assert!(rig.outlet.calls().is_empty(), "nothing delivered");
    handle.shutdown();
}

/// A dictation of piece 1 started with `front` in front, stopped quietly (Escape) and done,
/// then continued from the list with Toolcrab's window in front and the terminal quit or not
/// (`gone`); the id once the continuation is merged and its review open.
fn continued_from_list(
    rig: &Rig,
    handle: &DictationHandle,
    front: Option<AppId>,
    gone: bool,
) -> String {
    *lock(&rig.outlet.frontmost) = front;
    let id = handle.start_recording().unwrap();
    rig.record(&id, &one(1), ONE);
    handle.stop_quietly().unwrap();
    wait_state(handle, &id, State::Done);
    assert_eq!(handle.snapshot().review, None);
    toolcrab_in_front(rig);
    *lock(&rig.outlet.gone) = gone;
    handle.review_continue(&id, None, None).unwrap();
    go_on(rig, handle, &id, ONE, &one(2));
    id
}

fn from_list(name: &str) -> (Rig, DictationHandle) {
    let rig = rig(name);
    rig.install();
    *lock(&rig.outlet.can_paste) = true;
    let handle = rig.start_with(with(AfterStop::Paste, &[]));
    (rig, handle)
}

fn target(handle: &DictationHandle) -> (Option<AppId>, bool) {
    let review = handle.snapshot().review.expect("a review");
    (review.app, review.can_paste)
}

#[test]
fn a_dictation_continued_from_the_list_pastes_into_its_app_while_it_runs() {
    let (rig, handle) = from_list("continue-list");
    let id = continued_from_list(&rig, &handle, Some(term()), false);
    assert_eq!(target(&handle), (Some(term()), true), "as if never closed");
    assert!(rig.outlet.calls().is_empty(), "nothing pasted by itself");
    handle.review_paste(&id, None, false).unwrap();
    assert_eq!(
        rig.outlet.calls(),
        [Out::CopyKeeping("w1. w2.".into()), Out::Activate(term())]
    );
    for _ in 0..2 {
        rig.clock.advance(PASTE_DELAY_MS);
        handle.apply_settings(with(AfterStop::Paste, &[])).unwrap();
    }
    assert_eq!(rig.outlet.calls()[2..], [Out::Paste], "into the terminal");
    assert_eq!(handle.snapshot().review, None);
    handle.shutdown();
}

#[test]
fn a_dictation_continued_from_the_list_only_copies_once_its_app_quit() {
    let (rig, handle) = from_list("continue-list-gone");
    let id = continued_from_list(&rig, &handle, Some(term()), true);
    assert_eq!(target(&handle), (None, false));
    assert_eq!(
        find(&handle, &id).app,
        Some(term()),
        "its origin stays recorded"
    );
    handle.review_paste(&id, None, false).unwrap();
    assert_eq!(
        rig.outlet.calls(),
        [Out::Copy("w1. w2.".into())],
        "copy only"
    );
    assert_eq!(handle.snapshot().review, None);
    handle.shutdown();
}

#[test]
fn a_dictation_with_no_app_known_continued_from_the_list_only_copies() {
    let (rig, handle) = from_list("continue-list-unknown");
    continued_from_list(&rig, &handle, None, false);
    assert_eq!(target(&handle), (None, false));
    handle.shutdown();
}

#[test]
fn a_delivered_dictation_continued_from_the_list_keeps_its_app_too() {
    let rig = rig("continue-done");
    rig.install();
    *lock(&rig.outlet.frontmost) = Some(term());
    *lock(&rig.outlet.can_paste) = true;
    let handle = rig.start_with(with(AfterStop::Paste, &[]));
    let id = rig.dictate(&handle, &one(1));
    wait_state(&handle, &id, State::Done);
    assert_eq!(handle.snapshot().review, None, "pasted, no review");
    let delivered = rig.outlet.calls();
    toolcrab_in_front(&rig);
    handle.review_continue(&id, None, None).unwrap();
    assert!(
        !handle.snapshot().recording_in_toolcrab,
        "there is an app to paste into"
    );
    go_on(&rig, &handle, &id, ONE, &one(2));
    assert_eq!(target(&handle), (Some(term()), true));
    assert_eq!(find(&handle, &id).text, "w1. w2.", "at the end");
    assert_eq!(rig.outlet.calls(), delivered, "nothing pasted by itself");
    handle.shutdown();
}

#[test]
fn without_the_panel_a_continuation_begun_while_its_app_was_away_is_still_sent_there() {
    let rig = rig("continue-list-app-back");
    rig.install();
    *lock(&rig.outlet.no_panel) = true;
    *lock(&rig.outlet.can_paste) = true;
    *lock(&rig.outlet.frontmost) = Some(term());
    let settings = with(AfterStop::PasteAndSend, &[]);
    let handle = rig.start_with(settings.clone());
    let id = handle.start_recording().unwrap();
    rig.record(&id, &one(1), ONE);
    handle.stop_quietly().unwrap();
    wait_state(&handle, &id, State::Done);
    *lock(&rig.outlet.gone) = true;
    handle.review_continue(&id, None, None).unwrap();
    *lock(&rig.outlet.gone) = false;
    rig.record(&id, &one(2), 2 * ONE);
    handle.stop().unwrap();
    wait_state(&handle, &id, State::Done);
    for ms in [PASTE_DELAY_MS, crate::review::SEND_DELAY_MS] {
        rig.clock.advance(ms);
        handle.apply_settings(settings.clone()).unwrap();
    }
    assert_eq!(
        rig.outlet.calls(),
        [Out::CopyKeeping("w1. w2.".into()), Out::Paste, Out::Enter]
    );
    handle.shutdown();
}

#[test]
fn words_merged_with_no_review_open_say_saved_and_nothing_goes_out() {
    let settings = |model: &str| DictationSettings {
        model: model.into(),
        ..with(AfterStop::Review, &[])
    };
    for (gone, quiet) in [
        ("open", false),
        ("restart", false),
        ("newer", false),
        ("retry", false),
        ("restart", true),
        ("interrupted", false),
    ] {
        let name = format!("merged-{gone}-{quiet}");
        let small = with(AfterStop::Review, &[]);
        let (rig, mut handle, id) = reviewed(&name, small.clone());
        if gone == "retry" {
            *lock(&rig.engines.fail) = Some(2);
        } else {
            handle.apply_settings(settings(TURBO)).unwrap();
        }
        handle.review_continue(&id, None, None).unwrap();
        rig.record(&id, &one(2), 2 * ONE);
        if quiet {
            handle.stop_quietly().unwrap();
        } else {
            handle.stop().unwrap();
        }
        match gone {
            "restart" => {
                handle.shutdown();
                handle = rig.start_with(settings(TURBO));
            }
            // Recovered: like any text picked up from an earlier run, it comes in silence.
            "interrupted" => {
                handle.shutdown();
                let mut d = rig.store().load(&id).unwrap().unwrap();
                (d.state, d.waiting) = (State::Transcribing, None);
                rig.store().save(&d).unwrap();
                handle = rig.start_with(settings(TURBO));
            }
            "newer" => {
                rig.clock.advance(1_000);
                handle.start_recording().unwrap();
            }
            "retry" => {
                wait_state(&handle, &id, State::Failed);
                *lock(&rig.engines.fail) = None;
                handle.retry(&id, false).unwrap();
            }
            _ => {}
        }
        install(&rig.models(), settings(TURBO).model());
        handle.apply_settings(settings(TURBO)).unwrap();
        let d = wait_state(&handle, &id, State::Done);
        assert_eq!(d.text, "w1. w2.", "{name}");
        let want: &[&str] = match (gone, quiet) {
            ("open" | "interrupted", _) | (_, true) => &[],
            ("retry", _) => &[FAILED, SAVED],
            _ => &[SAVED],
        };
        assert_eq!(rig.glances.notices(), want, "{name}");
        let open = (gone == "open").then_some(ReviewState::Open);
        assert_eq!(review_state(&handle), open, "{name}");
        assert_eq!(rig.outlet.calls(), [], "{name}");
        handle.shutdown();
    }
}

/// Piece 1 done and recovered in an earlier run, started again with `settings`; the id.
fn recovered(
    name: &str,
    settings: &DictationSettings,
    panel: bool,
) -> (Rig, DictationHandle, String) {
    let (rig, handle, id) = reviewed(name, with(AfterStop::Review, &[]));
    handle.shutdown();
    let mut d = rig.store().load(&id).unwrap().unwrap();
    d.recovered = true;
    rig.store().save(&d).unwrap();
    *lock(&rig.outlet.no_panel) = !panel;
    let handle = rig.start_with(settings.clone());
    (rig, handle, id)
}

#[test]
fn words_added_to_a_dictation_recovered_long_ago_say_saved_unless_interrupted_again() {
    let settings = DictationSettings {
        model: TURBO.into(),
        ..with(AfterStop::Review, &[])
    };
    for interrupted in [false, true] {
        let name = format!("recovered-continued-{interrupted}");
        let (rig, mut handle, id) = recovered(&name, &settings, true);
        handle.review_continue(&id, None, None).unwrap();
        rig.record(&id, &one(2), 2 * ONE);
        handle.stop().unwrap();
        if interrupted {
            handle.shutdown();
            let mut d = rig.store().load(&id).unwrap().unwrap();
            (d.state, d.waiting) = (State::Transcribing, None);
            rig.store().save(&d).unwrap();
            handle = rig.start_with(settings.clone());
        } else {
            rig.clock.advance(1_000);
            handle.start_recording().unwrap();
        }
        install(&rig.models(), settings.model());
        handle.apply_settings(settings.clone()).unwrap();
        let d = wait_state(&handle, &id, State::Done);
        assert_eq!((d.text.as_str(), d.recovered), ("w1. w2.", interrupted));
        let want: &[&str] = if interrupted { &[] } else { &[SAVED] };
        assert_eq!(rig.glances.notices(), want, "{name}");
        assert_eq!(rig.outlet.calls(), [], "{name}");
        handle.shutdown();
    }
}

#[test]
fn a_continuation_without_words_that_ends_with_no_review_open_says_nothing() {
    let settings = DictationSettings {
        model: TURBO.into(),
        ..with(AfterStop::Review, &[])
    };
    let (rig, handle, id) = reviewed("merged-no-words", with(AfterStop::Review, &[]));
    handle.apply_settings(settings.clone()).unwrap();
    handle.review_continue(&id, None, None).unwrap();
    rig.record(&id, &audio(&[(2_000, None)]), ONE + 2 * S);
    handle.stop().unwrap();
    rig.clock.advance(1_000);
    handle.start_recording().unwrap();
    install(&rig.models(), settings.model());
    handle.apply_settings(settings).unwrap();
    assert_eq!(wait_state(&handle, &id, State::Done).text, "w1.");
    assert_eq!(review_state(&handle), None);
    assert_eq!(rig.glances.notices(), [] as [&str; 0], "nothing was added");
    assert_eq!(rig.outlet.calls(), []);
    handle.shutdown();
}

#[test]
fn without_the_panel_words_added_to_a_recovered_dictation_go_out_as_their_stop_says() {
    let settings = with(AfterStop::PasteAndSend, &[]);
    for agent in [false, true] {
        let name = format!("recovered-no-panel-{agent}");
        let (rig, handle, id) = recovered(&name, &settings, false);
        handle.review_continue(&id, None, None).unwrap();
        rig.record(&id, &one(2), 2 * ONE);
        handle.stop_to(Ending::AsSet, agent).unwrap();
        wait_state(&handle, &id, State::Done);
        for ms in [PASTE_DELAY_MS, crate::review::SEND_DELAY_MS] {
            rig.clock.advance(ms);
            handle.apply_settings(settings.clone()).unwrap();
        }
        let mut want = vec![Out::CopyKeeping("w1. w2.".into()), Out::Paste];
        want.extend((!agent).then_some(Out::Enter));
        assert_eq!(rig.outlet.calls(), want, "{name}: an agent never sends");
        handle.shutdown();
    }
}

/// How a recording ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    User,
    Agent,
    DiskFull,
    MicFailed,
}

const ENDS: [End; 4] = [End::User, End::Agent, End::DiskFull, End::MicFailed];

/// Continues `id`, whose file holds piece 1, with 2 s of silence that end as `end` says, and
/// lets the time of a paste and its Enter pass.
fn go_on_without_words(rig: &Rig, handle: &DictationHandle, id: &str, end: End) {
    handle.review_continue(id, None, None).unwrap();
    rig.record(id, &audio(&[(2_000, None)]), ONE + 2 * S);
    match end {
        End::User => drop(handle.stop().unwrap()),
        End::Agent => drop(handle.stop_to(Ending::AsSet, true).unwrap()),
        End::DiskFull => handle.inject(RecEvent::DiskFull).unwrap(),
        End::MicFailed => handle.inject(RecEvent::Failed("unplugged".into())).unwrap(),
    }
    wait_state(handle, id, State::Done);
    pass_a_paste(rig, handle);
}

fn pass_a_paste(rig: &Rig, handle: &DictationHandle) {
    for ms in [PASTE_DELAY_MS, crate::review::SEND_DELAY_MS] {
        rig.clock.advance(ms);
        handle
            .apply_settings(with(AfterStop::PasteAndSend, &[]))
            .unwrap();
    }
}

#[test]
fn without_the_panel_a_recovered_dictation_continued_without_words_goes_nowhere() {
    let settings = with(AfterStop::PasteAndSend, &[]);
    // With no app known in front a delivery only copies.
    for front in [Some(term()), None] {
        for end in ENDS {
            let name = format!("recovered-no-words-{}-{end:?}", front.is_some());
            let (rig, handle, id) = recovered(&name, &settings, false);
            *lock(&rig.outlet.frontmost) = front.clone();
            go_on_without_words(&rig, &handle, &id, end);
            assert_eq!(rig.outlet.calls(), [], "{name}");
            assert_eq!(rig.glances.notices(), [] as [&str; 0], "{name}");
            let d = find(&handle, &id);
            assert_eq!((d.text.as_str(), d.versions.len()), ("w1.", 0), "{name}");
            assert_eq!(samples_of(&rig, &id) as usize, ONE + 2 * S, "{name}");
            handle.shutdown();
        }
    }
}

#[test]
fn without_the_panel_a_delivered_dictation_continued_without_words_is_not_handed_on_again() {
    for front in [Some(term()), None] {
        for end in ENDS {
            let name = format!("delivered-no-words-{}-{end:?}", front.is_some());
            let rig = rig(&name);
            rig.install();
            *lock(&rig.outlet.no_panel) = true;
            *lock(&rig.outlet.can_paste) = true;
            *lock(&rig.outlet.frontmost) = front.clone();
            let handle = rig.start_with(with(AfterStop::PasteAndSend, &[]));
            let id = rig.dictate(&handle, &one(1));
            wait_state(&handle, &id, State::Done);
            pass_a_paste(&rig, &handle);
            let delivered = match front {
                Some(_) => vec![Out::CopyKeeping("w1.".into()), Out::Paste, Out::Enter],
                None => vec![Out::Copy("w1.".into())],
            };
            assert_eq!(rig.outlet.calls(), delivered, "{name}: its own stop");
            let notices = rig.glances.notices();

            go_on_without_words(&rig, &handle, &id, end);
            assert_eq!(rig.outlet.calls(), delivered, "{name}: nothing more");
            assert_eq!(rig.glances.notices(), notices, "{name}");
            assert_eq!(find(&handle, &id).text, "w1.", "{name}");
            handle.shutdown();
        }
    }
}

#[test]
fn a_continuation_without_words_opens_its_review_again_also_when_the_panel_is_gone() {
    let (rig, handle, id) = reviewed("no-words-panel-lost", with(AfterStop::Review, &[]));
    handle.review_continue(&id, None, None).unwrap();
    *lock(&rig.outlet.no_panel) = true;
    rig.record(&id, &audio(&[(2_000, None)]), ONE + 2 * S);
    handle.stop().unwrap();
    wait_state(&handle, &id, State::Done);
    assert_eq!(review_state(&handle), Some(ReviewState::Open));
    assert_eq!(rig.outlet.calls(), []);
    handle.shutdown();
}
