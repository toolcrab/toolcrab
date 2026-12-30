//! `[dictation] auto_actions`: the text actions that run by themselves once a dictation is
//! transcribed, before it is pasted, sent or shown, and the preview before a send.

use super::*;
use crate::actions::{AS_PROMPT, ActionError, CLEAN_UP, SUMMARIZE};
use crate::review::{SEND_DELAY_MS, SEND_PREVIEW_MS};
use crate::rewrite::fake::{Answer, Step};
use crate::rewrite::rewrite_error;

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

/// As `with`, with `send_preview` on.
fn previewed(after: AfterStop, chain: &[&str]) -> DictationSettings {
    DictationSettings {
        send_preview: true,
        ..with(after, chain)
    }
}

/// How the second step of the `CLEAN_UP`, `SUMMARIZE` chain ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Done,
    Fails,
    Cancelled,
    /// No language model: nothing runs.
    Absent,
}

const OUTCOMES: [Outcome; 4] = [
    Outcome::Done,
    Outcome::Fails,
    Outcome::Cancelled,
    Outcome::Absent,
];

struct Case {
    rig: Rig,
    handle: DictationHandle,
    settings: DictationSettings,
    id: String,
}

impl Case {
    /// Moves the clock by `ms` and waits for the controller to have looked at it.
    fn tick(&self, ms: u64) {
        self.rig.clock.advance(ms);
        self.handle.apply_settings(self.settings.clone()).unwrap();
    }

    fn text(&self) -> String {
        find(&self.handle, &self.id).text
    }

    fn state(&self) -> Option<ReviewState> {
        self.handle.snapshot().review.map(|r| r.state)
    }

    fn now(&self) -> u64 {
        self.rig.clock.now.load(Ordering::SeqCst)
    }
}

/// A rig whose front app is the terminal, pasting allowed, the model `ready`, one dictation
/// stopped and transcribed ("w1.") under `settings`, its chain ended as `outcome` says.
fn run(name: &str, settings: DictationSettings, outcome: Outcome) -> Case {
    run_on(name, settings, outcome, true)
}

/// As `run`, where the review panel can show (`panel`) or not.
fn run_on(name: &str, settings: DictationSettings, outcome: Outcome, panel: bool) -> Case {
    run_seen(name, settings, outcome, panel, true)
}

/// As `run_on`, the review's window on screen (`seen`) or hidden from the start.
fn run_seen(
    name: &str,
    settings: DictationSettings,
    outcome: Outcome,
    panel: bool,
    seen: bool,
) -> Case {
    run_in(rig(name), settings, outcome, panel, seen)
}

/// As `run_seen`, on `rig`.
fn run_in(
    rig: Rig,
    settings: DictationSettings,
    outcome: Outcome,
    panel: bool,
    seen: bool,
) -> Case {
    rig.install();
    *lock(&rig.outlet.no_panel) = !panel;
    *lock(&rig.outlet.frontmost) = Some(term());
    *lock(&rig.outlet.can_paste) = true;
    let ready = if outcome == Outcome::Absent {
        RewriterState::Absent
    } else {
        RewriterState::Ready
    };
    *lock(&rig.rewrite.state) = ready;
    let answers = &rig.rewrite.answers;
    lock(answers).push_back(Answer::text("Step one."));
    lock(answers).push_back(match outcome {
        Outcome::Done | Outcome::Absent => Answer::text("Step two."),
        Outcome::Fails => Answer {
            steps: Vec::new(),
            end: Err(RewriteError::Failed("boom".into())),
        },
        Outcome::Cancelled => Answer {
            steps: vec![Step::Until(60_000)],
            end: Ok("never".into()),
        },
    });
    let handle = rig.start_with(settings.clone());
    handle.review_on_screen(seen);
    let id = rig.dictate(&handle, &one(1));
    wait_state(&handle, &id, State::Done);
    if outcome == Outcome::Cancelled {
        wait_for("the second step", || {
            rig.rewrite.waiting.load(Ordering::SeqCst)
        });
        assert_eq!(
            handle.snapshot().review.is_some(),
            panel,
            "a review shows the chain only where the panel can show"
        );
        assert!(handle.action_cancel().unwrap());
    }
    wait_for("the chain's end", || handle.snapshot().action.is_none());
    Case {
        rig,
        handle,
        settings,
        id,
    }
}

const CHAIN: [&str; 2] = [CLEAN_UP, SUMMARIZE];

/// The failure or cancel left the text as it stood after the first step, shown in review, with
/// nothing pasted; a failure stands in `action_failure`.
fn shown_not_pasted(case: &Case, outcome: Outcome) {
    assert_eq!(
        case.text(),
        "Step one.",
        "{outcome:?}: the finished step stays"
    );
    assert_eq!(case.state(), Some(ReviewState::Open), "{outcome:?}");
    case.tick(PASTE_DELAY_MS + SEND_PREVIEW_MS + SEND_DELAY_MS);
    assert!(
        case.rig.outlet.calls().is_empty(),
        "{outcome:?}: nothing by surprise"
    );
    let failure = case.handle.snapshot().action_failure;
    match outcome {
        Outcome::Fails => {
            let failure = failure.expect("the failure");
            assert_eq!(
                (failure.id.as_str(), failure.action.as_str()),
                (case.id.as_str(), SUMMARIZE)
            );
            assert_eq!(failure.error, RewriteError::Failed("boom".into()));
        }
        _ => assert_eq!(failure, None, "a cancel is no failure"),
    }
}

