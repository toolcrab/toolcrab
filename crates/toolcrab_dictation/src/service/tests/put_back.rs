//! What the clipboard held before a dictation's copy goes back once its text was pasted (or the
//! clipboard is cleared), and only then; a text not pasted stays as a plain copy.

use toolcrab_platform::{Pasteboard, PasteboardContent, PasteboardRead, RichText};

use super::*;
use crate::service::review::{ACTIVATE_WAIT_MS, KEYS_ANSWER_MS, SEND_DELAY_MS};

fn term() -> AppId {
    AppId::bundle("com.apple.Terminal")
}

fn with(after: AfterStop) -> DictationSettings {
    DictationSettings {
        after_stop: after.as_config().into(),
        ..settings()
    }
}

fn text(s: &str) -> PasteboardContent {
    PasteboardContent::Text(s.into())
}

/// Another app's copy of `content`.
fn copied(content: PasteboardContent) -> PasteboardRead {
    PasteboardRead::Content {
        content,
        source_app: None,
        rich: RichText::default(),
    }
}

/// A rig whose front app is the terminal, pasting allowed, `mine` on the clipboard, started
/// with `settings`.
fn started(name: &str, settings: DictationSettings, mine: PasteboardContent) -> (Rig, Handle) {
    started_over(name, settings, Some(copied(mine)))
}

/// `started`, the clipboard reading `read`; `None`: it holds nothing at all.
fn started_over(
    name: &str,
    settings: DictationSettings,
    read: Option<PasteboardRead>,
) -> (Rig, Handle) {
    let rig = rig(name);
    rig.install();
    *lock(&rig.outlet.frontmost) = Some(term());
    *lock(&rig.outlet.can_paste) = true;
    match read {
        Some(read) => rig.outlet.board.copy_elsewhere(read),
        None => rig.outlet.board.clear_elsewhere(),
    }
    let handle = rig.start_with(settings.clone());
    (rig, Handle { handle, settings })
}

struct Handle {
    handle: DictationHandle,
    settings: DictationSettings,
}

impl Handle {
    /// Moves the clock by `ms` and waits for the controller to have looked at it.
    fn tick(&self, rig: &Rig, ms: u64) {
        rig.clock.advance(ms);
        self.handle.apply_settings(self.settings.clone()).unwrap();
    }
}

/// Records one piece and waits for its copy.
fn delivered(rig: &Rig, h: &Handle, piece: u32) -> String {
    let before = rig.outlet.calls().len();
    let id = rig.dictate(&h.handle, &one(piece));
    wait_state(&h.handle, &id, State::Done);
    wait_for("the copy", || rig.outlet.calls().len() > before);
    id
}

fn put_backs(rig: &Rig) -> usize {
    rig.outlet
        .calls()
        .iter()
        .filter(|call| matches!(call, Out::PutBack(_)))
        .count()
}

#[test]
fn a_paste_puts_the_clipboard_back_at_the_delay_and_after_the_enter() {
    let image = PasteboardContent::Image(vec![0x89, b'P', b'N', b'G']);
    for (after, mine) in [
        (AfterStop::Paste, image),
        (AfterStop::PasteAndSend, text("Mine.")),
    ] {
        let send = after == AfterStop::PasteAndSend;
        let (rig, h) = started(&format!("put-back-{send}"), with(after), mine.clone());
        delivered(&rig, &h, 1);
        assert_eq!(rig.outlet.calls(), [Out::CopyKeeping("w1.".into())]);
        h.tick(&rig, PASTE_DELAY_MS);
        let mut want = vec![Out::CopyKeeping("w1.".into()), Out::Paste];
        let mut wait = RESTORE_DELAY_MS;
        if send {
            h.tick(&rig, SEND_DELAY_MS);
            want.push(Out::Enter);
            h.tick(&rig, RESTORE_DELAY_MS - SEND_DELAY_MS);
            assert_eq!(put_backs(&rig), 0, "not at the delay after the paste");
            wait = RESTORE_AFTER_SEND_MS - (RESTORE_DELAY_MS - SEND_DELAY_MS);
        }
        h.tick(&rig, wait - 1);
        assert_eq!(rig.outlet.calls(), want, "{after:?}: not before the delay");
        assert_eq!(
            rig.outlet.board.held(),
            Some((text("w1."), true)),
            "{after:?}: concealed while pasted"
        );
        h.tick(&rig, 1);
        want.push(Out::PutBack(Some(mine.clone())));
        assert_eq!(rig.outlet.calls(), want, "{after:?}: at the delay");
        assert_eq!(
            rig.outlet.board.held(),
            Some((mine.clone(), true)),
            "{after:?}"
        );
        let board = &rig.outlet.board;
        assert_eq!(
            board.put_back_content(board.change_count()),
            Some((mine, RichText::default())),
            "{after:?}: the clipboard can tell it is Toolcrab's own put-back"
        );
        h.tick(&rig, RESTORE_DELAY_MS * 3);
        assert_eq!(rig.outlet.calls().len(), want.len(), "{after:?}: once");
        assert!(
            rig.glances.notices().is_empty(),
            "{after:?}: a paste says nothing"
        );
        h.handle.shutdown();
    }
}

