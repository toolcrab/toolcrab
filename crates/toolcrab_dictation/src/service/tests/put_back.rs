//! What the clipboard held before a dictation's copy goes back once its text was pasted, and
//! only then.

use toolcrab_platform::PasteboardContent;

use super::*;
use crate::service::review::{ACTIVATE_WAIT_MS, SEND_DELAY_MS};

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

/// A rig whose front app is the terminal, pasting allowed, `mine` on the clipboard, started
/// with `settings`.
fn started(name: &str, settings: DictationSettings, mine: PasteboardContent) -> (Rig, Handle) {
    let rig = rig(name);
    rig.install();
    *lock(&rig.outlet.frontmost) = Some(term());
    *lock(&rig.outlet.can_paste) = true;
    *lock(&rig.outlet.board) = Some(mine);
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
        let mut since_paste = 0;
        if send {
            h.tick(&rig, SEND_DELAY_MS);
            since_paste = SEND_DELAY_MS;
            want.push(Out::Enter);
        }
        h.tick(&rig, RESTORE_DELAY_MS - since_paste - 1);
        assert_eq!(rig.outlet.calls(), want, "{after:?}: not before the delay");
        assert_eq!(*lock(&rig.outlet.board), Some(text("w1.")));
        h.tick(&rig, 1);
        want.push(Out::PutBack(mine.clone()));
        assert_eq!(rig.outlet.calls(), want, "{after:?}: at the delay");
        assert_eq!(*lock(&rig.outlet.board), Some(mine), "{after:?}");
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
        assert_eq!(*lock(&rig.outlet.board), Some(text("w1.")), "{case}");
        h.handle.shutdown();
    }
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
    assert_eq!(*lock(&rig.outlet.board), Some(text("w1.")));

    // The next paste does not put back the content of the failed one.
    delivered(&rig, &h, 2);
    h.tick(&rig, PASTE_DELAY_MS);
    h.tick(&rig, RESTORE_DELAY_MS);
    assert_eq!(
        rig.outlet.calls()[1..],
        [
            Out::CopyKeeping("w2.".into()),
            Out::Paste,
            Out::PutBack(text("w1."))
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
            Out::PutBack(text("Mine.")),
        ]
    );
    assert_eq!(*lock(&rig.outlet.board), Some(text("Mine.")));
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
    h.handle.shutdown();
}

#[test]
fn a_paste_from_review_puts_back_after_its_enter() {
    let (rig, h) = started("put-back-review", with(AfterStop::Review), text("Mine."));
    let id = rig.dictate(&h.handle, &one(1));
    wait_state(&h.handle, &id, State::Done);
    *lock(&rig.outlet.toolcrab_active) = true;
    h.handle.review_paste(&id, None, true).unwrap();
    h.tick(&rig, PASTE_DELAY_MS);
    h.tick(&rig, PASTE_DELAY_MS);
    h.tick(&rig, SEND_DELAY_MS);
    assert_eq!(h.handle.snapshot().review, None, "pasted and sent");
    h.tick(&rig, RESTORE_DELAY_MS - 1);
    assert_eq!(put_backs(&rig), 0, "not before the delay after the Enter");
    h.tick(&rig, 1);
    assert_eq!(
        rig.outlet.calls(),
        [
            Out::CopyKeeping("w1.".into()),
            Out::Activate(term()),
            Out::Paste,
            Out::Enter,
            Out::PutBack(text("Mine.")),
        ]
    );
    h.handle.shutdown();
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
        assert_eq!(*lock(&rig.outlet.board), Some(text("w1.")), "{case}");
        h.handle.shutdown();
    }
}
