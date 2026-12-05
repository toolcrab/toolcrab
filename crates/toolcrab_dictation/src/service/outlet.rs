//! Where a finished dictation's text goes: the system pasteboard and the app in front, behind
//! a trait so the service is tested against `FakeOutlet`.

use std::time::Duration;

use anyhow::Result;
use toolcrab_platform::{
    AppId, Capability, KeysDone, Pasteboard, PasteboardContent, PasteboardRead, RichText,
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
    /// marked concealed, or clears it when it held nothing to keep (empty, concealed,
    /// transient); leaves the copy when what it held could not be read (`Earlier::Unreadable`).
    fn put_back(&self, kept: Kept) -> Result<()>;
    /// No paste follows the copy of `kept`: writes its text again as a plain copy, unless the
    /// pasteboard changed since.
    fn unconceal(&self, kept: &Kept) -> Result<()>;
    /// Sends the paste keys to the app in front; `done` is told whether they went out, before
    /// this returns or later from another thread.
    fn paste(&self, done: KeysDone);
    /// This session brings another app to the front (`activate`).
    fn activate_offered(&self) -> bool {
        true
    }
    /// The review panel can show in this session (`Capability::OverlayWindows`).
    fn panel_offered(&self) -> bool {
        true
    }
    /// Asks the system to bring `app` to the front; it may land a moment later.
    fn activate(&self, app: &AppId) -> Result<()>;
    /// `app` runs now with a window to bring forward (`toolcrab_platform::running_apps`).
    fn running(&self, app: &AppId) -> bool;
    /// Sends Enter to the app in front, as `paste` sends the paste keys.
    fn press_enter(&self, done: KeysDone);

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
pub enum Earlier {
    /// Read whole: it goes back.
    Content(PasteboardContent, RichText),
    /// Nothing, or a marked copy (concealed, transient) that is not read: the put-back clears.
    Nothing,
    /// Content that could not be read (forms Toolcrab does not read, a failed or timed-out
    /// read): the put-back leaves the copy, as clearing would lose it for sure.
    Unreadable,
}

/// A copy for a paste: its text and what the pasteboard held before.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    earlier: Earlier,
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

/// The longest the read of what the pasteboard held may hold up a paste: 500 ms. A slow
/// owner on X11 could take 3 s, long after the user stopped. Ours.
pub const KEEP_READ_LIMIT: Duration = Duration::from_millis(500);

/// What the pasteboard holds before a copy for a paste, to put back after it. A put-back of
/// Toolcrab's (this one's or copy on select's) reads as concealed: `put_back_content` tells it
/// from another app's secret. An empty read is `Nothing` only where the pasteboard says it
/// holds no type at all (`Pasteboard::is_empty`).
fn earlier(pasteboard: &dyn Pasteboard, count: i64) -> Earlier {
    match pasteboard.read_within(KEEP_READ_LIMIT) {
        Ok(PasteboardRead::Content { content, rich, .. }) => Earlier::Content(content, rich),
        Ok(PasteboardRead::Concealed) => pasteboard
            .put_back_content(count)
            .map_or(Earlier::Nothing, |(content, rich)| {
                Earlier::Content(content, rich)
            }),
        Ok(PasteboardRead::Transient) => Earlier::Nothing,
        Ok(PasteboardRead::Empty) if pasteboard.is_empty() => Earlier::Nothing,
        Ok(PasteboardRead::Empty) => Earlier::Unreadable,
        Err(error) => {
            log::warn!("the clipboard is not kept for after the paste: {error:#}");
            Earlier::Unreadable
        }
    }
}

fn copy_keeping(pasteboard: &dyn Pasteboard, text: &str) -> Result<Kept> {
    let found = pasteboard.change_count();
    let earlier = earlier(pasteboard, found);
    write_text(pasteboard, text, true)?;
    Ok(Kept {
        earlier,
        text: text.to_string(),
        found,
        count: pasteboard.change_count(),
    })
}

fn put_back(pasteboard: &dyn Pasteboard, kept: &Kept) -> Result<()> {
    let earlier = match &kept.earlier {
        Earlier::Content(content, rich) => Some((content, rich)),
        Earlier::Nothing => None,
        Earlier::Unreadable => {
            log::info!("the clipboard is left as is after the paste: what it held was unreadable");
            return Ok(());
        }
    };
    pasteboard.restore(earlier, kept.count)?;
    Ok(())
}

fn unconceal(pasteboard: &dyn Pasteboard, kept: &Kept) -> Result<()> {
    if pasteboard.changed_since(kept.count) {
        return Ok(());
    }
    write_text(pasteboard, &kept.text, false)
}

fn write_text(pasteboard: &dyn Pasteboard, text: &str, concealed: bool) -> Result<()> {
    let content = PasteboardContent::Text(text.to_string());
    pasteboard.write(&content, &RichText::default(), concealed)
}

/// The real system, through `toolcrab_platform`.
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
        write_text(self.pasteboard.as_ref(), text, false)
    }

    fn copy_keeping(&self, text: &str) -> Result<Kept> {
        copy_keeping(self.pasteboard.as_ref(), text)
    }

    fn put_back(&self, kept: Kept) -> Result<()> {
        put_back(self.pasteboard.as_ref(), &kept)
    }

    fn unconceal(&self, kept: &Kept) -> Result<()> {
        unconceal(self.pasteboard.as_ref(), kept)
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
pub(crate) use fake::{Board, Call, FakeOutlet};

#[cfg(test)]
mod fake {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use anyhow::{Result, bail};
    use toolcrab_platform::{
        AppId, KeysDone, Pasteboard, PasteboardContent, PasteboardRead, RichText,
    };

    use super::{Earlier, Kept, Outlet, copy_keeping, put_back, unconceal, write_text};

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
        put_back: Mutex<Option<(i64, PasteboardContent, RichText)>>,
        /// The limit of each read, `None` for an unbounded one.
        pub(crate) read_limits: Mutex<Vec<Option<Duration>>>,
        /// Another app's copy is seen but not counted yet (`change_pending`).
        pending: Mutex<bool>,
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

        fn read_now(&self) -> Result<PasteboardRead> {
            match self.now.lock().unwrap().clone() {
                Some(Ok(read)) => Ok(read),
                Some(Err(error)) => bail!(error),
                None => Ok(PasteboardRead::Empty),
            }
        }

        /// Another app emptied the pasteboard: it holds no type at all (`is_empty`).
        pub(crate) fn clear_elsewhere(&self) {
            *self.count.lock().unwrap() += 1;
            *self.now.lock().unwrap() = None;
            *self.held.lock().unwrap() = None;
        }

        /// `copy_elsewhere` whose count is still to come (`change_pending`).
        pub(crate) fn copy_settling(&self, read: PasteboardRead) {
            *self.now.lock().unwrap() = Some(Ok(read));
            *self.held.lock().unwrap() = None;
            *self.pending.lock().unwrap() = true;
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

        fn change_pending(&self) -> bool {
            *self.pending.lock().unwrap()
        }

        fn read(&self) -> Result<PasteboardRead> {
            self.read_limits.lock().unwrap().push(None);
            self.read_now()
        }

        fn read_within(&self, limit: Duration) -> Result<PasteboardRead> {
            self.read_limits.lock().unwrap().push(Some(limit));
            self.read_now()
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

        /// Nothing was ever written, or it was cleared; a set `Empty` read is unreadable content.
        fn is_empty(&self) -> bool {
            self.now.lock().unwrap().is_none()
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
            *self.put_back.lock().unwrap() =
                Some((self.change_count(), content.clone(), rich.clone()));
            Ok(())
        }

        fn put_back_content(&self, count: i64) -> Option<(PasteboardContent, RichText)> {
            let put_back = self.put_back.lock().unwrap();
            put_back
                .as_ref()
                .filter(|(at, ..)| *at == count)
                .map(|(_, content, rich)| (content.clone(), rich.clone()))
        }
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
            write_text(self.board.as_ref(), text, false)
        }

        fn copy_keeping(&self, text: &str) -> Result<Kept> {
            self.call(Call::CopyKeeping(text.to_string()))?;
            copy_keeping(self.board.as_ref(), text)
        }

        fn put_back(&self, kept: Kept) -> Result<()> {
            self.call(match &kept.earlier {
                Earlier::Content(content, _) => Call::PutBack(Some(content.clone())),
                Earlier::Nothing => Call::PutBack(None),
                Earlier::Unreadable => Call::LeftAsIs,
            })?;
            put_back(self.board.as_ref(), &kept)
        }

        fn unconceal(&self, kept: &Kept) -> Result<()> {
            unconceal(self.board.as_ref(), kept)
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
            earlier: earlier.map_or(Earlier::Nothing, |(content, rich)| {
                Earlier::Content(content, rich)
            }),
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
            let got = copy_keeping(&board, "Dictated.").unwrap();
            assert_eq!(
                got,
                kept(Some((content.clone(), rich)), "Dictated.", 0, 1),
                "{content:?}: the count after the copy"
            );
            assert_eq!(board.writes(), [concealed("Dictated.")]);
        }
    }

    #[test]
    fn the_read_before_a_copy_for_a_paste_is_bounded_and_a_plain_copy_reads_nothing() {
        let board = Board::holding(held(text("Mine."), RichText::default()));
        copy_keeping(&board, "Dictated.").unwrap();
        assert_eq!(*board.read_limits.lock().unwrap(), [Some(KEEP_READ_LIMIT)]);
        assert!(
            KEEP_READ_LIMIT <= Duration::from_millis(500),
            "a few hundred ms"
        );
        write_text(&board, "Copied.", false).unwrap();
        assert_eq!(board.read_limits.lock().unwrap().len(), 1);
    }

    #[test]
    fn after_an_empty_concealed_or_transient_pasteboard_the_put_back_clears_it() {
        let reads = [
            None,
            Some(Ok(PasteboardRead::Concealed)),
            Some(Ok(PasteboardRead::Transient)),
        ];
        for read in reads {
            let board = Board::default();
            *board.now.lock().unwrap() = read.clone();
            let got = copy_keeping(&board, "Dictated.").unwrap();
            assert_eq!(got, kept(None, "Dictated.", 0, 1), "{read:?}");
            assert_eq!(board.writes(), [concealed("Dictated.")], "{read:?}");
            put_back(&board, &got).unwrap();
            assert_eq!(board.read().unwrap(), PasteboardRead::Empty, "{read:?}");
            assert_eq!(board.held(), None, "{read:?}: the text is gone");
            assert_eq!(board.change_count(), 2, "{read:?}");
        }
    }

    #[test]
    fn after_content_that_could_not_be_read_the_put_back_leaves_the_copy() {
        let reads = [Ok(PasteboardRead::Empty), Err("unreadable".to_string())];
        for read in reads {
            let board = Board::default();
            *board.now.lock().unwrap() = Some(read.clone());
            let got = copy_keeping(&board, "Dictated.").unwrap();
            assert_eq!(got.earlier, Earlier::Unreadable, "{read:?}");
            put_back(&board, &got).unwrap();
            assert_eq!(
                board.writes(),
                [concealed("Dictated.")],
                "{read:?}: no write"
            );
            assert_eq!(
                board.held(),
                Some((text("Dictated."), true)),
                "{read:?}: never emptied"
            );
            assert_eq!(board.change_count(), 1, "{read:?}");
        }
    }

    #[test]
    fn an_unreadable_earlier_content_is_carried_over_only_while_the_pasteboard_is_unchanged() {
        let board = Board::holding(PasteboardRead::Empty);
        let first = copy_keeping(&board, "One.").unwrap();
        let second = copy_keeping(&board, "Two.").unwrap();
        let carried = first.clone().carried_over(second);
        assert_eq!(
            carried.earlier,
            Earlier::Unreadable,
            "still what the user had"
        );
        assert_eq!(carried.text, "Two.");
        board.copy_elsewhere(held(text("Mine"), RichText::default()));
        let third = copy_keeping(&board, "Three.").unwrap();
        let carried = first.carried_over(third);
        assert_eq!(
            carried.earlier,
            Earlier::Content(text("Mine"), RichText::default()),
            "the user copied in between"
        );
        put_back(&board, &carried).unwrap();
        assert_eq!(
            board.writes().last(),
            Some(&(text("Mine"), RichText::default(), true))
        );
    }

    #[test]
    fn a_failed_copy_fails_and_keeps_nothing() {
        let board = Board::holding(held(text("Mine"), RichText::default()));
        *board.failing.lock().unwrap() = true;
        assert!(copy_keeping(&board, "Dictated.").is_err());
        assert!(board.writes().is_empty());
    }

    #[test]
    fn the_put_back_writes_or_clears_only_while_nothing_was_copied_since() {
        for earlier in [Some(held(text("Mine"), rich())), None] {
            for moved in [false, true] {
                let board = Board::default();
                *board.now.lock().unwrap() = earlier.clone().map(Ok);
                let got = copy_keeping(&board, "Dictated.").unwrap();
                if moved {
                    board.copy_elsewhere(held(text("Newer"), RichText::default()));
                }
                put_back(&board, &got).unwrap();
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
                assert_eq!(
                    board.put_back_content(board.change_count()).is_some(),
                    !moved && earlier.is_some(),
                    "{case}"
                );
            }
        }
    }

    #[test]
    fn a_copy_not_pasted_is_written_again_plain_unless_the_user_copied_since() {
        for moved in [false, true] {
            let board = Board::holding(held(text("Mine"), rich()));
            let got = copy_keeping(&board, "Dictated.").unwrap();
            if moved {
                board.copy_elsewhere(held(text("Newer"), RichText::default()));
            }
            unconceal(&board, &got).unwrap();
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
        let first = copy_keeping(&board, "One.").unwrap();
        put_back(&board, &first).unwrap();
        assert_eq!(board.read().unwrap(), PasteboardRead::Concealed);
        let again = copy_keeping(&board, "Two.").unwrap();
        assert_eq!(again, kept(Some((text("Mine"), rich())), "Two.", 2, 3));
        put_back(&board, &again).unwrap();

        board.copy_elsewhere(held(text("Copied since."), RichText::default()));
        let third = copy_keeping(&board, "Three.").unwrap();
        assert_eq!(
            third.earlier,
            Earlier::Content(text("Copied since."), RichText::default()),
            "read, not remembered"
        );
        put_back(&board, &third).unwrap();

        board.copy_elsewhere(PasteboardRead::Concealed);
        let secret = copy_keeping(&board, "Four.").unwrap();
        assert_eq!(
            secret.earlier,
            Earlier::Nothing,
            "another app's secret is not taken for ours"
        );
    }

    #[test]
    fn a_copy_not_counted_yet_is_left_alone_by_the_put_back_and_the_plain_copy() {
        for unconcealing in [false, true] {
            let board = Board::holding(held(text("Mine"), rich()));
            let got = copy_keeping(&board, "Dictated.").unwrap();
            board.copy_settling(held(text("Copied just now."), RichText::default()));
            if unconcealing {
                unconceal(&board, &got).unwrap();
            } else {
                put_back(&board, &got).unwrap();
            }
            assert_eq!(board.writes(), [concealed("Dictated.")], "{unconcealing}");
            assert_eq!(
                board.read().unwrap(),
                held(text("Copied just now."), RichText::default()),
                "{unconcealing}"
            );
        }
        let board = Board::holding(held(text("Mine"), rich()));
        let got = copy_keeping(&board, "Dictated.").unwrap();
        put_back(&board, &got).unwrap();
        assert_eq!(board.writes().len(), 2, "nothing pending: put back");
    }

    #[test]
    fn a_put_back_by_copy_on_select_is_kept_with_its_formatting_like_a_dictations_own() {
        let board = Board::holding(held(text("Mine"), rich()));
        board.put_back(&text("Mine"), &rich()).unwrap();
        assert_eq!(board.read().unwrap(), PasteboardRead::Concealed);
        let got = copy_keeping(&board, "Dictated.").unwrap();
        assert_eq!(got, kept(Some((text("Mine"), rich())), "Dictated.", 1, 2));
        put_back(&board, &got).unwrap();
        assert_eq!(
            board.writes().last(),
            Some(&(text("Mine"), rich(), true)),
            "put back, not cleared"
        );

        board.put_back(&text("Mine"), &rich()).unwrap();
        board.copy_elsewhere(PasteboardRead::Concealed);
        let secret = copy_keeping(&board, "Again.").unwrap();
        assert_eq!(
            secret.earlier,
            Earlier::Nothing,
            "a secret copied right after it"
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
            let first = copy_keeping(&board, "One.").unwrap();
            if copied {
                board.copy_elsewhere(held(text("Newer"), RichText::default()));
            }
            let second = copy_keeping(&board, "Two.").unwrap();
            let got = first.carried_over(second);
            let want = if copied { text("Newer") } else { text("Mine") };
            assert!(
                matches!(&got.earlier, Earlier::Content(content, _) if *content == want),
                "copied: {copied}"
            );
            put_back(&board, &got).unwrap();
            assert_eq!(board.writes().last().unwrap().0, want, "copied: {copied}");
        }
    }

    #[test]
    fn a_failed_copy_still_remembers_the_content_put_back() {
        let board = Board::holding(held(text("Mine"), rich()));
        let first = copy_keeping(&board, "One.").unwrap();
        put_back(&board, &first).unwrap();
        *board.failing.lock().unwrap() = true;
        assert!(copy_keeping(&board, "Two.").is_err());
        *board.failing.lock().unwrap() = false;
        let again = copy_keeping(&board, "Three.").unwrap();
        assert_eq!(again.earlier, Earlier::Content(text("Mine"), rich()));
    }
}