#[test]
fn a_text_only_copied_stays_on_the_clipboard() {
    for case in ["toolcrab", "switched", "no auto paste"] {
        let settings = DictationSettings {
            auto_paste: case != "no auto paste",
            ..with(AfterStop::Paste)
        };
        let name = format!("put-back-copied-{}", case.replace(' ', "-"));
        let (rig, h) = started(&name, settings, text("Mine."));
        let id = h.handle.start_recording().unwrap();
        match case {
            "toolcrab" => *lock(&rig.outlet.toolcrab_active) = true,
            "switched" => *lock(&rig.outlet.frontmost) = Some(AppId::bundle("com.apple.Safari")),
            _ => {}
        }
        let speech = one(1);
        rig.record(&id, &speech, speech.len());
        h.handle.stop().unwrap();
        wait_state(&h.handle, &id, State::Done);
        wait_for("the notice", || rig.glances.notices() == [COPIED]);
        h.tick(&rig, PASTE_DELAY_MS + RESTORE_DELAY_MS * 2);
        assert_eq!(rig.outlet.calls(), [Out::Copy("w1.".into())], "{case}");
        assert_eq!(
            rig.outlet.board.held(),
            Some((text("w1."), false)),
            "{case}: a plain copy"
        );
        h.handle.shutdown();
    }
}

#[test]
fn a_paste_into_an_administrator_app_says_so_and_leaves_the_text_copied() {
    let (rig, h) = started("put-back-elevated", with(AfterStop::Paste), text("Mine."));
    delivered(&rig, &h, 1);
    *lock(&rig.outlet.elevated) = true;
    h.tick(&rig, PASTE_DELAY_MS);
    wait_for("the notice", || rig.glances.notices() == [COPIED]);
    let detail = match lock(&rig.glances.0).last() {
        Some(Glance::Notice(notice)) => notice.detail.clone(),
        other => panic!("a notice last, not {other:?}"),
    };
    assert_eq!(
        detail,
        Some(Detail::Text(Label::key(NOT_PASTED_ELEVATED))),
        "why, not a bare failure"
    );
    assert_eq!(
        rig.glances.tones(),
        [None],
        "no error tone: nothing failed in Toolcrab"
    );
    h.tick(&rig, RESTORE_DELAY_MS * 2);
    assert_eq!(rig.outlet.calls(), [Out::CopyKeeping("w1.".into())]);
    assert_eq!(
        rig.outlet.board.held(),
        Some((text("w1."), false)),
        "the text stays copied, no longer concealed"
    );
}

#[test]
fn a_failed_paste_leaves_the_text_on_the_clipboard() {
    let (rig, h) = started("put-back-failed", with(AfterStop::Paste), text("Mine."));
    delivered(&rig, &h, 1);
    *lock(&rig.outlet.failing) = true;
    h.tick(&rig, PASTE_DELAY_MS);
    wait_for("the failed paste", || {
        rig.glances.notices() == [PASTE_FAILED]
    });
    *lock(&rig.outlet.failing) = false;
    h.tick(&rig, RESTORE_DELAY_MS * 2);
    assert_eq!(rig.outlet.calls(), [Out::CopyKeeping("w1.".into())]);
    assert_eq!(rig.outlet.board.held(), Some((text("w1."), false)));

    // The next paste does not put back the content of the failed one.
    delivered(&rig, &h, 2);
    h.tick(&rig, PASTE_DELAY_MS);
    h.tick(&rig, RESTORE_DELAY_MS);
    assert_eq!(
        rig.outlet.calls()[1..],
        [
            Out::CopyKeeping("w2.".into()),
            Out::Paste,
            Out::PutBack(Some(text("w1.")))
        ]
    );
    h.handle.shutdown();
}

#[test]
fn two_pastes_faster_than_the_delay_put_back_what_was_there_before_the_first() {
    let (rig, h) = started("put-back-twice", with(AfterStop::Paste), text("Mine."));
    delivered(&rig, &h, 1);
    h.tick(&rig, PASTE_DELAY_MS);
    h.tick(&rig, RESTORE_DELAY_MS - 1);
    assert_eq!(put_backs(&rig), 0);
    delivered(&rig, &h, 2);
    h.tick(&rig, 1);
    assert_eq!(
        put_backs(&rig),
        0,
        "the first put-back waits for the second paste"
    );
    h.tick(&rig, PASTE_DELAY_MS - 1);
    h.tick(&rig, RESTORE_DELAY_MS - 1);
    assert_eq!(
        put_backs(&rig),
        0,
        "not before the delay after the second paste"
    );
    h.tick(&rig, 1);
    assert_eq!(
        rig.outlet.calls(),
        [
            Out::CopyKeeping("w1.".into()),
            Out::Paste,
            Out::CopyKeeping("w2.".into()),
            Out::Paste,
            Out::PutBack(Some(text("Mine."))),
        ]
    );
    assert_eq!(rig.outlet.board.held(), Some((text("Mine."), true)));
    h.handle.shutdown();
}

#[test]
fn a_copy_between_the_paste_and_its_put_back_wins() {
    let (rig, h) = started("put-back-copy", with(AfterStop::Paste), text("Mine."));
    let first = delivered(&rig, &h, 1);
    h.tick(&rig, PASTE_DELAY_MS);
    h.handle.copy(&first).unwrap();
    h.tick(&rig, RESTORE_DELAY_MS * 2);
    assert_eq!(
        rig.outlet.calls(),
        [
            Out::CopyKeeping("w1.".into()),
            Out::Paste,
            Out::Copy("w1.".into())
        ],
        "a plain copy is never put back over"
    );
    assert_eq!(rig.outlet.board.held(), Some((text("w1."), false)));
    h.handle.shutdown();
}