#[test]
fn paste_runs_the_chain_then_pastes_its_result() {
    for outcome in OUTCOMES {
        let name = format!("auto-paste-{outcome:?}");
        let case = run(&name, with(AfterStop::Paste, &CHAIN), outcome);
        match outcome {
            Outcome::Done => {
                assert_eq!(case.text(), "Step two.");
                assert_eq!(case.state(), None, "no review");
                case.tick(PASTE_DELAY_MS);
                assert_eq!(
                    case.rig.outlet.calls(),
                    [Out::CopyKeeping("Step two.".into()), Out::Paste]
                );
                let steps: Vec<_> = find(&case.handle, &case.id)
                    .versions
                    .iter()
                    .map(|v| v.action.clone())
                    .collect();
                assert_eq!(steps, [Some(CLEAN_UP.into()), Some(SUMMARIZE.into())]);
            }
            Outcome::Fails | Outcome::Cancelled => shown_not_pasted(&case, outcome),
            Outcome::Absent => {
                assert_eq!(case.text(), "w1.", "as today");
                assert!(lock(&case.rig.rewrite.calls).is_empty());
                case.tick(PASTE_DELAY_MS);
                assert_eq!(
                    case.rig.outlet.calls(),
                    [Out::CopyKeeping("w1.".into()), Out::Paste]
                );
                assert_eq!(case.state(), None);
            }
        }
        case.handle.shutdown();
    }
}

#[test]
fn without_the_panel_no_review_opens_and_the_text_is_delivered_also_after_a_failure() {
    for after in [AfterStop::Paste, AfterStop::PasteAndSend, AfterStop::Review] {
        for outcome in OUTCOMES {
            let name = format!("auto-no-panel-{after:?}-{outcome:?}");
            let case = run_on(&name, previewed(after, &CHAIN), outcome, false);
            assert_eq!(case.state(), None, "{name}: no review");
            case.tick(PASTE_DELAY_MS);
            case.tick(SEND_DELAY_MS);
            let delivered = match outcome {
                Outcome::Done => Some("Step two."),
                Outcome::Fails => Some("Step one."),
                Outcome::Absent => Some("w1."),
                Outcome::Cancelled => None,
            };
            let mut expected = Vec::new();
            if let Some(text) = delivered {
                expected = vec![Out::CopyKeeping(text.into()), Out::Paste];
                if after == AfterStop::PasteAndSend {
                    expected.push(Out::Enter);
                }
                assert_eq!(case.text(), text, "{name}: kept in the list too");
            }
            assert_eq!(case.rig.outlet.calls(), expected, "{name}");
            assert_eq!(case.state(), None, "{name}: still no review");
            let failure = case.handle.snapshot().action_failure;
            assert_eq!(
                failure.map(|f| f.action),
                (outcome == Outcome::Fails).then(|| SUMMARIZE.to_string()),
                "{name}: a failure still stands"
            );
            case.handle.shutdown();
        }
    }
}

#[test]
fn review_runs_the_chain_on_the_open_review_and_delivers_nothing() {
    for outcome in OUTCOMES {
        let name = format!("auto-review-{outcome:?}");
        let case = run(&name, with(AfterStop::Review, &CHAIN), outcome);
        match outcome {
            Outcome::Done => {
                assert_eq!(case.text(), "Step two.");
                assert_eq!(case.state(), Some(ReviewState::Open));
                case.tick(PASTE_DELAY_MS * 3);
                assert!(case.rig.outlet.calls().is_empty());
            }
            Outcome::Fails | Outcome::Cancelled => shown_not_pasted(&case, outcome),
            Outcome::Absent => {
                assert_eq!(case.text(), "w1.");
                assert_eq!(case.state(), Some(ReviewState::Open));
                assert!(lock(&case.rig.rewrite.calls).is_empty());
            }
        }
        case.handle.shutdown();
    }
}

#[test]
fn paste_and_send_previews_the_result_for_two_seconds_then_sends_it() {
    for outcome in OUTCOMES {
        let name = format!("auto-send-{outcome:?}");
        let case = run(&name, previewed(AfterStop::PasteAndSend, &CHAIN), outcome);
        match outcome {
            Outcome::Done => {
                let until_ms = case.now() + SEND_PREVIEW_MS;
                assert_eq!(case.state(), Some(ReviewState::Sending { until_ms }));
                assert_eq!(case.text(), "Step two.");
                case.tick(SEND_PREVIEW_MS - 1);
                assert_eq!(
                    case.state(),
                    Some(ReviewState::Sending { until_ms }),
                    "1999 ms"
                );
                assert!(case.rig.outlet.calls().is_empty());
                case.tick(1);
                assert_eq!(
                    case.state(),
                    Some(ReviewState::Pasting { send: true }),
                    "at 2000 ms exactly"
                );
                case.tick(PASTE_DELAY_MS);
                case.tick(SEND_DELAY_MS);
                assert_eq!(
                    case.rig.outlet.calls(),
                    [Out::CopyKeeping("Step two.".into()), Out::Paste, Out::Enter]
                );
                assert_eq!(case.state(), None, "sent: the review ends");
            }
            Outcome::Fails | Outcome::Cancelled => shown_not_pasted(&case, outcome),
            Outcome::Absent => {
                assert_eq!(case.state(), None, "as today: no preview");
                case.tick(PASTE_DELAY_MS);
                case.tick(SEND_DELAY_MS);
                assert_eq!(
                    case.rig.outlet.calls(),
                    [Out::CopyKeeping("w1.".into()), Out::Paste, Out::Enter]
                );
            }
        }
        case.handle.shutdown();
    }
}

