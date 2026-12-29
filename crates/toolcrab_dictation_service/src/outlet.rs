//! Where a finished dictation's text goes: the system pasteboard and the app in front, behind a
//! trait so the service is tested against a fake.

use anyhow::Result;
use toolcrab_platform::keeper;
pub use toolcrab_platform::keeper::Kept;
use toolcrab_platform::{AppId, Capability, KeysDone, Pasteboard};

use super::deliver::Moment;

/// The system as delivery sees it. Not for the main thread ([`Self::frontmost`] talks to the X
/// server on Linux).
pub trait Outlet: Send {
    /// The app in front now; `None` when unknown.
    fn frontmost(&self) -> Option<AppId>;
    /// Toolcrab itself is the active app.
    fn toolcrab_active(&self) -> bool;
    /// This session offers sending the paste keys and the user allowed it.
    fn can_paste(&self) -> bool;
    /// This session offers sending the paste keys at all, allowed or not.
    fn paste_offered(&self) -> bool {
        true
    }
    /// Puts `text` on the pasteboard as plain text.
    fn copy(&self, text: &str) -> Result<()>;
    /// [`Self::copy`] before a paste, marked concealed so no clipboard history records it; also
    /// keeps what the pasteboard held before, to [`Self::put_back`] once pasted.
    fn copy_keeping(&self, text: &str) -> Result<Kept>;
    /// Unless the pasteboard changed since the copy of `kept`: writes what it held before back,
    /// marked concealed, or clears it when it held nothing to keep (empty, concealed, transient);
    /// leaves the copy when what it held could not be read ([`keeper::Earlier::Unreadable`]).
    fn put_back(&self, kept: Kept) -> Result<()>;
    /// No paste follows the copy of `kept`: writes its text again as a plain copy, unless the
    /// pasteboard changed since.
    fn unconceal(&self, kept: &Kept) -> Result<()>;
    /// Sends the paste keys to the app in front; `done` is told whether they went out, before
    /// this returns or later from another thread.
    fn paste(&self, done: KeysDone);
    /// This session brings another app to the front ([`Self::activate`]).
    fn activate_offered(&self) -> bool {
        true
    }
    /// The review panel can show in this session ([`Capability::OverlayWindows`]).
    fn panel_offered(&self) -> bool {
        true
    }
    /// Asks the system to bring `app` to the front; it may land a moment later.
    fn activate(&self, app: &AppId) -> Result<()>;
    /// `app` runs now with a window to bring forward ([`toolcrab_platform::running_apps`]).
    fn running(&self, app: &AppId) -> bool;
    /// Sends Enter to the app in front, as [`Self::paste`] sends the paste keys.
    fn press_enter(&self, done: KeysDone);

    /// The three facts [`crate::deliver::decide`] needs, read now.
    fn moment(&self) -> Moment {
        Moment {
            frontmost: self.frontmost(),
            toolcrab_active: self.toolcrab_active(),
            can_paste: self.can_paste(),
        }
    }
}

/// The real system, through [`toolcrab_platform`].
pub struct SystemOutlet {
    pasteboard: Box<dyn Pasteboard>,
}

impl SystemOutlet {
    pub fn new() -> Result<Self> {
        Ok(Self {
            pasteboard: toolcrab_platform::system_pasteboard()?,
        })
    }
}

impl Outlet for SystemOutlet {
    fn frontmost(&self) -> Option<AppId> {
        toolcrab_platform::frontmost_app()
    }

    fn toolcrab_active(&self) -> bool {
        toolcrab_platform::this_app_is_active()
    }

    fn can_paste(&self) -> bool {
        self.paste_offered() && toolcrab_platform::accessibility_granted()
    }

    fn paste_offered(&self) -> bool {
        toolcrab_platform::capabilities().offers(Some(Capability::SyntheticPaste))
    }

    fn copy(&self, text: &str) -> Result<()> {
        self.pasteboard.write_text(text, false)
    }

    fn copy_keeping(&self, text: &str) -> Result<Kept> {
        keeper::copy_keeping(self.pasteboard.as_ref(), text)
    }

    fn put_back(&self, kept: Kept) -> Result<()> {
        keeper::put_back(self.pasteboard.as_ref(), &kept)
    }

    fn unconceal(&self, kept: &Kept) -> Result<()> {
        keeper::unconceal(self.pasteboard.as_ref(), kept)
    }

    fn paste(&self, done: KeysDone) {
        toolcrab_platform::paste_into_frontmost_then(done);
    }

    fn activate_offered(&self) -> bool {
        toolcrab_platform::capabilities().offers(Some(Capability::AppActivation))
    }

