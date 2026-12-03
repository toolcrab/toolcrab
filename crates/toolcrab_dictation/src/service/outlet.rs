//! Where a finished dictation's text goes: the system pasteboard and the app in front, behind
//! a trait so the service is tested against `FakeOutlet`.

use std::sync::Mutex;

use anyhow::Result;
use toolcrab_platform::{
    AppId, Capability, Pasteboard, PasteboardContent, PasteboardRead, RichText,
};

use super::deliver::Moment;

/// The system as delivery sees it. Not for the main thread (`frontmost` talks to the X server
/// on Linux).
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
    /// `copy` before a paste: also returns what the pasteboard held before, to `put_back` once
    /// pasted; `None` when nothing could be kept (empty, concealed, transient, unreadable).
    fn copy_keeping(&self, text: &str) -> Result<Option<Kept>>;
    /// Writes `kept` back, marked concealed, unless the pasteboard changed since its copy.
    fn put_back(&self, kept: Kept) -> Result<()>;
    /// Sends the paste keys to the app in front.
    fn paste(&self) -> Result<()>;
    /// This session brings another app to the front (`activate`).
    fn activate_offered(&self) -> bool {
        true
    }
    /// Asks the system to bring `app` to the front; it may land a moment later.
    fn activate(&self, app: &AppId) -> Result<()>;
    /// `app` runs now with a window to bring forward (`toolcrab_platform::running_apps`).
    fn running(&self, app: &AppId) -> bool;
    /// Sends Enter to the app in front, as `paste` sends the paste keys.
    fn press_enter(&self) -> Result<()>;

    /// The three facts `deliver::decide` needs, read now.
    fn moment(&self) -> Moment {
        Moment {
            frontmost: self.frontmost(),
            toolcrab_active: self.toolcrab_active(),
            can_paste: self.can_paste(),
        }
    }
}

/// What the pasteboard held before a copy for a paste.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    content: PasteboardContent,
    rich: RichText,
    /// `Pasteboard::change_count` right before that copy.
    found: i64,
    /// `Pasteboard::change_count` right after that copy.
    count: i64,
}

impl Kept {
    /// What goes back after `newer`, a later copy for a paste made before this one was put
    /// back: this content while the pasteboard did not change between the two copies (it held
    /// this copy's dictation text), else what `newer` kept (the user copied in between).
    pub fn carried_over(self, newer: Kept) -> Kept {
        if newer.found != self.count {
            return newer;
        }
        Kept {
            found: newer.found,
            count: newer.count,
            ..self
        }
    }
}

/// The keeping and putting back of `SystemOutlet`, over any pasteboard.
#[derive(Default)]
struct Keeper {
    /// The last content put back, with the change count right after: it reads as concealed
    /// then, so the next copy takes it from here while the pasteboard has not changed.
    last_put_back: Option<Kept>,
}

impl Keeper {
    fn copy_keeping(&mut self, pasteboard: &dyn Pasteboard, text: &str) -> Result<Option<Kept>> {
        let found = pasteboard.change_count();
        let ours = self
            .last_put_back
            .as_ref()
            .is_some_and(|put| put.count == found);
        let read = if ours {
            None
        } else {
            match pasteboard.read() {
                Ok(PasteboardRead::Content { content, rich, .. }) => Some((content, rich)),
                Ok(_) => None,
                Err(error) => {
                    log::warn!("the clipboard is not kept for after the paste: {error:#}");
                    None
                }
            }
        };
        write_text(pasteboard, text)?;
        let earlier = match self.last_put_back.take() {
            Some(put) if ours => Some((put.content, put.rich)),
            _ => read,
        };
        let count = pasteboard.change_count();
        Ok(earlier.map(|(content, rich)| Kept {
            content,
            rich,
            found,
            count,
        }))
    }

    fn put_back(&mut self, pasteboard: &dyn Pasteboard, kept: Kept) -> Result<()> {
        if pasteboard.change_count() != kept.count {
            return Ok(());
        }
        pasteboard.write(&kept.content, &kept.rich, true)?;
        self.last_put_back = Some(Kept {
            count: pasteboard.change_count(),
            ..kept
        });
        Ok(())
    }
}

fn write_text(pasteboard: &dyn Pasteboard, text: &str) -> Result<()> {
    let content = PasteboardContent::Text(text.to_string());
    pasteboard.write(&content, &RichText::default(), false)
}

/// The real system, through `toolcrab_platform`.
pub struct SystemOutlet {
    pasteboard: Box<dyn Pasteboard>,
    keeper: Mutex<Keeper>,
}