/// Decision record: `docs/adr/0076-dictation-delivery.md`.
#[test]
fn a_send_preview_hidden_even_once_never_sends_by_itself() {
    let settings = previewed(AfterStop::PasteAndSend, &CHAIN);
    let case = run_seen("auto-unseen", settings.clone(), Outcome::Done, true, false);
    assert_eq!(
        case.state(),
        Some(ReviewState::Open),
        "hidden before the chain ended: an ordinary open review"
    );
    assert_eq!(case.text(), "Step two.", "the chain's text is kept");
    case.tick(SEND_PREVIEW_MS * 5);
    case.handle.review_on_screen(true);
    case.tick(0);
    case.tick(SEND_PREVIEW_MS * 150);
    assert_eq!(
        case.state(),
        Some(ReviewState::Open),
        "shown later: still open"
    );
    assert!(
        case.rig.outlet.calls().is_empty(),
        "nothing sent, hidden or shown"
    );
    case.handle.shutdown();

    for (name, after) in [
        ("auto-hidden-at-once", 0),
        ("auto-hidden-midway", SEND_PREVIEW_MS - 1),
    ] {
        let case = run(name, settings.clone(), Outcome::Done);
        assert!(matches!(case.state(), Some(ReviewState::Sending { .. })));
        case.tick(after);
        case.handle.review_on_screen(false);
        case.tick(0);
        assert_eq!(
            case.state(),
            Some(ReviewState::Open),
            "{name}: held for good"
        );
        case.tick(SEND_PREVIEW_MS * 5);
        case.handle.review_on_screen(true);
        case.tick(0);
        case.tick(SEND_PREVIEW_MS * 150);
        case.handle.review_on_screen(false);
        case.tick(SEND_PREVIEW_MS);
        assert_eq!(case.state(), Some(ReviewState::Open), "{name}");
        assert_eq!(case.text(), "Step two.", "{name}");
        assert!(case.rig.outlet.calls().is_empty(), "{name}: nothing sent");
        case.handle.shutdown();
    }

    let case = run("auto-said-shown", settings, Outcome::Done);
    let until_ms = case.now() + SEND_PREVIEW_MS;
    case.handle.review_on_screen(true);
    case.tick(SEND_PREVIEW_MS - 1);
    assert_eq!(
        case.state(),
        Some(ReviewState::Sending { until_ms }),
        "said shown again while shown: the countdown runs on"
    );
    case.tick(1);
    assert_eq!(case.state(), Some(ReviewState::Pasting { send: true }));
    case.handle.shutdown();
}

#[test]
fn a_hold_stops_the_countdown_and_a_paste_sends_at_once() {
    let case = run(
        "auto-hold",
        previewed(AfterStop::PasteAndSend, &CHAIN),
        Outcome::Done,
    );
    let id = case.id.clone();
    case.tick(SEND_PREVIEW_MS / 2);
    assert_eq!(case.handle.review_hold(&id), Ok(true));
    assert_eq!(case.state(), Some(ReviewState::Open));
    case.tick(SEND_PREVIEW_MS * 2);
    assert!(
        case.rig.outlet.calls().is_empty(),
        "held: never sent by itself"
    );
    assert_eq!(case.handle.review_hold(&id), Ok(false), "nothing to hold");
    assert_eq!(
        case.handle.review_hold("20261120T000000-0009"),
        Err(Error::NoReview("20261120T000000-0009".into()))
    );
    case.handle.shutdown();

    let case = run(
        "auto-send-now",
        previewed(AfterStop::PasteAndSend, &CHAIN),
        Outcome::Done,
    );
    case.tick(1);
    case.handle.review_paste(&case.id, None, true).unwrap();
    assert_eq!(
        case.state(),
        Some(ReviewState::Pasting { send: true }),
        "before the 2 s"
    );
    case.tick(PASTE_DELAY_MS);
    case.tick(SEND_DELAY_MS);
    assert_eq!(
        case.rig.outlet.calls(),
        [Out::CopyKeeping("Step two.".into()), Out::Paste, Out::Enter],
        "once"
    );
    case.tick(SEND_PREVIEW_MS);
    let calls = case.rig.outlet.calls();
    assert!(
        !calls[3..].contains(&Out::Enter),
        "the countdown is gone: {calls:?}"
    );
    case.handle.shutdown();
}

/// A dictation under its send preview, half of its time gone, with the text "Step two.".
fn half_previewed(name: &str) -> Case {
    let settings = DictationSettings {
        languages: vec!["en".into()],
        ..previewed(AfterStop::PasteAndSend, &CHAIN)
    };
    let case = run(name, settings, Outcome::Done);
    assert!(matches!(case.state(), Some(ReviewState::Sending { .. })));
    case.tick(SEND_PREVIEW_MS / 2);
    case
}

/// The review stays open with `text`, and nothing is pasted or sent when the preview's time is up.
fn held_with(case: &Case, text: &str) {
    for ms in [SEND_PREVIEW_MS, PASTE_DELAY_MS, SEND_DELAY_MS] {
        case.tick(ms);
    }
    assert_eq!(case.rig.outlet.calls(), [], "nothing pasted, no Enter");
    assert_eq!(case.state(), Some(ReviewState::Open));
    assert_eq!(case.text(), text);
}

