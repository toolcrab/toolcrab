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
    /// `copy` before a paste, marked concealed so no clipboard history records it; also keeps
    /// what the pasteboard held before, to `put_back` once pasted.
    fn copy_keeping(&self, text: &str) -> Result<Kept>;
    /// Unless the pasteboard changed since the copy of `kept`: writes what it held before back,
    /// marked concealed, or clears it when nothing could be kept (empty, concealed, transient,
    /// unreadable).
    fn put_back(&self, kept: Kept) -> Result<()>;
    /// No paste follows the copy of `kept`: writes its text again as a plain copy, unless the
    /// pasteboard changed since.
    fn unconceal(&self, kept: &Kept) -> Result<()>;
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

/// A copy for a paste: its text and what the pasteboard held before.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    /// What the pasteboard held before; `None` when nothing could be kept.
    earlier: Option<(PasteboardContent, RichText)>,
    /// The text copied.
    text: String,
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
            earlier: self.earlier,
            ..newer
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
    fn copy_keeping(&mut self, pasteboard: &dyn Pasteboard, text: &str) -> Result<Kept> {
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
        write_text(pasteboard, text, true)?;
        let earlier = match self.last_put_back.take() {
            Some(put) if ours => put.earlier,
            _ => read,
        };
        Ok(Kept {
            earlier,
            text: text.to_string(),
            found,
            count: pasteboard.change_count(),
        })
    }

    fn put_back(&mut self, pasteboard: &dyn Pasteboard, kept: Kept) -> Result<()> {
        if pasteboard.change_count() != kept.count {
            return Ok(());
        }
        match &kept.earlier {
            Some((content, rich)) => pasteboard.put_back(content, rich)?,
            None => pasteboard.clear()?,
        }
        self.last_put_back = Some(Kept {
            count: pasteboard.change_count(),
            ..kept
        });
        Ok(())
    }

    fn unconceal(&self, pasteboard: &dyn Pasteboard, kept: &Kept) -> Result<()> {
        if pasteboard.change_count() != kept.count {
            return Ok(());
        }
        write_text(pasteboard, &kept.text, false)
    }
}