#[test]
fn a_paste_from_review_puts_back_or_clears_after_its_paste_or_enter() {
    for send in [false, true] {
        for mine in [Some(text("Mine.")), None] {
            let name = format!("put-back-review-{send}-{}", mine.is_some());
            let read = mine.clone().map(copied);
            let (rig, h) = started_over(&name, with(AfterStop::Review), read);
            let id = rig.dictate(&h.handle, &one(1));
            wait_state(&h.handle, &id, State::Done);
            *lock(&rig.outlet.toolcrab_active) = true;
            h.handle.review_paste(&id, None, send).unwrap();
            h.tick(&rig, PASTE_DELAY_MS);
            h.tick(&rig, PASTE_DELAY_MS);
            let mut want = vec![
                Out::CopyKeeping("w1.".into()),
                Out::Activate(term()),
                Out::Paste,
            ];
            let case = format!("send {send}, {mine:?}");
            let mut wait = RESTORE_DELAY_MS;
            if send {
                h.tick(&rig, SEND_DELAY_MS);
                want.push(Out::Enter);
                h.tick(&rig, RESTORE_DELAY_MS - SEND_DELAY_MS);
                assert_eq!(
                    put_backs(&rig),
                    0,
                    "{case}: not at the delay after the paste"
                );
                wait = RESTORE_AFTER_SEND_MS - (RESTORE_DELAY_MS - SEND_DELAY_MS);
            }
            assert_eq!(h.handle.snapshot().review, None, "{case}: pasted");
            h.tick(&rig, wait - 1);
            assert_eq!(put_backs(&rig), 0, "{case}: not before the delay");
            assert_eq!(rig.outlet.board.held(), Some((text("w1."), true)), "{case}");
            h.tick(&rig, 1);
            want.push(Out::PutBack(mine.clone()));
            assert_eq!(rig.outlet.calls(), want, "{case}");
            assert_eq!(
                rig.outlet.board.held(),
                mine.map(|mine| (mine, true)),
                "{case}: the text is gone"
            );
            assert!(
                rig.glances.notices().is_empty(),
                "{case}: a paste says nothing"
            );
            h.handle.shutdown();
        }
    }
}

#[test]
fn an_enter_not_sent_still_puts_back_at_the_delay_after_the_paste() {
    for case in ["fails", "fails in review", "review closed"] {
        let name = format!("put-back-no-enter-{}", case.replace(' ', "-"));
        let review = case != "fails";
        let after = if review {
            AfterStop::Review
        } else {
            AfterStop::PasteAndSend
        };
        let (rig, h) = started(&name, with(after), text("Mine."));
        let id = if review {
            let id = rig.dictate(&h.handle, &one(1));
            wait_state(&h.handle, &id, State::Done);
            id
        } else {
            delivered(&rig, &h, 1)
        };
        if review {
            *lock(&rig.outlet.toolcrab_active) = true;
            h.handle.review_paste(&id, None, true).unwrap();
            h.tick(&rig, PASTE_DELAY_MS);
        }
        h.tick(&rig, PASTE_DELAY_MS);
        match case {
            "review closed" => h.handle.review_close(&id, None).unwrap(),
            _ => *lock(&rig.outlet.failing) = true,
        }
        h.tick(&rig, SEND_DELAY_MS);
        *lock(&rig.outlet.failing) = false;
        let calls = rig.outlet.calls();
        assert!(
            calls.ends_with(&[Out::Paste]),
            "{case}: no Enter: {calls:?}"
        );
        h.tick(&rig, RESTORE_DELAY_MS - SEND_DELAY_MS - 1);
        assert_eq!(put_backs(&rig), 0, "{case}: not before the delay");
        h.tick(&rig, 1);
        assert_eq!(put_backs(&rig), 1, "{case}: at the delay after the paste");
        assert_eq!(
            rig.outlet.board.held(),
            Some((text("Mine."), true)),
            "{case}"
        );
        h.handle.shutdown();
    }
}

#[test]
fn two_pastes_and_sends_put_back_what_was_there_before_the_first_after_the_second_enter() {
    let (rig, h) = started(
        "put-back-sent-twice",
        with(AfterStop::PasteAndSend),
        text("Mine."),
    );
    delivered(&rig, &h, 1);
    h.tick(&rig, PASTE_DELAY_MS);
    h.tick(&rig, SEND_DELAY_MS);
    h.tick(&rig, RESTORE_AFTER_SEND_MS - 1);
    assert_eq!(put_backs(&rig), 0);
    delivered(&rig, &h, 2);
    h.tick(&rig, 1);
    assert_eq!(
        put_backs(&rig),
        0,
        "the first put-back waits for the second paste"
    );
    h.tick(&rig, PASTE_DELAY_MS - 1);
    h.tick(&rig, SEND_DELAY_MS);
    h.tick(&rig, RESTORE_DELAY_MS - SEND_DELAY_MS);
    assert_eq!(
        put_backs(&rig),
        0,
        "not at the delay after the second paste"
    );
    h.tick(
        &rig,
        RESTORE_AFTER_SEND_MS - (RESTORE_DELAY_MS - SEND_DELAY_MS) - 1,
    );
    assert_eq!(
        put_backs(&rig),
        0,
        "not before the margin after the second Enter"
    );
    h.tick(&rig, 1);
    assert_eq!(
        rig.outlet.calls(),
        [
            Out::CopyKeeping("w1.".into()),
            Out::Paste,
            Out::Enter,
            Out::CopyKeeping("w2.".into()),
            Out::Paste,
            Out::Enter,
            Out::PutBack(Some(text("Mine."))),
        ]
    );
    assert_eq!(rig.outlet.board.held(), Some((text("Mine."), true)));
    h.tick(&rig, RESTORE_AFTER_SEND_MS * 2);
    assert_eq!(put_backs(&rig), 1, "once");
    h.handle.shutdown();
}