    fn panel_offered(&self) -> bool {
        toolcrab_platform::capabilities().offers(Some(Capability::OverlayWindows))
    }

    fn activate(&self, app: &AppId) -> Result<()> {
        toolcrab_platform::activate_app(app)
    }

    fn running(&self, app: &AppId) -> bool {
        toolcrab_platform::running_apps()
            .iter()
            .any(|running| running.app_id.as_ref() == Some(app))
    }

    fn press_enter(&self, done: KeysDone) {
        toolcrab_platform::press_enter_then(done);
    }
}

#[cfg(test)]
pub(crate) use fake::Call;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use fake::FakeOutlet;

#[cfg(any(test, feature = "test-support"))]
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "with `test-support` alone nothing reads the recorded calls; only the tests of this crate do"
    )
)]
mod fake {
    use std::sync::{Arc, Mutex};

    use anyhow::{Result, bail};
    use toolcrab_platform::keeper::{self, Board, Earlier, Kept};
    use toolcrab_platform::{AppId, KeysDone, Pasteboard, PasteboardContent};

    use super::Outlet;

    /// What the service asked of a `FakeOutlet`.
    #[derive(Debug, Clone, PartialEq)]
    pub(crate) enum Call {
        Copy(String),
        CopyKeeping(String),
        /// What goes back; `None`: the pasteboard is cleared.
        PutBack(Option<PasteboardContent>),
        /// The put-back left the copy: what the pasteboard held was unreadable.
        LeftAsIs,
        Paste,
        Activate(AppId),
        Enter,
    }

    /// An outlet whose facts the test sets and which records copies and pastes, over the real
    /// keeping and putting back and an in-memory `Board`; clones share them.
    #[derive(Clone, Default)]
    pub(crate) struct FakeOutlet {
        pub frontmost: Arc<Mutex<Option<AppId>>>,
        pub toolcrab_active: Arc<Mutex<bool>>,
        pub can_paste: Arc<Mutex<bool>>,
        /// Copy and paste fail while set.
        pub failing: Arc<Mutex<bool>>,
        /// A paste fails with `PasteIntoElevated` while set.
        pub elevated: Arc<Mutex<bool>>,
        /// `activate_offered` is false while set (Wayland).
        pub no_activation: Arc<Mutex<bool>>,
        /// `panel_offered` is false while set (KDE, sway).
        pub no_panel: Arc<Mutex<bool>>,
        /// An activation fails and no app runs while set: the app is gone.
        pub gone: Arc<Mutex<bool>>,
        /// An activation is taken but the app stays in the back while set; else it comes to
        /// the front at once and Toolcrab is no longer active.
        pub stuck: Arc<Mutex<bool>>,
        pub board: Arc<Board>,
        pub calls: Arc<Mutex<Vec<Call>>>,
        /// The keys are answered later, by `answer`, while set (the Linux portal); else at once.
        pub answer_later: Arc<Mutex<bool>>,
        /// Given as `answer` the next time the front app is asked for, while set: the answer
        /// comes just as the controller looks at a step that is due.
        pub answer_on_look: Arc<Mutex<Option<Result<()>>>>,
        /// The answers still to give, oldest first.
        answers: Arc<Mutex<Vec<KeysDone>>>,
    }

    impl FakeOutlet {
        pub(crate) fn calls(&self) -> Vec<Call> {
            self.calls.lock().unwrap().clone()
        }

        fn call(&self, call: Call) -> Result<()> {
            if *self.failing.lock().unwrap() {
                bail!("the fake outlet fails");
            }
            self.calls.lock().unwrap().push(call);
            Ok(())
        }

        /// Gives the oldest answer still held (`answer_later`); whether one was held.
        pub(crate) fn answer(&self, result: Result<()>) -> bool {
            let mut answers = self.answers.lock().unwrap();
            if answers.is_empty() {
                return false;
            }
            let done = answers.remove(0);
            drop(answers);
            done(result);
            true
        }

        fn keys(&self, result: Result<()>, done: KeysDone) {
            if result.is_ok() && *self.answer_later.lock().unwrap() {
                self.answers.lock().unwrap().push(done);
            } else {
                done(result);
            }
        }
    }

    impl Outlet for FakeOutlet {
        fn frontmost(&self) -> Option<AppId> {
            if let Some(result) = self.answer_on_look.lock().unwrap().take() {
                self.answer(result);
            }
            self.frontmost.lock().unwrap().clone()
        }

        fn toolcrab_active(&self) -> bool {
            *self.toolcrab_active.lock().unwrap()
        }