fn write_text(pasteboard: &dyn Pasteboard, text: &str, concealed: bool) -> Result<()> {
    let content = PasteboardContent::Text(text.to_string());
    pasteboard.write(&content, &RichText::default(), concealed)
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
        write_text(self.pasteboard.as_ref(), text, false)
    }

    fn copy_keeping(&self, text: &str) -> Result<Kept> {
        self.keeper().copy_keeping(self.pasteboard.as_ref(), text)
    }

    fn put_back(&self, kept: Kept) -> Result<()> {
        self.keeper().put_back(self.pasteboard.as_ref(), kept)
    }

    fn unconceal(&self, kept: &Kept) -> Result<()> {
        self.keeper().unconceal(self.pasteboard.as_ref(), kept)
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
pub(crate) use fake::{Board, Call, FakeOutlet};

#[cfg(test)]
mod fake {
    use std::sync::{Arc, Mutex};

    use anyhow::{Result, bail};
    use toolcrab_platform::{AppId, Pasteboard, PasteboardContent, PasteboardRead, RichText};

    use super::{Keeper, Kept, Outlet, write_text};

    /// What the service asked of a `FakeOutlet`.
    #[derive(Debug, Clone, PartialEq)]
    pub(crate) enum Call {
        Copy(String),
        CopyKeeping(String),
        /// What goes back; `None`: the pasteboard is cleared.
        PutBack(Option<PasteboardContent>),
        Paste,
        Activate(AppId),
        Enter,
    }

    /// A pasteboard in memory: a write bumps the count and reads back as written (concealed
    /// as `Concealed`); `copy_elsewhere` is another app's copy.
    #[derive(Default)]
    pub(crate) struct Board {
        count: Mutex<i64>,
        pub(crate) now: Mutex<Option<Result<PasteboardRead, String>>>,
        /// Toolcrab's last write, whether concealed; `None` after a clear or another copy.
        held: Mutex<Option<(PasteboardContent, bool)>>,
        writes: Mutex<Vec<(PasteboardContent, RichText, bool)>>,
        pub(crate) failing: Mutex<bool>,
        /// The last `put_back`: the change count right after it and its content.
        put_back: Mutex<Option<(i64, PasteboardContent)>>,
    }

    impl Board {
        pub(crate) fn holding(read: PasteboardRead) -> Self {
            let board = Self::default();
            *board.now.lock().unwrap() = Some(Ok(read));
            board
        }

        pub(crate) fn copy_elsewhere(&self, read: PasteboardRead) {
            *self.count.lock().unwrap() += 1;
            *self.now.lock().unwrap() = Some(Ok(read));
            *self.held.lock().unwrap() = None;
        }

        pub(crate) fn writes(&self) -> Vec<(PasteboardContent, RichText, bool)> {
            self.writes.lock().unwrap().clone()
        }

        /// What Toolcrab wrote last and whether concealed; `None` when it reads otherwise.
        pub(crate) fn held(&self) -> Option<(PasteboardContent, bool)> {
            self.held.lock().unwrap().clone()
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
                PasteboardRead::Content {
                    content: content.clone(),
                    source_app: Some(AppId::bundle("com.example.Source")),
                    rich: rich.clone(),
                }
            };
            *self.now.lock().unwrap() = Some(Ok(read));
            *self.held.lock().unwrap() = Some((content.clone(), concealed));
            let write = (content.clone(), rich.clone(), concealed);
            self.writes.lock().unwrap().push(write);
            Ok(())
        }

        fn clear(&self) -> Result<()> {
            if *self.failing.lock().unwrap() {
                bail!("the board fails");
            }
            *self.count.lock().unwrap() += 1;
            *self.now.lock().unwrap() = None;
            *self.held.lock().unwrap() = None;
            Ok(())
        }

        /// Recorded in this board only, so tests running at once never share it.
        fn put_back(&self, content: &PasteboardContent, rich: &RichText) -> Result<()> {
            self.write(content, rich, true)?;
            *self.put_back.lock().unwrap() = Some((self.change_count(), content.clone()));
            Ok(())
        }

        fn put_back_content(&self, count: i64) -> Option<PasteboardContent> {
            let put_back = self.put_back.lock().unwrap();
            put_back
                .as_ref()
                .filter(|(at, _)| *at == count)
                .map(|(_, content)| content.clone())
        }
    }

    /// An outlet whose facts the test sets and which records copies and pastes, over the real
    /// `Keeper` and an in-memory `Board`; clones share them.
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
        pub board: Arc<Board>,
        keeper: Arc<Mutex<Keeper>>,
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
            write_text(self.board.as_ref(), text, false)
        }

        fn copy_keeping(&self, text: &str) -> Result<Kept> {
            self.call(Call::CopyKeeping(text.to_string()))?;
            let mut keeper = self.keeper.lock().unwrap();
            keeper.copy_keeping(self.board.as_ref(), text)
        }

        fn put_back(&self, kept: Kept) -> Result<()> {
            let back = kept.earlier.as_ref().map(|(content, _)| content.clone());
            self.call(Call::PutBack(back))?;
            let mut keeper = self.keeper.lock().unwrap();
            keeper.put_back(self.board.as_ref(), kept)
        }

        fn unconceal(&self, kept: &Kept) -> Result<()> {
            let keeper = self.keeper.lock().unwrap();
            keeper.unconceal(self.board.as_ref(), kept)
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

    fn concealed(s: &str) -> (PasteboardContent, RichText, bool) {
        (text(s), RichText::default(), true)
    }

    fn rich() -> RichText {
        RichText {
            rtf: Some(b"{\\rtf1 Hi}".to_vec()),
            html: Some(b"<b>Hi</b>".to_vec()),
        }
    }

    fn kept(
        earlier: Option<(PasteboardContent, RichText)>,
        text: &str,
        found: i64,
        count: i64,
    ) -> Kept {
        Kept {
            earlier,
            text: text.into(),
            found,
            count,
        }
    }

    #[test]
    fn a_copy_for_a_paste_is_concealed_and_keeps_text_with_its_formatting_an_image_or_files() {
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
            let got = Keeper::default().copy_keeping(&board, "Dictated.").unwrap();
            assert_eq!(
                got,
                kept(Some((content.clone(), rich)), "Dictated.", 0, 1),
                "{content:?}: the count after the copy"
            );
            assert_eq!(board.writes(), [concealed("Dictated.")]);
        }
    }

    #[test]
    fn after_an_empty_concealed_transient_or_unreadable_pasteboard_the_put_back_clears_it() {
        let reads = [
            Ok(PasteboardRead::Empty),
            Ok(PasteboardRead::Concealed),
            Ok(PasteboardRead::Transient),
            Err("unreadable".to_string()),
        ];
        for read in reads {
            let board = Board::default();
            *board.now.lock().unwrap() = Some(read.clone());
            let mut keeper = Keeper::default();
            let got = keeper.copy_keeping(&board, "Dictated.").unwrap();
            assert_eq!(got, kept(None, "Dictated.", 0, 1), "{read:?}");
            assert_eq!(board.writes(), [concealed("Dictated.")], "{read:?}");
            keeper.put_back(&board, got).unwrap();
            assert_eq!(board.read().unwrap(), PasteboardRead::Empty, "{read:?}");
            assert_eq!(board.held(), None, "{read:?}: the text is gone");
            assert_eq!(board.change_count(), 2, "{read:?}");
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
    fn the_put_back_writes_or_clears_only_while_nothing_was_copied_since() {
        for earlier in [Some(held(text("Mine"), rich())), None] {
            for moved in [false, true] {
                let board = Board::default();
                *board.now.lock().unwrap() = earlier.clone().map(Ok);
                let mut keeper = Keeper::default();
                let got = keeper.copy_keeping(&board, "Dictated.").unwrap();
                if moved {
                    board.copy_elsewhere(held(text("Newer"), RichText::default()));
                }
                keeper.put_back(&board, got).unwrap();
                let case = format!("earlier {}, moved {moved}", earlier.is_some());
                let want = match (moved, earlier.is_some()) {
                    (false, true) => vec![concealed("Dictated."), (text("Mine"), rich(), true)],
                    _ => vec![concealed("Dictated.")],
                };
                assert_eq!(board.writes(), want, "{case}");
                let read = board.read().unwrap();
                if moved {
                    assert_eq!(read, held(text("Newer"), RichText::default()), "{case}");
                } else if earlier.is_none() {
                    assert_eq!(read, PasteboardRead::Empty, "{case}: cleared");
                }
                assert_eq!(keeper.last_put_back.is_some(), !moved, "{case}");
            }
        }
    }

    #[test]
    fn a_copy_not_pasted_is_written_again_plain_unless_the_user_copied_since() {
        for moved in [false, true] {
            let board = Board::holding(held(text("Mine"), rich()));
            let keeper = &mut Keeper::default();
            let got = keeper.copy_keeping(&board, "Dictated.").unwrap();
            if moved {
                board.copy_elsewhere(held(text("Newer"), RichText::default()));
            }
            keeper.unconceal(&board, &got).unwrap();
            if moved {
                assert_eq!(board.writes(), [concealed("Dictated.")]);
                assert_eq!(
                    board.read().unwrap(),
                    held(text("Newer"), RichText::default())
                );
            } else {
                assert_eq!(board.writes(), [concealed("Dictated."), plain("Dictated.")]);
                assert_eq!(board.held(), Some((text("Dictated."), false)));
            }
        }
    }

    #[test]
    fn the_next_copy_takes_the_content_put_back_while_the_pasteboard_is_unchanged() {
        let board = Board::holding(held(text("Mine"), rich()));
        let mut keeper = Keeper::default();
        let first = keeper.copy_keeping(&board, "One.").unwrap();
        keeper.put_back(&board, first).unwrap();
        assert_eq!(board.read().unwrap(), PasteboardRead::Concealed);
        let again = keeper.copy_keeping(&board, "Two.").unwrap();
        assert_eq!(again, kept(Some((text("Mine"), rich())), "Two.", 2, 3));
        keeper.put_back(&board, again).unwrap();

        board.copy_elsewhere(held(text("Copied since."), RichText::default()));
        let third = keeper.copy_keeping(&board, "Three.").unwrap();
        assert_eq!(
            third.earlier.as_ref().map(|(content, _)| content),
            Some(&text("Copied since.")),
            "read, not remembered"
        );
        keeper.put_back(&board, third).unwrap();

        board.copy_elsewhere(PasteboardRead::Concealed);
        let secret = keeper.copy_keeping(&board, "Four.").unwrap();
        assert_eq!(
            secret.earlier, None,
            "another app's secret is not taken for ours"
        );
    }

    #[test]
    fn a_carried_over_content_stays_and_takes_the_text_and_counts_of_the_later_copy() {
        let first = kept(Some((text("Mine"), rich())), "One.", 3, 4);
        let later = |found| kept(None, "Two.", found, 9);
        assert_eq!(
            first.clone().carried_over(later(4)),
            kept(Some((text("Mine"), rich())), "Two.", 4, 9)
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
            let first = keeper.copy_keeping(&board, "One.").unwrap();
            if copied {
                board.copy_elsewhere(held(text("Newer"), RichText::default()));
            }
            let second = keeper.copy_keeping(&board, "Two.").unwrap();
            let got = first.carried_over(second);
            let want = if copied { text("Newer") } else { text("Mine") };
            assert_eq!(got.earlier.as_ref().unwrap().0, want, "copied: {copied}");
            keeper.put_back(&board, got).unwrap();
            assert_eq!(board.writes().last().unwrap().0, want, "copied: {copied}");
        }
    }

    #[test]
    fn a_failed_copy_still_remembers_the_content_put_back() {
        let board = Board::holding(held(text("Mine"), rich()));
        let mut keeper = Keeper::default();
        let first = keeper.copy_keeping(&board, "One.").unwrap();
        keeper.put_back(&board, first).unwrap();
        *board.failing.lock().unwrap() = true;
        assert!(keeper.copy_keeping(&board, "Two.").is_err());
        *board.failing.lock().unwrap() = false;
        let again = keeper.copy_keeping(&board, "Three.").unwrap();
        assert_eq!(
            again.earlier.map(|(content, _)| content),
            Some(text("Mine"))
        );
    }
}