#[test]
fn a_shutdown_before_or_after_the_enter_puts_back_at_once() {
    for case in ["review before the Enter", "after the Enter"] {
        let review = case.starts_with("review");
        let name = format!("put-back-shutdown-send-{review}");
        let after = if review {
            AfterStop::Review
        } else {
            AfterStop::PasteAndSend
        };
        let (rig, h) = started(&name, with(after), text("Mine."));
        let id = if review {
            let id = rig.dictate(&h.handle, &one(1));
            wait_state(&h.handle, &id, State::Done);
            id
        } else {
            delivered(&rig, &h, 1)
        };
        if review {
            *lock(&rig.outlet.toolcrab_active) = true;
            h.handle.review_paste(&id, None, true).unwrap();
            h.tick(&rig, PASTE_DELAY_MS);
        }
        h.tick(&rig, PASTE_DELAY_MS);
        if !review {
            h.tick(&rig, SEND_DELAY_MS + RESTORE_AFTER_SEND_MS - 1);
        }
        assert_eq!(put_backs(&rig), 0, "{case}");
        h.handle.shutdown();
        let calls = rig.outlet.calls();
        assert_eq!(calls.contains(&Out::Enter), !review, "{case}: {calls:?}");
        assert_eq!(put_backs(&rig), 1, "{case}: at once");
        assert_eq!(
            rig.outlet.board.held(),
            Some((text("Mine."), true)),
            "{case}"
        );
    }
}

#[test]
fn a_paste_from_review_that_fails_puts_nothing_back() {
    for case in ["no access", "gone", "stays in the back", "closed"] {
        let name = format!("put-back-review-{}", case.replace(' ', "-"));
        let (rig, h) = started(&name, with(AfterStop::Review), text("Mine."));
        let id = rig.dictate(&h.handle, &one(1));
        wait_state(&h.handle, &id, State::Done);
        *lock(&rig.outlet.toolcrab_active) = true;
        match case {
            "no access" => *lock(&rig.outlet.can_paste) = false,
            "gone" => *lock(&rig.outlet.gone) = true,
            "stays in the back" => *lock(&rig.outlet.stuck) = true,
            _ => {}
        }
        h.handle.review_paste(&id, None, false).unwrap();
        if case == "closed" {
            h.handle.review_close(&id, None).unwrap();
        }
        h.tick(&rig, ACTIVATE_WAIT_MS + PASTE_DELAY_MS);
        h.tick(&rig, RESTORE_DELAY_MS * 2);
        let calls = rig.outlet.calls();
        assert!(!calls.contains(&Out::Paste), "{case}: {calls:?}");
        assert_eq!(put_backs(&rig), 0, "{case}: {calls:?}");
        let copy = if case == "no access" {
            Out::Copy("w1.".into())
        } else {
            Out::CopyKeeping("w1.".into())
        };
        assert_eq!(
            calls[0], copy,
            "{case}: a plain copy when no paste can follow"
        );
        assert_eq!(
            rig.outlet.board.held(),
            Some((text("w1."), false)),
            "{case}: a plain copy"
        );
        h.handle.shutdown();
    }
}

#[test]
fn a_paste_over_an_empty_concealed_or_transient_clipboard_clears_it_at_the_delay() {
    let reads = [
        ("empty", None),
        ("concealed", Some(PasteboardRead::Concealed)),
        ("transient", Some(PasteboardRead::Transient)),
    ];
    for (case, read) in reads {
        let (rig, h) = started_over(
            &format!("put-back-clear-{case}"),
            with(AfterStop::Paste),
            read,
        );
        delivered(&rig, &h, 1);
        h.tick(&rig, PASTE_DELAY_MS);
        h.tick(&rig, RESTORE_DELAY_MS - 1);
        assert_eq!(put_backs(&rig), 0, "{case}: not before the delay");
        assert_eq!(rig.outlet.board.held(), Some((text("w1."), true)), "{case}");
        h.tick(&rig, 1);
        assert_eq!(
            rig.outlet.calls(),
            [
                Out::CopyKeeping("w1.".into()),
                Out::Paste,
                Out::PutBack(None)
            ],
            "{case}"
        );
        assert_eq!(rig.outlet.board.held(), None, "{case}");
        assert_eq!(
            rig.outlet.board.read().unwrap(),
            PasteboardRead::Empty,
            "{case}: cleared"
        );
        h.handle.shutdown();
    }
}