/// Runs `SUMMARIZE` on `id` with an answer that comes at once, and waits for it to be the text.
fn answered_action(case: &Case, id: &str) {
    lock(&case.rig.rewrite.answers).push_back(Answer::text("Never reviewed."));
    case.handle
        .action_run(id, &[SUMMARIZE.to_string()], None, None)
        .unwrap();
    wait_for("the answer", || {
        find(&case.handle, id).text == "Never reviewed."
    });
}

/// Decision record: `docs/adr/0076-dictation-delivery.md`.
#[test]
fn an_action_from_outside_the_panel_holds_the_send_preview() {
    let case = half_previewed("auto-outside-action");
    answered_action(&case, &case.id);
    held_with(&case, "Never reviewed.");
    case.handle.shutdown();
}

#[test]
fn an_action_refused_after_it_saved_an_edit_holds_the_send_preview() {
    let case = half_previewed("auto-outside-refused");
    let chain = [crate::actions::TRANSLATE.to_string()];
    assert_eq!(
        case.handle
            .action_run(&case.id, &chain, Some("Typed."), None),
        Err(Error::NoTargetLanguage)
    );
    held_with(&case, "Typed.");
    case.handle.shutdown();
}

#[test]
fn an_undo_from_outside_the_panel_holds_the_send_preview() {
    let case = half_previewed("auto-outside-undo");
    case.handle.undo(&case.id).unwrap();
    held_with(&case, "Step one.");
    case.handle.shutdown();
}

#[test]
fn an_edit_from_outside_the_panel_holds_the_send_preview() {
    let case = half_previewed("auto-outside-edit");
    assert_eq!(case.handle.edit(&case.id, "Typed."), Ok(true));
    held_with(&case, "Typed.");
    case.handle.shutdown();
}

#[test]
fn a_change_of_another_dictation_leaves_the_send_preview_running() {
    let mut case = half_previewed("auto-outside-other");
    let other = case.id.clone();
    case.handle.review_close(&other, None).unwrap();
    lock(&case.rig.rewrite.answers).extend([Answer::text("Step one."), Answer::text("Step two.")]);
    case.id = case.rig.dictate(&case.handle, &one(2));
    wait_for("the preview", || {
        matches!(case.state(), Some(ReviewState::Sending { .. }))
    });
    let previewing = case.state();

    case.handle.undo(&other).unwrap();
    assert_eq!(case.state(), previewing, "undo");
    assert_eq!(case.handle.edit(&other, "Typed."), Ok(true));
    assert_eq!(case.state(), previewing, "edit");
    answered_action(&case, &other);
    assert_eq!(case.state(), previewing, "action");

    for ms in [SEND_PREVIEW_MS, PASTE_DELAY_MS, SEND_DELAY_MS] {
        case.tick(ms);
    }
    assert_eq!(
        case.rig.outlet.calls(),
        [Out::CopyKeeping("Step two.".into()), Out::Paste, Out::Enter]
    );
    case.handle.shutdown();
}

#[test]
fn by_default_the_result_is_sent_at_once_with_no_countdown() {
    let settings = with(AfterStop::PasteAndSend, &CHAIN);
    assert!(!settings.send_preview, "the default");
    let case = run("auto-no-preview", settings, Outcome::Done);
    assert_eq!(case.state(), None, "no countdown");
    case.tick(PASTE_DELAY_MS);
    case.tick(SEND_DELAY_MS);
    assert_eq!(
        case.rig.outlet.calls(),
        [Out::CopyKeeping("Step two.".into()), Out::Paste, Out::Enter]
    );
    case.handle.shutdown();
}

/// A rig as `run`'s whose chain, after `settings`, waits in its second step, the first done.
fn waiting(name: &str, settings: DictationSettings) -> Case {
    let rig = rig(name);
    rig.install();
    *lock(&rig.outlet.frontmost) = Some(term());
    *lock(&rig.outlet.can_paste) = true;
    *lock(&rig.rewrite.state) = RewriterState::Ready;
    lock(&rig.rewrite.answers).push_back(Answer::text("Step one."));
    lock(&rig.rewrite.answers).push_back(Answer {
        steps: vec![Step::Until(60_000)],
        end: Ok("Never shown.".into()),
    });
    let handle = rig.start_with(settings.clone());
    let id = rig.dictate(&handle, &one(1));
    wait_for("the second step", || {
        rig.rewrite.waiting.load(Ordering::SeqCst)
    });
    Case {
        rig,
        handle,
        settings,
        id,
    }
}

const PASTE_MODES: [AfterStop; 2] = [AfterStop::Paste, AfterStop::PasteAndSend];

/// Long enough for any paste, preview and Enter that would follow.
const ALL_DELAYS: u64 = PASTE_DELAY_MS + SEND_PREVIEW_MS + SEND_DELAY_MS;