impl SystemOutlet {
    pub fn new() -> Result<Self> {
        Ok(Self {
            pasteboard: toolcrab_platform::system_pasteboard()?,
            keeper: Mutex::default(),
        })
    }

    fn keeper(&self) -> std::sync::MutexGuard<'_, Keeper> {
        self.keeper
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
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
        write_text(self.pasteboard.as_ref(), text)
    }

    fn copy_keeping(&self, text: &str) -> Result<Option<Kept>> {
        self.keeper().copy_keeping(self.pasteboard.as_ref(), text)
    }

    fn put_back(&self, kept: Kept) -> Result<()> {
        self.keeper().put_back(self.pasteboard.as_ref(), kept)
    }

    fn paste(&self) -> Result<()> {
        toolcrab_platform::paste_into_frontmost()
    }

    fn activate_offered(&self) -> bool {
        toolcrab_platform::capabilities().offers(Some(Capability::AppActivation))
    }

    fn activate(&self, app: &AppId) -> Result<()> {
        toolcrab_platform::activate_app(app)
    }

    fn running(&self, app: &AppId) -> bool {
        toolcrab_platform::running_apps()
            .iter()
            .any(|running| running.app_id.as_ref() == Some(app))
    }

    fn press_enter(&self) -> Result<()> {
        toolcrab_platform::press_enter()
    }
}

#[cfg(test)]
pub(crate) use fake::{Call, FakeOutlet};

#[cfg(test)]
mod fake {
    use std::sync::{Arc, Mutex};

    use anyhow::{Result, bail};
    use toolcrab_platform::{AppId, PasteboardContent, RichText};

    use super::{Kept, Outlet};

    /// What the service asked of a `FakeOutlet`.
    #[derive(Debug, Clone, PartialEq)]
    pub(crate) enum Call {
        Copy(String),
        CopyKeeping(String),
        PutBack(PasteboardContent),
        Paste,
        Activate(AppId),
        Enter,
    }

    /// An outlet whose facts the test sets and which records copies and pastes; clones share
    /// them.
    #[derive(Clone, Default)]
    pub(crate) struct FakeOutlet {
        pub frontmost: Arc<Mutex<Option<AppId>>>,
        pub toolcrab_active: Arc<Mutex<bool>>,
        pub can_paste: Arc<Mutex<bool>>,
        /// Copy and paste fail while set.
        pub failing: Arc<Mutex<bool>>,
        /// `activate_offered` is false while set (Wayland).
        pub no_activation: Arc<Mutex<bool>>,
        /// An activation fails and no app runs while set: the app is gone.
        pub gone: Arc<Mutex<bool>>,
        /// An activation is taken but the app stays in the back while set; else it comes to
        /// the front at once and Toolcrab is no longer active.
        pub stuck: Arc<Mutex<bool>>,
        /// What the pasteboard holds: `None` keeps nothing. Copies and put-backs replace it.
        pub board: Arc<Mutex<Option<PasteboardContent>>>,
        pub calls: Arc<Mutex<Vec<Call>>>,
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
    }

    impl Outlet for FakeOutlet {
        fn frontmost(&self) -> Option<AppId> {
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
            *self.board.lock().unwrap() = Some(PasteboardContent::Text(text.to_string()));
            Ok(())
        }

        fn copy_keeping(&self, text: &str) -> Result<Option<Kept>> {
            self.call(Call::CopyKeeping(text.to_string()))?;
            let text = PasteboardContent::Text(text.to_string());
            let earlier = self.board.lock().unwrap().replace(text);
            Ok(earlier.map(|content| Kept {
                content,
                rich: RichText::default(),
                found: 0,
                count: 0,
            }))
        }

        fn put_back(&self, kept: Kept) -> Result<()> {
            self.call(Call::PutBack(kept.content.clone()))?;
            *self.board.lock().unwrap() = Some(kept.content);
            Ok(())
        }

        fn paste(&self) -> Result<()> {
            self.call(Call::Paste)
        }