#[test]
fn a_paste_over_content_that_could_not_be_read_leaves_the_copy_instead_of_emptying() {
    let (rig, h) = started_over(
        "put-back-unreadable",
        with(AfterStop::Paste),
        Some(PasteboardRead::Empty),
    );
    delivered(&rig, &h, 1);
    h.tick(&rig, PASTE_DELAY_MS);
    let count = rig.outlet.board.change_count();
    h.tick(&rig, RESTORE_DELAY_MS - 1);
    assert!(
        !rig.outlet.calls().contains(&Out::LeftAsIs),
        "not before the delay"
    );
    h.tick(&rig, 1);
    assert_eq!(
        rig.outlet.calls(),
        [Out::CopyKeeping("w1.".into()), Out::Paste, Out::LeftAsIs]
    );
    assert_eq!(
        rig.outlet.board.held(),
        Some((text("w1."), true)),
        "never emptied"
    );
    assert_eq!(rig.outlet.board.change_count(), count, "nothing written");
    h.tick(&rig, RESTORE_DELAY_MS * 2);
    assert_eq!(rig.outlet.calls().len(), 3, "once");
    h.handle.shutdown();
    assert_eq!(rig.outlet.calls().len(), 3, "the shutdown adds nothing");
}

#[test]
fn a_copy_by_the_user_during_the_delay_is_left_alone() {
    for mine in [Some(text("Mine.")), None] {
        let read = mine.clone().map(copied);
        let name = format!("put-back-user-{}", mine.is_some());
        let (rig, h) = started_over(&name, with(AfterStop::Paste), read);
        delivered(&rig, &h, 1);
        h.tick(&rig, PASTE_DELAY_MS);
        h.tick(&rig, RESTORE_DELAY_MS / 2);
        let user = copied(text("Copied by the user."));
        rig.outlet.board.copy_elsewhere(user.clone());
        let count = rig.outlet.board.change_count();
        h.tick(&rig, RESTORE_DELAY_MS);
        assert_eq!(put_backs(&rig), 1, "{mine:?}: asked");
        assert_eq!(
            rig.outlet.board.read().unwrap(),
            user,
            "{mine:?}: untouched"
        );
        assert_eq!(
            rig.outlet.board.change_count(),
            count,
            "{mine:?}: nothing written"
        );
        h.handle.shutdown();
    }
}

#[test]
fn a_paste_from_the_list_leaves_nothing_on_the_clipboard() {
    let (rig, h) = started_over("put-back-list", with(AfterStop::Paste), None);
    let id = delivered(&rig, &h, 1);
    h.tick(&rig, PASTE_DELAY_MS);
    h.tick(&rig, RESTORE_DELAY_MS);
    assert_eq!(rig.outlet.board.held(), None, "the automatic paste");
    let before = rig.outlet.calls().len();
    h.handle.paste(&id).unwrap();
    h.tick(&rig, PASTE_DELAY_MS);
    h.tick(&rig, RESTORE_DELAY_MS - 1);
    assert_eq!(rig.outlet.board.held(), Some((text("w1."), true)));
    h.tick(&rig, 1);
    assert_eq!(
        rig.outlet.calls()[before..],
        [
            Out::CopyKeeping("w1.".into()),
            Out::Paste,
            Out::PutBack(None)
        ]
    );
    assert_eq!(rig.outlet.board.held(), None);
    h.handle.copy(&id).unwrap();
    assert_eq!(
        rig.outlet.board.held(),
        Some((text("w1."), false)),
        "the Copy button leaves a plain copy"
    );
    h.handle.shutdown();
}

#[test]
fn a_shutdown_puts_back_a_pasted_copy_at_once_and_leaves_one_not_pasted_plain() {
    // (case, ms from the paste to the shutdown, `None`: before the paste; the user copied)
    let cases = [
        ("not pasted", None, false),
        ("pasted", Some(0), false),
        (
            "just before the put-back",
            Some(RESTORE_DELAY_MS - 1),
            false,
        ),
        ("put back already", Some(RESTORE_DELAY_MS), false),
        ("copied since", Some(RESTORE_DELAY_MS / 2), true),
    ];
    for (case, since_paste, user) in cases {
        for mine in [Some(text("Mine.")), None] {
            let read = mine.clone().map(copied);
            let slug = case.replace(' ', "-");
            let name = format!("put-back-shutdown-{slug}-{}", mine.is_some());
            let (rig, h) = started_over(&name, with(AfterStop::Paste), read);
            delivered(&rig, &h, 1);
            if let Some(ms) = since_paste {
                h.tick(&rig, PASTE_DELAY_MS);
                h.tick(&rig, ms);
            }
            let user_copy = copied(text("Copied by the user."));
            if user {
                rig.outlet.board.copy_elsewhere(user_copy.clone());
            }
            h.handle.shutdown();
            let case = format!("{case}, {mine:?}");
            let board = &rig.outlet.board;
            assert_eq!(
                put_backs(&rig),
                usize::from(since_paste.is_some()),
                "{case}: once"
            );
            if user {
                assert_eq!(board.read().unwrap(), user_copy, "{case}: untouched");
            } else if since_paste.is_none() {
                assert_eq!(
                    board.held(),
                    Some((text("w1."), false)),
                    "{case}: a plain copy"
                );
            } else {
                assert_eq!(board.held(), mine.map(|mine| (mine, true)), "{case}");
            }
        }
    }
}