#[test]
fn in_the_paste_modes_the_chain_runs_in_an_open_review() {
    for after in PASTE_MODES {
        let case = waiting(&format!("auto-shown-{after:?}"), with(after, &CHAIN));
        let snapshot = case.handle.snapshot();
        let review = snapshot.review.expect("shown while it runs");
        assert_eq!(review.id, case.id, "{after:?}");
        assert_eq!(review.app, Some(term()));
        assert!(review.can_paste);
        assert_eq!(review.state, ReviewState::Open);
        let running = snapshot.action.expect("at work");
        assert_eq!(
            (running.id.as_str(), running.action.as_str()),
            (case.id.as_str(), SUMMARIZE)
        );
        assert_eq!(running.chain_left, 0);
        assert_eq!(case.text(), "Step one.", "the first step is in");
        assert_eq!(
            case.handle.review_paste(&case.id, None, false),
            Err(Error::ActionRunning),
            "{after:?}: no paste while it runs"
        );
        case.tick(ALL_DELAYS);
        assert!(case.rig.outlet.calls().is_empty(), "{after:?}");
        assert_eq!(case.state(), Some(ReviewState::Open));
        case.handle.shutdown();
    }
}

#[test]
fn closing_the_review_cancels_the_chain_and_pastes_nothing() {
    for cancel_first in [false, true] {
        for after in PASTE_MODES {
            let name = format!("auto-close-{after:?}-{cancel_first}");
            let case = waiting(&name, with(after, &CHAIN));
            if cancel_first {
                assert!(case.handle.action_cancel().unwrap());
            }
            case.handle.review_close(&case.id, None).unwrap();
            wait_for("the chain's end", || {
                case.handle.snapshot().action.is_none()
            });
            case.tick(ALL_DELAYS);
            let snapshot = case.handle.snapshot();
            assert_eq!(snapshot.review, None, "{name}: not shown again");
            assert_eq!(snapshot.action_failure, None, "{name}");
            assert!(case.rig.outlet.calls().is_empty(), "{name}");
            let d = find(&case.handle, &case.id);
            assert_eq!(d.text, "Step one.", "{name}: the text it had");
            assert_eq!(d.versions.len(), 1);
            case.handle.shutdown();
        }
    }
}

#[test]
fn a_copy_during_the_chain_ends_the_review_and_the_chain_pastes_nothing() {
    for after in PASTE_MODES {
        let case = waiting(&format!("auto-copy-{after:?}"), with(after, &CHAIN));
        case.handle.review_copy(&case.id, None).unwrap();
        assert_eq!(case.state(), None);
        case.tick(60_000);
        wait_for("the chain's end", || {
            case.handle.snapshot().action.is_none()
        });
        assert_eq!(case.text(), "Never shown.", "the step still ends");
        case.tick(ALL_DELAYS);
        assert_eq!(case.state(), None, "{after:?}: not shown again");
        assert_eq!(
            case.rig.outlet.calls(),
            [Out::Copy("Step one.".into())],
            "{after:?}: the copy only"
        );
        case.handle.shutdown();
    }
}

#[test]
fn nothing_to_run_pastes_as_today_without_a_review() {
    for after in PASTE_MODES {
        let case = run(
            &format!("auto-empty-{after:?}"),
            with(after, &[]),
            Outcome::Done,
        );
        assert_eq!(case.state(), None, "{after:?}");
        assert!(lock(&case.rig.rewrite.calls).is_empty());
        case.tick(PASTE_DELAY_MS);
        case.tick(SEND_DELAY_MS);
        let mut want = vec![Out::CopyKeeping("w1.".into()), Out::Paste];
        if after == AfterStop::PasteAndSend {
            want.push(Out::Enter);
        }
        assert_eq!(case.rig.outlet.calls(), want, "{after:?}");
        assert_eq!(case.state(), None);
        case.handle.shutdown();
    }
}

#[test]
fn a_new_recording_cancels_the_chain_and_the_earlier_dictation_keeps_its_text() {
    for after in PASTE_MODES {
        let case = waiting(
            &format!("auto-new-recording-{after:?}"),
            with(after, &CHAIN),
        );
        assert!(case.state().is_some(), "{after:?}: shown before");
        let next = case.handle.start_recording().unwrap();
        wait_for("the chain's end", || {
            case.handle.snapshot().action.is_none()
        });
        case.tick(ALL_DELAYS);
        let first = find(&case.handle, &case.id);
        assert_eq!(first.text, "Step one.");
        assert_eq!(first.versions.len(), 1);
        let snapshot = case.handle.snapshot();
        assert_eq!(snapshot.review, None, "{after:?}: not shown either");
        assert_eq!(snapshot.action_failure, None);
        assert!(
            case.rig.outlet.calls().is_empty(),
            "{after:?}: the earlier one is not pasted"
        );
        assert_eq!(snapshot.recording, Some(next));
        case.handle.shutdown();
    }
}