        fn can_paste(&self) -> bool {
            *self.can_paste.lock().unwrap()
        }

        fn copy(&self, text: &str) -> Result<()> {
            self.call(Call::Copy(text.to_string()))?;
            self.board.write_text(text, false)
        }

        fn copy_keeping(&self, text: &str) -> Result<Kept> {
            self.call(Call::CopyKeeping(text.to_string()))?;
            keeper::copy_keeping(self.board.as_ref(), text)
        }

        fn put_back(&self, kept: Kept) -> Result<()> {
            self.call(match kept.earlier() {
                Earlier::Content(content, _) => Call::PutBack(Some(content.clone())),
                Earlier::Nothing => Call::PutBack(None),
                Earlier::Unreadable => Call::LeftAsIs,
            })?;
            keeper::put_back(self.board.as_ref(), &kept)
        }

        fn unconceal(&self, kept: &Kept) -> Result<()> {
            keeper::unconceal(self.board.as_ref(), kept)
        }

        fn paste(&self, done: KeysDone) {
            let result = if *self.elevated.lock().unwrap() {
                Err(toolcrab_platform::PasteIntoElevated.into())
            } else {
                self.call(Call::Paste)
            };
            self.keys(result, done);
        }

        fn activate_offered(&self) -> bool {
            !*self.no_activation.lock().unwrap()
        }

        fn panel_offered(&self) -> bool {
            !*self.no_panel.lock().unwrap()
        }

        fn activate(&self, app: &AppId) -> Result<()> {
            if *self.gone.lock().unwrap() {
                bail!("{app} is not running");
            }
            self.call(Call::Activate(app.clone()))?;
            if !*self.stuck.lock().unwrap() {
                *self.frontmost.lock().unwrap() = Some(app.clone());
                *self.toolcrab_active.lock().unwrap() = false;
            }
            Ok(())
        }

        fn running(&self, _: &AppId) -> bool {
            !*self.gone.lock().unwrap()
        }

        fn press_enter(&self, done: KeysDone) {
            self.keys(self.call(Call::Enter), done);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deliver::{Delivery, decide};
    use crate::dictation::State;
    use crate::testing::in_state;

    #[test]
    fn the_fake_reports_its_facts_and_records_calls_in_order() {
        let fake = FakeOutlet::default();
        let app = AppId::bundle("com.apple.TextEdit");
        *fake.frontmost.lock().unwrap() = Some(app.clone());
        *fake.can_paste.lock().unwrap() = true;
        let outlet: Box<dyn Outlet> = Box::new(fake.clone());
        let mut d = in_state(State::Done);
        d.text = "Hi.".into();
        assert_eq!(
            decide(&d, true, true, &outlet.moment()),
            Delivery::CopyAndPaste
        );
        outlet.copy("Hi.").unwrap();
        assert!(answered(|done| outlet.paste(done)).is_ok());
        assert_eq!(fake.calls(), [Call::Copy("Hi.".into()), Call::Paste]);
        *fake.toolcrab_active.lock().unwrap() = true;
        assert_eq!(decide(&d, true, true, &outlet.moment()), Delivery::Copy);
        *fake.failing.lock().unwrap() = true;
        assert!(outlet.copy("x").is_err() && answered(|done| outlet.paste(done)).is_err());
        assert_eq!(fake.calls().len(), 2, "failed calls are not recorded");
    }

    /// What `send` told its `done`, which it must tell before returning.
    fn answered(send: impl FnOnce(KeysDone)) -> Result<()> {
        let (reply, answer) = std::sync::mpsc::channel();
        send(Box::new(move |result| reply.send(result).unwrap()));
        answer.try_recv().expect("answered at once")
    }

    #[test]
    fn keys_answered_later_wait_for_the_answer_and_a_failure_is_told_at_once() {
        let fake = FakeOutlet::default();
        *fake.answer_later.lock().unwrap() = true;
        let (reply, answer) = std::sync::mpsc::channel();
        let sent = reply.clone();
        fake.paste(Box::new(move |result| sent.send(result).unwrap()));
        assert!(answer.try_recv().is_err(), "not answered yet");
        assert!(fake.answer(Err(anyhow::anyhow!("dropped"))));
        assert!(answer.try_recv().unwrap().is_err());
        assert!(!fake.answer(Ok(())), "nothing more held");
        *fake.failing.lock().unwrap() = true;
        fake.press_enter(Box::new(move |result| reply.send(result).unwrap()));
        assert!(answer.try_recv().unwrap().is_err(), "a failure is not held");
    }
}