/// Gives the answer to the keys sent last once they were asked for, and waits for the controller
/// to have taken it.
fn answer(rig: &Rig, h: &Handle, keys: Out, result: anyhow::Result<()>) {
    wait_for("the keys", || rig.outlet.calls().last() == Some(&keys));
    assert!(rig.outlet.answer(result), "{keys:?} awaits its answer");
    h.tick(rig, 0);
}

fn prompt(h: &Handle, id: &str) -> bool {
    labels(&h.handle, id).contains(&tags::PROMPT.to_string())
}

#[test]
fn a_paste_answered_later_is_pasted_and_sent_only_from_its_answer_on() {
    let (rig, h) = started("answer-later", with(AfterStop::PasteAndSend), text("Mine."));
    *lock(&rig.outlet.answer_later) = true;
    let id = delivered(&rig, &h, 1);
    h.tick(&rig, PASTE_DELAY_MS);
    h.tick(&rig, KEYS_ANSWER_MS - 1);
    let paste = [Out::CopyKeeping("w1.".into()), Out::Paste];
    assert_eq!(
        rig.outlet.calls(),
        paste,
        "no Enter before the paste's answer"
    );
    assert!(!prompt(&h, &id), "not a prompt before the answer");
    answer(&rig, &h, Out::Paste, Ok(()));
    h.tick(&rig, SEND_DELAY_MS - 1);
    assert_eq!(
        rig.outlet.calls(),
        paste,
        "the Enter waits its delay from the answer"
    );
    h.tick(&rig, 1);
    wait_for("the Enter", || {
        rig.outlet.calls().last() == Some(&Out::Enter)
    });
    h.tick(&rig, KEYS_ANSWER_MS - 1);
    assert_eq!(put_backs(&rig), 0, "not while the Enter awaits its answer");
    assert!(!prompt(&h, &id), "the Enter is not answered yet");
    answer(&rig, &h, Out::Enter, Ok(()));
    assert!(prompt(&h, &id));
    h.tick(&rig, RESTORE_AFTER_SEND_MS - 1);
    assert_eq!(
        put_backs(&rig),
        0,
        "the put-back counts from the Enter's answer"
    );
    h.tick(&rig, 1);
    assert_eq!(put_backs(&rig), 1);
    assert!(rig.glances.notices().is_empty(), "a paste says nothing");
    h.handle.shutdown();
}

#[test]
fn an_answer_that_came_just_as_its_time_ran_out_still_counts() {
    let (rig, h) = started(
        "answer-at-limit",
        with(AfterStop::PasteAndSend),
        text("Mine."),
    );
    *lock(&rig.outlet.answer_later) = true;
    let id = delivered(&rig, &h, 1);
    h.tick(&rig, PASTE_DELAY_MS);
    h.tick(&rig, KEYS_ANSWER_MS - 1);
    *lock(&rig.outlet.answer_on_look) = Some(Ok(()));
    h.tick(&rig, 1);
    assert!(rig.glances.notices().is_empty(), "pasted, not failed");
    h.tick(&rig, SEND_DELAY_MS);
    answer(&rig, &h, Out::Enter, Ok(()));
    assert_eq!(
        rig.outlet.calls(),
        [Out::CopyKeeping("w1.".into()), Out::Paste, Out::Enter]
    );
    assert!(prompt(&h, &id));
    h.tick(&rig, RESTORE_AFTER_SEND_MS);
    assert_eq!(put_backs(&rig), 1);
    h.handle.shutdown();
}

#[test]
fn a_paste_dropped_or_unanswered_is_not_a_prompt_sends_no_enter_and_stays_copied() {
    for case in ["dropped", "unanswered"] {
        let name = format!("answer-{case}");
        let (rig, h) = started(&name, with(AfterStop::PasteAndSend), text("Mine."));
        *lock(&rig.outlet.answer_later) = true;
        let id = delivered(&rig, &h, 1);
        h.tick(&rig, PASTE_DELAY_MS);
        if case == "dropped" {
            answer(
                &rig,
                &h,
                Out::Paste,
                Err(anyhow::anyhow!("the portal refused")),
            );
        } else {
            wait_for("the paste", || {
                rig.outlet.calls().last() == Some(&Out::Paste)
            });
            h.tick(&rig, KEYS_ANSWER_MS - 1);
            assert!(rig.glances.notices().is_empty(), "{case}: still awaited");
            h.tick(&rig, 1);
        }
        wait_for("the failure", || rig.glances.notices() == [PASTE_FAILED]);
        // A late answer for keys no longer awaited changes nothing.
        if case == "unanswered" {
            assert!(rig.outlet.answer(Ok(())));
        }
        h.tick(&rig, RESTORE_AFTER_SEND_MS * 2);
        let calls = rig.outlet.calls();
        assert_eq!(
            calls,
            [Out::CopyKeeping("w1.".into()), Out::Paste],
            "{case}"
        );
        assert!(!prompt(&h, &id), "{case}");
        assert_eq!(
            rig.outlet.board.held(),
            Some((text("w1."), false)),
            "{case}: the text stays copied, no longer concealed"
        );
        assert_eq!(rig.glances.notices(), [PASTE_FAILED], "{case}: once");
        h.handle.shutdown();
    }
}