#[test]
fn the_smallest_model_skips_as_a_prompt_and_unknown_ids_are_skipped() {
    let small = |name: &str, chain: &[&str]| {
        let rig = rig(name);
        rig.choose_text(ModelKind::Gemma4E2b, Keep::default());
        run_in(
            rig,
            with(AfterStop::Paste, chain),
            Outcome::Done,
            true,
            true,
        )
    };
    let case = small("auto-small", &[AS_PROMPT, "nope", CLEAN_UP]);
    assert_eq!(lock(&case.rig.rewrite.calls).len(), 1, "only clean_up runs");
    let d = find(&case.handle, &case.id);
    assert_eq!(d.text, "Step one.");
    assert_eq!(d.versions[0].action.as_deref(), Some(CLEAN_UP));
    case.tick(PASTE_DELAY_MS);
    assert_eq!(
        case.rig.outlet.calls(),
        [Out::CopyKeeping("Step one.".into()), Out::Paste]
    );
    let snapshot = case.handle.snapshot();
    assert!(
        !snapshot.actions.iter().any(|a| a.id == AS_PROMPT),
        "not offered"
    );
    assert!(snapshot.actions.iter().any(|a| a.id == CLEAN_UP));
    assert_eq!(
        case.handle
            .action_run(&case.id, &[AS_PROMPT.into()], None, None),
        Err(Error::Action(ActionError::TooSmallModel(AS_PROMPT.into())))
    );
    assert_eq!(
        case.handle
            .action_run(&case.id, &[CLEAN_UP.into(), AS_PROMPT.into()], None, None),
        Err(Error::Action(ActionError::TooSmallModel(AS_PROMPT.into()))),
        "anywhere in a chain"
    );
    case.rig.choose_text(ModelKind::Gemma4E4b, Keep::default());
    wait_for("E4B is offered it again", || {
        case.handle
            .snapshot()
            .actions
            .iter()
            .any(|a| a.id == AS_PROMPT)
    });
    case.handle.shutdown();

    let case = small("auto-small-only", &[AS_PROMPT]);
    assert!(
        lock(&case.rig.rewrite.calls).is_empty(),
        "nothing left to run"
    );
    case.tick(PASTE_DELAY_MS);
    assert_eq!(
        case.rig.outlet.calls(),
        [Out::CopyKeeping("w1.".into()), Out::Paste],
        "as today"
    );
    case.handle.shutdown();
}

#[test]
fn an_automatic_translation_into_the_language_of_the_text_is_skipped_and_the_text_is_delivered() {
    let settings = DictationSettings {
        translate_to: "en".into(),
        ..with(AfterStop::Paste, &[CLEAN_UP, crate::actions::TRANSLATE])
    };
    let case = run("auto-translate-skipped", settings, Outcome::Done);
    assert_eq!(case.text(), "Step one.");
    assert_eq!(lock(&case.rig.rewrite.calls).len(), 1, "only clean up ran");
    assert_eq!(case.state(), None, "no review");
    case.tick(PASTE_DELAY_MS);
    assert_eq!(
        case.rig.outlet.calls(),
        [Out::CopyKeeping("Step one.".into()), Out::Paste]
    );
    case.handle.shutdown();
}

/// A rig where, under `after` with `CHAIN` set to run by itself, an action the user started on
/// an earlier dictation is still at work when a new one (`Case::id`) is transcribed.
fn busy(name: &str, after: AfterStop, panel: bool) -> (Case, String, usize) {
    let rig = rig(name);
    rig.install();
    *lock(&rig.outlet.no_panel) = !panel;
    *lock(&rig.outlet.frontmost) = Some(term());
    *lock(&rig.outlet.can_paste) = true;
    *lock(&rig.rewrite.state) = RewriterState::Ready;
    lock(&rig.rewrite.answers).push_back(Answer {
        steps: vec![Step::Until(60_000)],
        end: Ok("Never shown.".into()),
    });
    let handle = rig.start_with(with(AfterStop::Paste, &[]));
    let earlier = rig.dictate(&handle, &one(1));
    wait_state(&handle, &earlier, State::Done);
    rig.clock.advance(PASTE_DELAY_MS);
    wait_for("the earlier paste", || {
        rig.outlet.calls().contains(&Out::Paste)
    });
    rig.clock.advance(RESTORE_DELAY_MS);
    wait_for("its put-back", || {
        rig.outlet
            .calls()
            .iter()
            .any(|call| matches!(call, Out::PutBack(_)))
    });
    let settings = with(after, &CHAIN);
    handle.apply_settings(settings.clone()).unwrap();
    handle
        .action_run(&earlier, &[SUMMARIZE.to_string()], None, None)
        .unwrap();
    wait_for("the user's action", || {
        rig.rewrite.waiting.load(Ordering::SeqCst)
    });
    let calls = rig.outlet.calls().len();
    let id = rig.dictate(&handle, &one(1));
    wait_state(&handle, &id, State::Done);
    let case = Case {
        rig,
        handle,
        settings,
        id,
    };
    case.tick(PASTE_DELAY_MS);
    case.tick(SEND_DELAY_MS);
    (case, earlier, calls)
}

#[test]
fn while_another_action_runs_the_text_opens_in_review_and_is_neither_pasted_nor_sent() {
    for after in [AfterStop::Paste, AfterStop::PasteAndSend, AfterStop::Review] {
        let (case, earlier, calls) = busy(&format!("auto-busy-{after:?}"), after, true);
        assert_eq!(
            case.rig.outlet.calls()[calls..],
            [],
            "{after:?}: nothing pasted or sent"
        );
        let snapshot = case.handle.snapshot();
        let review = snapshot.review.expect("shown in review");
        assert_eq!(
            (review.id.as_str(), review.state),
            (case.id.as_str(), ReviewState::Open),
            "{after:?}"
        );
        assert_eq!(case.text(), "w1.", "{after:?}: the text as heard");
        assert_eq!(
            lock(&case.rig.rewrite.calls).len(),
            1,
            "{after:?}: no chain ran"
        );
        let running = snapshot.action.expect("the user's action goes on");
        assert_eq!(running.id, earlier);
        assert_eq!(
            case.rig.glances.notices().last(),
            Some(&ACTIONS_BUSY),
            "{after:?}: says why"
        );
        assert_eq!(
            snapshot.action_failure, None,
            "{after:?}: no failure of its own"
        );
        case.handle.shutdown();
    }
}

