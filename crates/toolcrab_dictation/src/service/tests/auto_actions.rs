//! `[dictation] auto_actions`: the text actions that run by themselves once a dictation is
//! transcribed, before it is pasted, sent or shown, and the preview before a send.

use super::*;
use crate::service::actions::{AS_PROMPT, ActionError, CLEAN_UP, SUMMARIZE};
use crate::service::review::{SEND_DELAY_MS, SEND_PREVIEW_MS};
use crate::service::rewrite::fake::{Answer, Step};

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
    let rig = rig(name);
    rig.install();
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
    let id = rig.dictate(&handle, &one(1));
    wait_state(&handle, &id, State::Done);
    if outcome == Outcome::Cancelled {
        wait_for("the second step", || {
            rig.rewrite.waiting.load(Ordering::SeqCst)
        });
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
                    [Out::Copy("Step two.".into()), Out::Paste]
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
                    [Out::Copy("w1.".into()), Out::Paste]
                );
                assert_eq!(case.state(), None);
            }
        }
        case.handle.shutdown();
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
        let case = run(&name, with(AfterStop::PasteAndSend, &CHAIN), outcome);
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
                    [Out::Copy("Step two.".into()), Out::Paste, Out::Enter]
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
                    [Out::Copy("w1.".into()), Out::Paste, Out::Enter]
                );
            }
        }
        case.handle.shutdown();
    }
}

#[test]
fn a_hold_stops_the_countdown_and_a_paste_sends_at_once() {
    let case = run(
        "auto-hold",
        with(AfterStop::PasteAndSend, &CHAIN),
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
        with(AfterStop::PasteAndSend, &CHAIN),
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
        [Out::Copy("Step two.".into()), Out::Paste, Out::Enter],
        "once"
    );
    case.tick(SEND_PREVIEW_MS);
    assert_eq!(case.rig.outlet.calls().len(), 3, "the countdown is gone");
    case.handle.shutdown();
}

#[test]
fn without_the_preview_the_result_is_sent_at_once() {
    let settings = DictationSettings {
        send_preview: false,
        ..with(AfterStop::PasteAndSend, &CHAIN)
    };
    let case = run("auto-no-preview", settings, Outcome::Done);
    assert_eq!(case.state(), None);
    case.tick(PASTE_DELAY_MS);
    case.tick(SEND_DELAY_MS);
    assert_eq!(
        case.rig.outlet.calls(),
        [Out::Copy("Step two.".into()), Out::Paste, Out::Enter]
    );
    case.handle.shutdown();
}

#[test]
fn a_new_recording_cancels_the_chain_and_the_earlier_dictation_keeps_its_text() {
    let rig = rig("auto-new-recording");
    rig.install();
    *lock(&rig.outlet.frontmost) = Some(term());
    *lock(&rig.outlet.can_paste) = true;
    *lock(&rig.rewrite.state) = RewriterState::Ready;
    lock(&rig.rewrite.answers).push_back(Answer::text("Step one."));
    lock(&rig.rewrite.answers).push_back(Answer {
        steps: vec![Step::Until(60_000)],
        end: Ok("never".into()),
    });
    let settings = with(AfterStop::Paste, &CHAIN);
    let handle = rig.start_with(settings.clone());
    let first = rig.dictate(&handle, &one(1));
    wait_for("the second step", || {
        rig.rewrite.waiting.load(Ordering::SeqCst)
    });
    let next = handle.start_recording().unwrap();
    wait_for("the chain's end", || handle.snapshot().action.is_none());
    rig.clock.advance(PASTE_DELAY_MS * 3);
    handle.apply_settings(settings).unwrap();
    assert_eq!(find(&handle, &first).text, "Step one.");
    assert_eq!(find(&handle, &first).versions.len(), 1);
    let snapshot = handle.snapshot();
    assert_eq!(snapshot.review, None, "not shown either");
    assert_eq!(snapshot.action_failure, None);
    assert!(
        rig.outlet.calls().is_empty(),
        "the earlier one is not pasted"
    );
    assert_eq!(snapshot.recording, Some(next));
    handle.shutdown();
}

#[test]
fn the_smallest_model_skips_as_a_prompt_and_unknown_ids_are_skipped() {
    let small = |chain: &[&str]| DictationSettings {
        text_model: ModelKind::Gemma4E2b.id().into(),
        ..with(AfterStop::Paste, chain)
    };
    let case = run(
        "auto-small",
        small(&[AS_PROMPT, "nope", CLEAN_UP]),
        Outcome::Done,
    );
    assert_eq!(lock(&case.rig.rewrite.calls).len(), 1, "only clean_up runs");
    let d = find(&case.handle, &case.id);
    assert_eq!(d.text, "Step one.");
    assert_eq!(d.versions[0].action.as_deref(), Some(CLEAN_UP));
    case.tick(PASTE_DELAY_MS);
    assert_eq!(
        case.rig.outlet.calls(),
        [Out::Copy("Step one.".into()), Out::Paste]
    );
    let snapshot = case.handle.snapshot();
    assert!(
        !snapshot.actions.iter().any(|a| a.id == AS_PROMPT),
        "not offered"
    );
    assert!(snapshot.actions.iter().any(|a| a.id == CLEAN_UP));
    assert_eq!(
        case.handle.action_run(&case.id, &[AS_PROMPT.into()], None),
        Err(Error::Action(ActionError::TooSmallModel(AS_PROMPT.into())))
    );
    assert_eq!(
        case.handle
            .action_run(&case.id, &[CLEAN_UP.into(), AS_PROMPT.into()], None),
        Err(Error::Action(ActionError::TooSmallModel(AS_PROMPT.into()))),
        "anywhere in a chain"
    );
    let listed = crate::commands::actions(&snapshot);
    assert!(
        listed["actions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["id"] != AS_PROMPT)
    );
    case.handle.apply_settings(settings()).unwrap();
    assert!(
        case.handle
            .snapshot()
            .actions
            .iter()
            .any(|a| a.id == AS_PROMPT),
        "E4B is offered it again"
    );
    case.handle.shutdown();

    let case = run("auto-small-only", small(&[AS_PROMPT]), Outcome::Done);
    assert!(
        lock(&case.rig.rewrite.calls).is_empty(),
        "nothing left to run"
    );
    case.tick(PASTE_DELAY_MS);
    assert_eq!(
        case.rig.outlet.calls(),
        [Out::Copy("w1.".into()), Out::Paste],
        "as today"
    );
    case.handle.shutdown();
}