#[test]
fn a_wall_clock_jump_while_keys_are_awaited_never_fails_a_paste_that_may_still_go_out() {
    // (case, the jump of the wall clock alone, whether the keys are answered after it)
    for (case, jump, answered) in [
        ("suspend, then pasted", KEYS_ANSWER_MS * 100, true),
        (
            "step just past the limit, then pasted",
            KEYS_ANSWER_MS,
            true,
        ),
        ("suspend, never answered", KEYS_ANSWER_MS * 100, false),
    ] {
        let name = format!("answer-jump-{}", case.replace([' ', ','], "-"));
        let (rig, h) = started(&name, with(AfterStop::Paste), text("Mine."));
        *lock(&rig.outlet.answer_later) = true;
        let id = delivered(&rig, &h, 1);
        h.tick(&rig, PASTE_DELAY_MS);
        wait_for("the paste", || {
            rig.outlet.calls().last() == Some(&Out::Paste)
        });
        h.tick(&rig, 1);
        rig.clock.jump(jump);
        h.tick(&rig, 0);
        assert!(
            rig.glances.notices().is_empty(),
            "{case}: not failed while the system may still send the keys"
        );
        if answered {
            answer(&rig, &h, Out::Paste, Ok(()));
            assert!(prompt(&h, &id), "{case}: pasted");
            h.tick(&rig, RESTORE_DELAY_MS);
            assert_eq!(put_backs(&rig), 1, "{case}");
            assert!(
                rig.glances.notices().is_empty(),
                "{case}: a paste says nothing"
            );
        } else {
            h.tick(&rig, KEYS_ANSWER_MS - 2);
            assert!(
                rig.glances.notices().is_empty(),
                "{case}: 1 ms before the limit"
            );
            h.tick(&rig, 1);
            wait_for("the failure", || rig.glances.notices() == [PASTE_FAILED]);
            assert!(!prompt(&h, &id), "{case}");
        }
        h.handle.shutdown();
    }
}

#[test]
fn a_paste_from_review_ends_as_its_answer_says() {
    for ok in [true, false] {
        let (rig, h) = started(
            &format!("answer-review-{ok}"),
            with(AfterStop::Review),
            text("Mine."),
        );
        *lock(&rig.outlet.answer_later) = true;
        let id = rig.dictate(&h.handle, &one(1));
        wait_state(&h.handle, &id, State::Done);
        h.handle.review_paste(&id, None, false).unwrap();
        h.tick(&rig, PASTE_DELAY_MS);
        h.tick(&rig, PASTE_DELAY_MS);
        wait_for("the paste", || {
            rig.outlet.calls().last() == Some(&Out::Paste)
        });
        let pasting = h.handle.snapshot().review.map(|r| r.state);
        assert_eq!(pasting, Some(ReviewState::Pasting { send: false }), "{ok}");
        let result = if ok {
            Ok(())
        } else {
            Err(anyhow::anyhow!("dropped"))
        };
        answer(&rig, &h, Out::Paste, result);
        let review = h.handle.snapshot().review.map(|r| r.state);
        if ok {
            assert_eq!(review, None, "pasted: the review closes");
        } else {
            assert!(matches!(
                review,
                Some(ReviewState::Failed(ReviewFailure::Failed(_)))
            ));
        }
        assert_eq!(prompt(&h, &id), ok);
        h.handle.shutdown();
    }
}

#[test]
fn an_enter_that_fails_after_the_paste_leaves_the_text_pasted_and_offers_no_second_paste() {
    for review in [false, true] {
        for how in ["refused at once", "refused later", "unanswered"] {
            let case = format!("review {review}, {how}");
            let name = format!("enter-failed-{review}-{}", how.replace(' ', "-"));
            let after = if review {
                AfterStop::Review
            } else {
                AfterStop::PasteAndSend
            };
            let (rig, h) = started(&name, with(after), text("Mine."));
            let id = if review {
                let id = rig.dictate(&h.handle, &one(1));
                wait_state(&h.handle, &id, State::Done);
                h.handle.review_paste(&id, None, true).unwrap();
                id
            } else {
                delivered(&rig, &h, 1)
            };
            h.tick(&rig, PASTE_DELAY_MS);
            wait_for("the paste", || rig.outlet.calls().contains(&Out::Paste));
            match how {
                "refused at once" => {
                    *lock(&rig.outlet.failing) = true;
                    h.tick(&rig, SEND_DELAY_MS);
                    *lock(&rig.outlet.failing) = false;
                }
                "refused later" => {
                    *lock(&rig.outlet.answer_later) = true;
                    h.tick(&rig, SEND_DELAY_MS);
                    answer(&rig, &h, Out::Enter, Err(anyhow::anyhow!("too late")));
                }
                _ => {
                    *lock(&rig.outlet.answer_later) = true;
                    h.tick(&rig, SEND_DELAY_MS);
                    wait_for("the Enter", || {
                        rig.outlet.calls().last() == Some(&Out::Enter)
                    });
                    h.tick(&rig, KEYS_ANSWER_MS - 1);
                    assert!(rig.glances.notices().is_empty(), "{case}: still awaited");
                    h.tick(&rig, 1);
                }
            }
            wait_for("the notice", || !rig.glances.notices().is_empty());
            assert_eq!(rig.glances.notices(), [ENTER_FAILED], "{case}: not failed");
            let detail = match lock(&rig.glances.0).last() {
                Some(Glance::Notice(notice)) => notice.detail.clone(),
                _ => None,
            };
            assert!(detail.is_some(), "{case}: the system's reason");
            assert!(prompt(&h, &id), "{case}: pasted, so a prompt");
            assert_eq!(h.handle.snapshot().review, None, "{case}: closed as pasted");
            if review {
                assert_eq!(
                    h.handle.review_paste(&id, None, false),
                    Err(Error::NoReview(id.clone())),
                    "{case}: no second paste"
                );
            }
            h.tick(&rig, RESTORE_AFTER_SEND_MS * 2);
            let pastes = rig
                .outlet
                .calls()
                .iter()
                .filter(|c| **c == Out::Paste)
                .count();
            assert_eq!(pastes, 1, "{case}");
            assert_eq!(put_backs(&rig), 1, "{case}: as after a paste");
            assert_eq!(
                rig.outlet.board.held(),
                Some((text("Mine."), true)),
                "{case}"
            );
            h.handle.shutdown();
        }
    }
}