#[test]
fn while_another_action_runs_without_the_panel_the_text_is_delivered_as_after_a_failure() {
    for after in PASTE_MODES {
        let (case, _, calls) = busy(&format!("auto-busy-no-panel-{after:?}"), after, false);
        let mut want = vec![Out::CopyKeeping("w1.".into()), Out::Paste];
        if after == AfterStop::PasteAndSend {
            want.push(Out::Enter);
        }
        assert_eq!(case.rig.outlet.calls()[calls..], want, "{after:?}");
        assert_eq!(case.state(), None, "{after:?}: no review");
        assert!(
            case.rig.glances.notices().contains(&ACTIONS_BUSY),
            "{after:?}: says why the actions did not run"
        );
        case.handle.shutdown();
    }
}

/// A rig as `run` makes, where the panel can show (`panel`) or not, whose `CLEAN_UP`, `SUMMARIZE`
/// chain under `after` gets `answers`, once the chain has ended.
fn ended_with(name: &str, after: AfterStop, answers: Vec<Answer>, panel: bool) -> Case {
    let rig = rig(name);
    rig.install();
    *lock(&rig.outlet.no_panel) = !panel;
    *lock(&rig.outlet.frontmost) = Some(term());
    *lock(&rig.outlet.can_paste) = true;
    *lock(&rig.rewrite.state) = RewriterState::Ready;
    lock(&rig.rewrite.answers).extend(answers);
    let settings = with(after, &CHAIN);
    let handle = rig.start_with(settings.clone());
    let id = rig.dictate(&handle, &one(1));
    wait_state(&handle, &id, State::Done);
    wait_for("the chain's end", || handle.snapshot().action.is_none());
    Case {
        rig,
        handle,
        settings,
        id,
    }
}

fn cut(partial: &str) -> Answer {
    Answer {
        steps: Vec::new(),
        end: Err(RewriteError::Cut(partial.into())),
    }
}

/// The chain ended without the panel: `text` was pasted (and sent under `PasteAndSend`) and is
/// the dictation's, saved with `versions` earlier versions, and `action` failed with `error`.
fn delivered_unseen(
    case: &Case,
    after: AfterStop,
    text: &str,
    versions: usize,
    failed: (&str, RewriteError),
) {
    case.tick(PASTE_DELAY_MS);
    case.tick(SEND_DELAY_MS);
    let mut want = vec![Out::CopyKeeping(text.into()), Out::Paste];
    if after == AfterStop::PasteAndSend {
        want.push(Out::Enter);
    }
    assert_eq!(case.rig.outlet.calls(), want, "{after:?}");
    assert_eq!(case.state(), None, "{after:?}: no review");
    let d = find(&case.handle, &case.id);
    assert_eq!(
        (d.text.as_str(), d.versions.len()),
        (text, versions),
        "{after:?}"
    );
    assert_eq!(
        case.rig.store().load(&case.id).unwrap(),
        Some(d),
        "{after:?}: the saved text is the one handed over"
    );
    let failure = case.handle.snapshot().action_failure.expect("the failure");
    assert_eq!(
        (failure.action.as_str(), failure.error),
        (failed.0, failed.1),
        "{after:?}"
    );
}

#[test]
fn without_the_panel_a_cut_first_answer_is_dropped_and_the_dictated_text_is_delivered() {
    for after in PASTE_MODES {
        let name = format!("auto-cut-first-{after:?}");
        let case = ended_with(&name, after, vec![cut("Half of it")], false);
        assert_eq!(
            lock(&case.rig.rewrite.calls).len(),
            1,
            "{after:?}: the chain stops"
        );
        delivered_unseen(&case, after, "w1.", 0, (CLEAN_UP, RewriteError::Dropped));
        case.handle.shutdown();
    }
}

#[test]
fn without_the_panel_a_cut_second_answer_delivers_the_first_steps_result() {
    for after in PASTE_MODES {
        let name = format!("auto-cut-second-{after:?}");
        let answers = vec![Answer::text("Step one."), cut("Half of it")];
        let case = ended_with(&name, after, answers, false);
        delivered_unseen(
            &case,
            after,
            "Step one.",
            1,
            (SUMMARIZE, RewriteError::Dropped),
        );
        case.handle.shutdown();
    }
}

#[test]
fn without_the_panel_a_blank_cut_is_a_plain_failure() {
    let blank = toolcrab_llm::Error::Unfinished {
        partial: " \n".into(),
    };
    let error = rewrite_error(blank);
    assert!(matches!(error, RewriteError::Failed(_)), "{error:?}");
    let answer = Answer {
        steps: Vec::new(),
        end: Err(error.clone()),
    };
    let case = ended_with("auto-cut-blank", AfterStop::Paste, vec![answer], false);
    delivered_unseen(&case, AfterStop::Paste, "w1.", 0, (CLEAN_UP, error));
    case.handle.shutdown();
}

#[test]
fn with_the_panel_a_cut_answer_is_shown_in_review_with_undo_and_not_pasted() {
    for after in PASTE_MODES {
        let name = format!("auto-cut-panel-{after:?}");
        let case = ended_with(&name, after, vec![cut("Half of it")], true);
        assert_eq!(
            case.text(),
            "Half of it",
            "{after:?}: the part written is shown"
        );
        assert_eq!(case.state(), Some(ReviewState::Open), "{after:?}");
        let d = find(&case.handle, &case.id);
        assert_eq!(d.versions.len(), 1, "{after:?}: Undo brings the text back");
        assert_eq!(
            case.rig.store().load(&case.id).unwrap(),
            Some(d),
            "{after:?}: saved"
        );
        case.tick(ALL_DELAYS);
        assert!(
            case.rig.outlet.calls().is_empty(),
            "{after:?}: nothing pasted"
        );
        let failure = case.handle.snapshot().action_failure.expect("the failure");
        assert_eq!(
            (failure.action.as_str(), failure.error),
            (CLEAN_UP, RewriteError::Cut("Half of it".into())),
            "{after:?}"
        );
        case.handle.shutdown();
    }
}