        fn activate_offered(&self) -> bool {
            !*self.no_activation.lock().unwrap()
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

        fn press_enter(&self) -> Result<()> {
            self.call(Call::Enter)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use anyhow::bail;

    use super::*;
    use crate::service::deliver::{Delivery, decide};
    use crate::service::dictation::State;
    use crate::service::dictation::tests::in_state;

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
        outlet.paste().unwrap();
        assert_eq!(fake.calls(), [Call::Copy("Hi.".into()), Call::Paste]);
        *fake.toolcrab_active.lock().unwrap() = true;
        assert_eq!(decide(&d, true, true, &outlet.moment()), Delivery::Copy);
        *fake.failing.lock().unwrap() = true;
        assert!(outlet.copy("x").is_err() && outlet.paste().is_err());
        assert_eq!(fake.calls().len(), 2, "failed calls are not recorded");
    }

    /// A pasteboard in memory: a write bumps the count and reads back as written (concealed
    /// as `Concealed`); `copy_elsewhere` is another app's copy.
    #[derive(Default)]
    struct Board {
        count: Mutex<i64>,
        now: Mutex<Option<Result<PasteboardRead, String>>>,
        writes: Mutex<Vec<(PasteboardContent, RichText, bool)>>,
        failing: Mutex<bool>,
    }

    impl Board {
        fn holding(read: PasteboardRead) -> Self {
            let board = Self::default();
            *board.now.lock().unwrap() = Some(Ok(read));
            board
        }

        fn copy_elsewhere(&self, read: PasteboardRead) {
            *self.count.lock().unwrap() += 1;
            *self.now.lock().unwrap() = Some(Ok(read));
        }

        fn writes(&self) -> Vec<(PasteboardContent, RichText, bool)> {
            self.writes.lock().unwrap().clone()
        }
    }

    impl Pasteboard for Board {
        fn change_count(&self) -> i64 {
            *self.count.lock().unwrap()
        }

        fn read(&self) -> Result<PasteboardRead> {
            match self.now.lock().unwrap().clone() {
                Some(Ok(read)) => Ok(read),
                Some(Err(error)) => bail!(error),
                None => Ok(PasteboardRead::Empty),
            }
        }

        fn write(
            &self,
            content: &PasteboardContent,
            rich: &RichText,
            concealed: bool,
        ) -> Result<()> {
            if *self.failing.lock().unwrap() {
                bail!("the board fails");
            }
            *self.count.lock().unwrap() += 1;
            let read = if concealed {
                PasteboardRead::Concealed
            } else {
                held(content.clone(), rich.clone())
            };
            *self.now.lock().unwrap() = Some(Ok(read));
            let write = (content.clone(), rich.clone(), concealed);
            self.writes.lock().unwrap().push(write);
            Ok(())
        }
    }

    fn held(content: PasteboardContent, rich: RichText) -> PasteboardRead {
        PasteboardRead::Content {
            content,
            source_app: Some(AppId::bundle("com.example.Source")),
            rich,
        }
    }

    fn text(s: &str) -> PasteboardContent {
        PasteboardContent::Text(s.into())
    }

    fn plain(s: &str) -> (PasteboardContent, RichText, bool) {
        (text(s), RichText::default(), false)
    }

    fn rich() -> RichText {
        RichText {
            rtf: Some(b"{\\rtf1 Hi}".to_vec()),
            html: Some(b"<b>Hi</b>".to_vec()),
        }
    }

    #[test]
    fn a_copy_for_a_paste_keeps_text_with_its_formatting_an_image_or_files() {
        let files = PasteboardContent::Files(vec![PathBuf::from("/tmp/a.txt"), "/tmp/b".into()]);
        let cases = [
            (text("Hi"), rich()),
            (text(""), RichText::default()),
            (
                PasteboardContent::Image(vec![0x89, b'P', b'N', b'G']),
                RichText::default(),
            ),
            (files, RichText::default()),
        ];
        for (content, rich) in cases {
            let board = Board::holding(held(content.clone(), rich.clone()));
            let kept = Keeper::default().copy_keeping(&board, "Dictated.").unwrap();
            assert_eq!(
                kept,
                Some(Kept {
                    content: content.clone(),
                    rich,
                    found: 0,
                    count: 1,
                }),
                "{content:?}: the count after the copy"
            );
            assert_eq!(board.writes(), [plain("Dictated.")]);
        }
    }

    #[test]
    fn nothing_is_kept_from_an_empty_concealed_transient_or_unreadable_pasteboard() {
        let reads = [
            Ok(PasteboardRead::Empty),
            Ok(PasteboardRead::Concealed),
            Ok(PasteboardRead::Transient),
            Err("unreadable".to_string()),
        ];
        for read in reads {
            let board = Board::default();
            *board.now.lock().unwrap() = Some(read.clone());
            let kept = Keeper::default().copy_keeping(&board, "Dictated.").unwrap();
            assert_eq!(kept, None, "{read:?}");
            assert_eq!(
                board.writes(),
                [plain("Dictated.")],
                "{read:?}: copied still"
            );
        }
    }

    #[test]
    fn a_failed_copy_fails_and_keeps_nothing() {
        let board = Board::holding(held(text("Mine"), RichText::default()));
        *board.failing.lock().unwrap() = true;
        assert!(Keeper::default().copy_keeping(&board, "Dictated.").is_err());
        assert!(board.writes().is_empty());
    }

    #[test]
    fn the_put_back_writes_concealed_only_while_nothing_was_copied_since() {
        for moved in [false, true] {
            let board = Board::holding(held(text("Mine"), rich()));
            let mut keeper = Keeper::default();
            let kept = keeper.copy_keeping(&board, "Dictated.").unwrap().unwrap();
            if moved {
                board.copy_elsewhere(held(text("Newer"), RichText::default()));
            }
            keeper.put_back(&board, kept).unwrap();
            let want = if moved {
                vec![plain("Dictated.")]
            } else {
                vec![plain("Dictated."), (text("Mine"), rich(), true)]
            };
            assert_eq!(board.writes(), want, "moved: {moved}");
            assert_eq!(keeper.last_put_back.is_some(), !moved);
        }
    }

    #[test]
    fn the_next_copy_takes_the_content_put_back_while_the_pasteboard_is_unchanged() {
        let board = Board::holding(held(text("Mine"), rich()));
        let mut keeper = Keeper::default();
        let kept = keeper.copy_keeping(&board, "One.").unwrap().unwrap();
        keeper.put_back(&board, kept).unwrap();
        assert_eq!(board.read().unwrap(), PasteboardRead::Concealed);
        let again = keeper.copy_keeping(&board, "Two.").unwrap();
        assert_eq!(
            again,
            Some(Kept {
                content: text("Mine"),
                rich: rich(),
                found: 2,
                count: 3,
            })
        );
        keeper.put_back(&board, again.unwrap()).unwrap();

        board.copy_elsewhere(held(text("Copied since."), RichText::default()));
        let third = keeper.copy_keeping(&board, "Three.").unwrap().unwrap();
        assert_eq!(third.content, text("Copied since."), "read, not remembered");
        keeper.put_back(&board, third).unwrap();

        board.copy_elsewhere(PasteboardRead::Concealed);
        let secret = keeper.copy_keeping(&board, "Four.").unwrap();
        assert_eq!(secret, None, "another app's secret is not taken for ours");
    }

    #[test]
    fn a_carried_over_content_stays_and_takes_the_counts_of_the_later_copy() {
        let first = Kept {
            content: text("Mine"),
            rich: rich(),
            found: 3,
            count: 4,
        };
        let later = |found| Kept {
            content: text("One."),
            rich: RichText::default(),
            found,
            count: 9,
        };
        assert_eq!(
            first.clone().carried_over(later(4)),
            Kept {
                content: text("Mine"),
                rich: rich(),
                found: 4,
                count: 9,
            }
        );
        for moved in [5, 8, 3] {
            assert_eq!(
                first.clone().carried_over(later(moved)),
                later(moved),
                "found {moved}: the later copy's content"
            );
        }
    }

    #[test]
    fn a_second_copy_carries_the_first_content_over_unless_the_user_copied_in_between() {
        for copied in [false, true] {
            let board = Board::holding(held(text("Mine"), rich()));
            let mut keeper = Keeper::default();
            let first = keeper.copy_keeping(&board, "One.").unwrap().unwrap();
            if copied {
                board.copy_elsewhere(held(text("Newer"), RichText::default()));
            }
            let second = keeper.copy_keeping(&board, "Two.").unwrap().unwrap();
            let kept = first.carried_over(second);
            let want = if copied { text("Newer") } else { text("Mine") };
            assert_eq!(kept.content, want, "copied: {copied}");
            keeper.put_back(&board, kept).unwrap();
            assert_eq!(board.writes().last().unwrap().0, want, "copied: {copied}");
        }
    }

    #[test]
    fn a_failed_copy_still_remembers_the_content_put_back() {
        let board = Board::holding(held(text("Mine"), rich()));
        let mut keeper = Keeper::default();
        let kept = keeper.copy_keeping(&board, "One.").unwrap().unwrap();
        keeper.put_back(&board, kept).unwrap();
        *board.failing.lock().unwrap() = true;
        assert!(keeper.copy_keeping(&board, "Two.").is_err());
        *board.failing.lock().unwrap() = false;
        let again = keeper.copy_keeping(&board, "Three.").unwrap();
        assert_eq!(again.map(|kept| kept.content), Some(text("Mine")));
    }
}