/// Where the paste and send of a first dictation stands when a second one is transcribed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FirstAt {
    /// Copied, its paste keys not yet due.
    Paste,
    /// Pasted, its Enter not yet due.
    Enter,
    /// Its paste keys sent, their answer not yet come.
    Answer,
}

/// Records piece `piece` and waits for the controller to have handed it over or queued it.
fn transcribed(rig: &Rig, h: &Handle, piece: u32) -> String {
    let id = rig.dictate(&h.handle, &one(piece));
    wait_state(&h.handle, &id, State::Done);
    h.tick(rig, 0);
    id
}

#[test]
fn a_second_dictation_waits_for_the_paste_and_send_under_way_and_both_go_whole() {
    for at in [FirstAt::Paste, FirstAt::Enter, FirstAt::Answer] {
        let (rig, h) = started(
            &format!("queued-{at:?}"),
            with(AfterStop::PasteAndSend),
            text("Mine."),
        );
        let later = at == FirstAt::Answer;
        *lock(&rig.outlet.answer_later) = later;
        let first = delivered(&rig, &h, 1);
        if at != FirstAt::Paste {
            h.tick(&rig, PASTE_DELAY_MS);
            wait_for("the first paste", || {
                rig.outlet.calls().last() == Some(&Out::Paste)
            });
        }
        let second = transcribed(&rig, &h, 2);
        let first_copy = [Out::CopyKeeping("w1.".into())];
        let so_far = rig.outlet.calls();
        assert_eq!(
            so_far[..1],
            first_copy,
            "{at:?}: the second is not copied over the first"
        );
        assert!(!so_far.contains(&Out::CopyKeeping("w2.".into())), "{at:?}");
        if at == FirstAt::Paste {
            h.tick(&rig, PASTE_DELAY_MS);
        }
        if later {
            answer(&rig, &h, Out::Paste, Ok(()));
        }
        h.tick(&rig, SEND_DELAY_MS);
        if later {
            answer(&rig, &h, Out::Enter, Ok(()));
        }
        wait_for("the second copy", || {
            rig.outlet.calls().contains(&Out::CopyKeeping("w2.".into()))
        });
        h.tick(&rig, PASTE_DELAY_MS);
        if later {
            answer(&rig, &h, Out::Paste, Ok(()));
        }
        h.tick(&rig, SEND_DELAY_MS);
        if later {
            answer(&rig, &h, Out::Enter, Ok(()));
        }
        h.tick(&rig, RESTORE_AFTER_SEND_MS);
        assert_eq!(
            rig.outlet.calls(),
            [
                Out::CopyKeeping("w1.".into()),
                Out::Paste,
                Out::Enter,
                Out::CopyKeeping("w2.".into()),
                Out::Paste,
                Out::Enter,
                Out::PutBack(Some(text("Mine."))),
            ],
            "{at:?}: each sent on its own, then the clipboard back once"
        );
        assert!(prompt(&h, &first), "{at:?}: the first is stamped too");
        assert!(prompt(&h, &second), "{at:?}");
        assert!(rig.glances.notices().is_empty(), "{at:?}: nothing failed");
        h.handle.shutdown();
    }
}

#[test]
fn a_second_dictation_waits_for_a_first_paste_that_turns_out_not_to_go() {
    let (rig, h) = started("queued-turned-away", with(AfterStop::Paste), text("Mine."));
    delivered(&rig, &h, 1);
    transcribed(&rig, &h, 2);
    assert_eq!(
        rig.outlet.calls(),
        [Out::CopyKeeping("w1.".into())],
        "the second waits"
    );
    *lock(&rig.outlet.frontmost) = Some(AppId::bundle("com.example.Other"));
    h.tick(&rig, PASTE_DELAY_MS);
    assert_eq!(
        rig.glances.notices(),
        [COPIED, COPIED],
        "each says it was only copied"
    );
    let calls = rig.outlet.calls();
    assert_eq!(calls[0], Out::CopyKeeping("w1.".into()));
    assert!(
        !calls.contains(&Out::Paste),
        "nothing goes to the other app"
    );
    assert_eq!(
        calls.last(),
        Some(&Out::Copy("w2.".into())),
        "the second is handed over once the first ended: {calls:?}"
    );
    h.handle.shutdown();
}