#[test]
fn a_text_to_be_reviewed_with_no_review_open_gets_its_actions_and_stays_in_the_list() {
    let settings = DictationSettings {
        model: TURBO.into(),
        ..with(AfterStop::Review, &[CLEAN_UP])
    };
    let rig = rig("auto-review-gone");
    *lock(&rig.outlet.frontmost) = Some(term());
    *lock(&rig.outlet.can_paste) = true;
    *lock(&rig.rewrite.state) = RewriterState::Ready;
    lock(&rig.rewrite.answers).push_back(Answer::text("Clean."));
    let handle = rig.start_with(settings.clone());
    let id = rig.dictate(&handle, &one(1));
    handle.shutdown();
    let handle = rig.start_with(settings.clone());
    rig.install();
    install(&rig.models(), settings.model());
    handle.apply_settings(settings.clone()).unwrap();
    wait_for("the action", || find(&handle, &id).text == "Clean.");
    wait_for("the action to end", || handle.snapshot().action.is_none());
    rig.clock.advance(PASTE_DELAY_MS);
    handle.apply_settings(settings).unwrap();
    assert_eq!(handle.snapshot().review, None);
    assert_eq!(rig.outlet.calls(), []);
    assert_eq!(rig.glances.notices(), [SAVED]);
    handle.shutdown();
}

/// A rig under `after` with `CHAIN` whose older dictation (piece 1) is transcribed only once the
/// newer one (piece 2) is stopped to its review; both done and the chain ended. With `busy`, an
/// action the user started is at work the whole time. The older one's case, the newer one's id.
fn older_after_newer(name: &str, after: AfterStop, busy: bool) -> (Case, String) {
    let rig = rig(name);
    rig.install();
    *lock(&rig.outlet.frontmost) = Some(term());
    *lock(&rig.outlet.can_paste) = true;
    *lock(&rig.rewrite.state) = RewriterState::Ready;
    let handle = rig.start_with(with(AfterStop::Review, &[]));
    if busy {
        lock(&rig.rewrite.answers).push_back(Answer {
            steps: vec![Step::Until(60_000)],
            end: Ok("Never shown.".into()),
        });
        let first = rig.dictate(&handle, &one(3));
        wait_state(&handle, &first, State::Done);
        handle.review_close(&first, None).unwrap();
        rig.clock.advance(1_000);
        handle
            .action_run(&first, &[SUMMARIZE.to_string()], None, None)
            .unwrap();
        wait_for("the user's action", || {
            rig.rewrite.waiting.load(Ordering::SeqCst)
        });
    } else {
        lock(&rig.rewrite.answers).extend([Answer::text("Step one."), Answer::text("Step two.")]);
    }
    let settings = with(after, &CHAIN);
    handle.apply_settings(settings.clone()).unwrap();
    let older = rig.hold_decode(&handle, 1);
    let newer = handle.start_recording().unwrap();
    rig.record(&newer, &one(2), one(2).len());
    handle.stop_to(Ending::Review, false).unwrap();
    assert_eq!(
        handle.snapshot().review.map(|r| r.id).as_ref(),
        Some(&newer),
        "{name}: opened at its stop"
    );
    rig.release_decode();
    wait_state(&handle, &older, State::Done);
    wait_state(&handle, &newer, State::Done);
    if !busy {
        wait_for("the chain", || find(&handle, &older).text == "Step two.");
        wait_for("its end", || handle.snapshot().action.is_none());
    }
    let case = Case {
        rig,
        handle,
        settings,
        id: older,
    };
    case.tick(PASTE_DELAY_MS);
    case.tick(SEND_PREVIEW_MS);
    case.tick(SEND_DELAY_MS);
    (case, newer)
}

#[test]
fn the_actions_of_an_older_dictation_leave_the_review_of_a_newer_one_open() {
    for after in [AfterStop::Paste, AfterStop::PasteAndSend, AfterStop::Review] {
        for busy in [false, true] {
            let name = format!("auto-older-{after:?}-{busy}");
            let (case, newer) = older_after_newer(&name, after, busy);
            let review = case.handle.snapshot().review.expect("still open");
            assert_eq!(
                (review.id.as_str(), review.state),
                (newer.as_str(), ReviewState::Open),
                "{name}"
            );
            let text = if busy { "w1." } else { "Step two." };
            assert_eq!(case.text(), text, "{name}: in the list");
            assert_eq!(case.rig.outlet.calls(), [], "{name}: nothing pasted unseen");
            let notices = case.rig.glances.detailed();
            assert_eq!(
                notices[0],
                (SAVED, busy.then_some(ACTIONS_BUSY)),
                "{name}: one notice says both"
            );
            // The newer one says its own, for sure only while the user's action goes on.
            if busy {
                assert_eq!(notices[1..], [(ACTIONS_BUSY, None)], "{name}");
            }
            assert!(!notices[1..].iter().any(|n| n.0 == SAVED), "{name}");
            case.handle.shutdown();
        }
    }
}
