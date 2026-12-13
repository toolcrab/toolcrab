//! Pressing an app's own Copy for a selection Toolcrab cannot read, once for the app: the
//! clipboard is snapshotted, the press marked as awaited (`OwnWrites::press_until`, which the
//! clipboard's watcher reads), Copy pressed, the change awaited and told apart (`change_by`),
//! then kept or put back exactly as the caller's verdict says. Only the press that set the mark
//! clears it, however that press ends (judged, timed out, or its `Press` dropped). Whether to
//! press and what to do with the copied text stay with the caller. The copied text is never
//! logged.

use std::fmt;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use toolcrab_platform::{
    CopyOffer, Pasteboard, PasteboardContent, PasteboardRead, PasteboardSnapshot, RichText,
    SelectionEnd,
};

use super::{Inbox, lock};

/// How long `PressEngine::first_wait` waits for the clipboard to change after a press before
/// the caller goes on.
pub const PRESS_WAIT: Duration = Duration::from_millis(300);
/// How long after the press a change is still judged as the pressed Copy's (and the watcher
/// leaves it to the caller).
pub const PRESS_PENDING: Duration = Duration::from_secs(2);
/// The most bytes of clipboard content put back exactly; with more, Copy is never pressed.
pub const SNAPSHOT_CAP: usize = 64 * 1024 * 1024;
/// How often the clipboard's change count is read while a press is awaited.
pub const PRESS_POLL: Duration = Duration::from_millis(10);
/// How long after its first change the app may still be writing the clipboard.
const PRESS_SETTLE: Duration = Duration::from_millis(20);

/// What the clipboard's watcher leaves alone, as Toolcrab caused it.
#[derive(Debug, Default)]
pub struct OwnWrites {
    pub last: Option<OwnWrite>,
    /// Until when the copy of an app's pressed Copy is awaited: every change before then is
    /// the presser's to judge.
    pub press_until: Option<Instant>,
    /// The press that set `press_until`, counted up at each press: only it clears the mark.
    press_owner: u64,
}

impl OwnWrites {
    /// Toolcrab's own write at the change count `count`, if it made that change.
    pub fn at(&self, count: i64) -> Option<OwnWrite> {
        self.last.filter(|own| own.count == count)
    }

    /// Whether a press is still awaited at `now`: its mark is set and its time not up.
    pub fn press_awaited(&self, now: Instant) -> bool {
        self.press_until.is_some_and(|until| now < until)
    }

    /// Marks a press as awaited until `until`; returns the press's owner number.
    fn start_press(&mut self, until: Instant) -> u64 {
        self.press_owner += 1;
        self.press_until = Some(until);
        self.press_owner
    }

    /// Clears the mark when the press `owner` set it.
    fn end_press(&mut self, owner: u64) {
        if self.press_owner == owner {
            self.press_until = None;
        }
    }
}

/// A pasteboard write of Toolcrab's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnWrite {
    /// The change count right after it.
    pub count: i64,
    /// Its writer recorded it (a selection copy), so the watcher must not.
    pub recorded: bool,
}

/// The one `OwnWrites` of the app, shared by the press engine and the clipboard's watcher.
/// Held around change-count checks and Toolcrab's own writes: `PressEngine::press` calls
/// `alive` under it, and `PressEngine::judge` holds it across the put-back and the concealed
/// write. A `Press` takes it when dropped, so it is never dropped with the lock held.
pub type Marks = Arc<Mutex<OwnWrites>>;

type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

/// Presses apps' own Copy for every feature, one press at a time for the app. Cheap to clone.
#[derive(Clone, Default)]
pub struct PressEngine {
    marks: Marks,
    /// `None`: `Instant::now`.
    clock: Option<Clock>,
}

/// The clipboard right before a press may be asked for (`PressEngine::prepare`).
pub struct Prepared {
    /// The change count it was read at.
    count: i64,
    /// Toolcrab's own write is what it holds (`OwnWrites::last`).
    pub ours: bool,
    /// What it holds (`read_clipboard`).
    pub read: PasteboardRead,
    /// It holds nothing at all (`Pasteboard::is_empty`).
    pub empty: bool,
}

impl Prepared {
    /// Reads `pasteboard` at the change count `count`; `ours`: Toolcrab's own write is what it
    /// holds.
    pub fn read(pasteboard: &dyn Pasteboard, count: i64, ours: bool) -> Result<Self> {
        let read = read_clipboard(pasteboard, count)?;
        let empty = read == PasteboardRead::Empty && pasteboard.is_empty();
        Ok(Self {
            count,
            ours,
            read,
            empty,
        })
    }
}

/// Without the content read.
impl fmt::Debug for Prepared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Prepared")
            .field("count", &self.count)
            .field("ours", &self.ours)
            .field("empty", &self.empty)
            .finish_non_exhaustive()
    }
}

/// Why Copy was not pressed (`PressEngine::press`).
#[derive(Debug)]
pub enum NotPressed {
    /// Another press is awaited.
    Busy,
    /// What the clipboard holds could not be read, so it could not be put back.
    Unreadable,
    /// What the clipboard holds cannot be put back exactly (`Pasteboard::snapshot`).
    NotExact,
    /// The clipboard changed since `prepare`, or the caller stopped.
    Changed,
    /// The app left the front; with the error when pressing failed.
    NotFront(Option<anyhow::Error>),
}

/// The outcome of `PressEngine::press`.
#[derive(Debug)]
pub enum Pressing {
    NotPressed(NotPressed),
    Pressed(Box<Press>),
}

/// A pressed Copy after a wait (`PressEngine::first_wait`, `PressEngine::check`).
#[derive(Debug)]
pub enum Waited {
    /// The clipboard changed: for `PressEngine::judge`.
    Changed(Press),
    /// Not yet: still awaited.
    Awaited(Press),
}

/// The caller's verdict on the plain text a pressed Copy left (`PressEngine::judge`); `T` goes
/// back to it with `Judged::Kept`.
pub enum PressVerdict<T> {
    Keep(T),
    /// Kept, written again concealed so other clipboard managers skip it.
    KeepConcealed(T),
    /// Put back what the clipboard held before, for the reason given.
    PutBack(String),
}

/// What `PressEngine::judge` did with the change.
pub enum Judged<T> {
    /// It is not the press's: left alone.
    LeftAlone(ChangeBy),
    /// The clipboard changed again while it was read, or the caller stopped: left alone.
    Overtaken,
    /// Kept, as the verdict said.
    Kept(T),
    /// What the clipboard held before is back, for the verdict's reason (`None`: the app
    /// copied no plain text).
    PutBack(Option<String>),
    /// Not put back, as the clipboard changed meanwhile; the reason as for `PutBack`.
    NotPutBack(Option<String>),
}

/// Without what was kept.
impl<T> fmt::Debug for Judged<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LeftAlone(by) => f.debug_tuple("LeftAlone").field(by).finish(),
            Self::Overtaken => f.write_str("Overtaken"),
            Self::Kept(_) => f.debug_tuple("Kept").finish_non_exhaustive(),
            Self::PutBack(why) => f.debug_tuple("PutBack").field(why).finish(),
            Self::NotPutBack(why) => f.debug_tuple("NotPutBack").field(why).finish(),
        }
    }
}

/// An app's pressed Copy whose copy is awaited: what judges it and what undoes it. Dropping it
/// ends the press (`OwnWrites::press_until` is cleared, if this press set it).
pub struct Press {
    /// The app's Copy that was pressed.
    pub offer: CopyOffer,
    /// The gesture that pressed it; kept for the caller, the engine does not read it.
    pub end: SelectionEnd,
    /// The change count right before the press.
    count: i64,
    /// Until when a change is judged as its copy (`OwnWrites::press_until` agrees).
    until: Instant,
    /// `Inbox::gestures` at the press.
    gestures: u64,
    /// Every type the clipboard held before.
    earlier: PasteboardSnapshot,
    /// What Toolcrab read of it (`None`: it was empty).
    pub before: Option<(PasteboardContent, RichText)>,
    mark: PressMark,
}

/// Without the clipboard's content.
impl fmt::Debug for Press {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Press")
            .field("offer", &self.offer)
            .field("end", &self.end)
            .field("count", &self.count)
            .field("until", &self.until)
            .field("gestures", &self.gestures)
            .finish_non_exhaustive()
    }
}

/// A press's own mark in `marks` (`OwnWrites::start_press`), cleared when dropped.
struct PressMark {
    marks: Marks,
    owner: u64,
}

impl PressMark {
    /// Clears the mark, if this press still owns it; locks `marks`.
    fn end(&self) {
        lock(&self.marks).end_press(self.owner);
    }
}

impl Drop for PressMark {
    fn drop(&mut self) {
        self.end();
    }
}

/// Who made a clipboard change while an app's pressed Copy was awaited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeBy {
    /// The pressed Copy, as far as can be told.
    Press,
    /// Toolcrab's own write.
    Toolcrab,
    /// The user: never undone.
    User,
}

/// What tells a clipboard change during an awaited press apart (`change_by`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct ChangeSigns {
    /// Toolcrab wrote the change itself.
    toolcrab: bool,
    /// The copy key (Command) was held as the change came.
    copy_key: bool,
    /// A mouse gesture (a click, a selection) came after the press.
    gesture: bool,
    /// Another app than the pressed one was in front as the change came.
    other_app: bool,
}

/// Who made a change seen while a press was awaited: Toolcrab's own write is its own; a
/// change that comes with the copy key held, after a mouse gesture (the Edit menu, a context
/// menu) or with another app in front is the user's; anything else is the pressed Copy's.
fn change_by(signs: ChangeSigns) -> ChangeBy {
    if signs.toolcrab {
        ChangeBy::Toolcrab
    } else if signs.copy_key || signs.gesture || signs.other_app {
        ChangeBy::User
    } else {
        ChangeBy::Press
    }
}

/// The text an app's pressed Copy left on the clipboard (`read`), when that is plain text
/// alone: files (a Finder copy also carries their names as text) and images read as such.
fn copied_text(read: &PasteboardRead) -> Option<&str> {
    match read {
        PasteboardRead::Content {
            content: PasteboardContent::Text(text),
            ..
        } => Some(text),
        _ => None,
    }
}

/// The clipboard now, at change count `count`; what Toolcrab put back after its own paste is
/// the user's earlier copy, not a secret.
pub fn read_clipboard(pasteboard: &dyn Pasteboard, count: i64) -> Result<PasteboardRead> {
    Ok(match pasteboard.read()? {
        PasteboardRead::Concealed => pasteboard.put_back_content(count).map_or(
            PasteboardRead::Concealed,
            |(content, rich)| PasteboardRead::Content {
                content,
                source_app: None,
                rich,
            },
        ),
        read => read,
    })
}

impl PressEngine {
    /// An engine over `marks`, with `clock` as the time its waits go by; they poll it, so a
    /// clock a test holds may move without waking them.
    pub fn with_clock(marks: Marks, clock: impl Fn() -> Instant + Send + Sync + 'static) -> Self {
        Self {
            marks,
            clock: Some(Arc::new(clock)),
        }
    }

    /// The marks every press sets, for the clipboard's watcher.
    pub fn marks(&self) -> Marks {
        self.marks.clone()
    }

    fn now(&self) -> Instant {
        self.clock
            .as_ref()
            .map_or_else(Instant::now, |clock| clock())
    }

    /// Reads the clipboard for the caller's policy before a press; the read goes back to
    /// `press`.
    pub fn prepare(&self, pasteboard: &dyn Pasteboard) -> Result<Prepared> {
        let count = pasteboard.change_count();
        let ours = lock(&self.marks).at(count).is_some();
        Prepared::read(pasteboard, count, ours)
    }

    /// Presses `offer` once, after the gesture `end` read from `inbox`, when what the clipboard
    /// held at `prepared` can be put back exactly (at most `SNAPSHOT_CAP`), it has not changed
    /// since, `alive` holds and no other press is awaited (`OwnWrites::press_awaited`). Returns
    /// right after the press; the press is then awaited until `PRESS_PENDING`, until it is
    /// judged, or until the `Press` is dropped. `end` is kept on the `Press` for the caller.
    pub fn press(
        &self,
        pasteboard: &dyn Pasteboard,
        inbox: &Inbox,
        prepared: Prepared,
        offer: &CopyOffer,
        end: SelectionEnd,
        alive: impl Fn() -> bool,
    ) -> Result<Pressing> {
        let not = |why| Ok(Pressing::NotPressed(why));
        let before = match prepared.read {
            PasteboardRead::Content { content, rich, .. } => Some((content, rich)),
            _ if prepared.empty => None,
            _ => return not(NotPressed::Unreadable),
        };
        let Some(earlier) = pasteboard.snapshot(SNAPSHOT_CAP)? else {
            return not(NotPressed::NotExact);
        };
        let now = self.now();
        let until = now + PRESS_PENDING;
        let owner = {
            let mut own = lock(&self.marks);
            if own.press_awaited(now) {
                return not(NotPressed::Busy);
            }
            if pasteboard.change_count() != prepared.count || !alive() {
                return not(NotPressed::Changed);
            }
            own.start_press(until)
        };
        let mark = PressMark {
            marks: self.marks.clone(),
            owner,
        };
        let gestures = inbox.gestures();
        let pressed = inbox.source().press_copy(offer);
        if !matches!(pressed, Ok(true)) {
            drop(mark);
            return not(NotPressed::NotFront(pressed.err()));
        }
        Ok(Pressing::Pressed(Box::new(Press {
            offer: offer.clone(),
            end,
            count: prepared.count,
            until,
            gestures,
            earlier,
            before,
            mark,
        })))
    }

    /// Waits up to `PRESS_WAIT` for the clipboard to change after `press`.
    pub fn first_wait(&self, pasteboard: &dyn Pasteboard, press: Press) -> Waited {
        let deadline = self.now() + PRESS_WAIT;
        while pasteboard.change_count() == press.count {
            if self.now() >= deadline {
                return Waited::Awaited(press);
            }
            thread::sleep(PRESS_POLL);
        }
        Waited::Changed(press)
    }

    /// Checks an awaited `press` once, without waiting; `None`: its time is up or `inbox`
    /// stopped with nothing copied, and the press has ended (dropped).
    pub fn check(
        &self,
        pasteboard: &dyn Pasteboard,
        inbox: &Inbox,
        press: Press,
    ) -> Option<Waited> {
        if pasteboard.change_count() != press.count {
            return Some(Waited::Changed(press));
        }
        if self.now() < press.until && !inbox.stopped() {
            return Some(Waited::Awaited(press));
        }
        drop(press);
        None
    }

    /// Judges the clipboard change that came while `press` was awaited, once it settled: left
    /// alone when Toolcrab or the user made it (`change_by`), or when it changed again or
    /// `alive` fails meanwhile; plain text alone (no files, no image) goes to `verdict`, called
    /// with no lock of the engine held, and is kept (`OwnWrites::last`, written again concealed
    /// for `KeepConcealed`) or put back; anything else is put back. Put back is
    /// `Pasteboard::restore_snapshot`, while the clipboard still holds the change. Every
    /// outcome ends the press; an error leaves that to dropping it.
    pub fn judge<T>(
        &self,
        pasteboard: &dyn Pasteboard,
        inbox: &Inbox,
        press: &Press,
        alive: impl Fn() -> bool,
        verdict: impl FnOnce(&str) -> PressVerdict<T>,
    ) -> Result<Judged<T>> {
        let source = inbox.source();
        let mut signs = ChangeSigns {
            copy_key: source.copy_key_held(),
            gesture: inbox.gestures() != press.gestures,
            other_app: source.front().is_some_and(|front| front != press.offer.pid),
            ..ChangeSigns::default()
        };
        thread::sleep(PRESS_SETTLE);
        let copied = pasteboard.change_count();
        signs.toolcrab = lock(&self.marks).at(copied).is_some();
        let by = change_by(signs);
        if by != ChangeBy::Press {
            press.mark.end();
            return Ok(Judged::LeftAlone(by));
        }
        let undo = |why: Option<String>| -> Result<Judged<T>> {
            let mut own = lock(&self.marks);
            own.end_press(press.mark.owner);
            let before = press.before.as_ref().map(|(content, rich)| (content, rich));
            Ok(
                if pasteboard.restore_snapshot(&press.earlier, before, copied)? {
                    own.last = Some(OwnWrite {
                        count: pasteboard.change_count(),
                        recorded: true,
                    });
                    Judged::PutBack(why)
                } else {
                    Judged::NotPutBack(why)
                },
            )
        };
        let read = pasteboard.read()?;
        if pasteboard.change_count() != copied || !alive() {
            press.mark.end();
            return Ok(Judged::Overtaken);
        }
        let Some(text) = copied_text(&read) else {
            return undo(None);
        };
        let (kept, concealed) = match verdict(text) {
            PressVerdict::Keep(kept) => (kept, false),
            PressVerdict::KeepConcealed(kept) => (kept, true),
            PressVerdict::PutBack(why) => return undo(Some(why)),
        };
        let mut own = lock(&self.marks);
        own.end_press(press.mark.owner);
        own.last = Some(OwnWrite {
            count: copied,
            recorded: true,
        });
        if concealed {
            let text = PasteboardContent::Text(text.to_owned());
            pasteboard.write(&text, &RichText::default(), true)?;
            if pasteboard.change_count() == copied + 1 {
                own.last = Some(OwnWrite {
                    count: copied + 1,
                    recorded: true,
                });
            }
        }
        Ok(Judged::Kept(kept))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::selection::{Listener, SelectionHub};
    use toolcrab_platform::{
        CopyFocus, Pid, Selected, SelectionGesture, SelectionSource, SelectionWatch,
    };

    #[test]
    fn only_plain_text_without_files_or_an_image_is_a_copied_text() {
        let content = |content| PasteboardRead::Content {
            content,
            source_app: None,
            rich: toolcrab_platform::RichText::default(),
        };
        let text = content(PasteboardContent::Text("chat words".into()));
        assert_eq!(copied_text(&text), Some("chat words"));
        // A read gives files before an image before text: text beside files reads as files.
        let files = content(PasteboardContent::Files(vec!["/etc/hosts".into()]));
        assert_eq!(copied_text(&files), None);
        let image = content(PasteboardContent::Image(vec![137, 80, 78, 71]));
        assert_eq!(copied_text(&image), None);
        for read in [
            PasteboardRead::Empty,
            PasteboardRead::Concealed,
            PasteboardRead::Transient,
        ] {
            assert_eq!(copied_text(&read), None, "{read:?}");
        }
    }

    #[test]
    fn a_change_is_the_presss_only_when_nothing_tells_it_is_toolcrabs_or_the_users() {
        let none = ChangeSigns::default();
        assert_eq!(change_by(none), ChangeBy::Press);
        let user = [
            ChangeSigns {
                copy_key: true,
                ..none
            },
            ChangeSigns {
                gesture: true,
                ..none
            },
            ChangeSigns {
                other_app: true,
                ..none
            },
        ];
        for signs in user {
            assert_eq!(change_by(signs), ChangeBy::User, "{signs:?}");
        }
        let all = ChangeSigns {
            toolcrab: true,
            copy_key: true,
            gesture: true,
            other_app: true,
        };
        assert_eq!(
            change_by(all),
            ChangeBy::Toolcrab,
            "Toolcrab's own write wins"
        );
    }

    const APP: Pid = Pid(42);

    /// A pasteboard holding text, whose snapshot is that text; it counts its writes and
    /// restores. Its flags make a read fail, a snapshot inexact and the app's Copy copy nothing.
    #[derive(Clone, Default)]
    struct Board(Arc<Mutex<BoardState>>);

    #[derive(Default)]
    struct BoardState {
        count: i64,
        text: String,
        concealed: bool,
        restores: usize,
        unreadable: bool,
        inexact: bool,
        copies_nothing: bool,
    }

    impl Board {
        fn copy(&self, text: &str, concealed: bool) {
            let mut state = self.0.lock().unwrap();
            state.count += 1;
            state.text = text.into();
            state.concealed = concealed;
        }

        fn state<R>(&self, read: impl FnOnce(&BoardState) -> R) -> R {
            read(&self.0.lock().unwrap())
        }
    }

    impl Pasteboard for Board {
        fn change_count(&self) -> i64 {
            self.0.lock().unwrap().count
        }

        fn read(&self) -> Result<PasteboardRead> {
            let state = self.0.lock().unwrap();
            anyhow::ensure!(!state.unreadable, "unreadable");
            Ok(PasteboardRead::Content {
                content: PasteboardContent::Text(state.text.clone()),
                source_app: None,
                rich: RichText::default(),
            })
        }

        fn write(
            &self,
            content: &PasteboardContent,
            _rich: &RichText,
            concealed: bool,
        ) -> Result<()> {
            let PasteboardContent::Text(text) = content else {
                anyhow::bail!("text only");
            };
            self.copy(text, concealed);
            Ok(())
        }

        fn snapshot(&self, _cap: usize) -> Result<Option<PasteboardSnapshot>> {
            let state = self.0.lock().unwrap();
            Ok((!state.inexact).then(|| PasteboardSnapshot {
                items: vec![vec![("text".into(), state.text.clone().into_bytes())]],
            }))
        }

        fn restore_snapshot(
            &self,
            earlier: &PasteboardSnapshot,
            _readable: Option<(&PasteboardContent, &RichText)>,
            count: i64,
        ) -> Result<bool> {
            let mut state = self.0.lock().unwrap();
            if state.count != count {
                return Ok(false);
            }
            state.count += 1;
            state.text = String::from_utf8(earlier.items[0][0].1.clone())?;
            state.concealed = true;
            state.restores += 1;
            Ok(true)
        }
    }

    /// An app in front whose Copy copies `copies` to `board`.
    #[derive(Clone)]
    struct App {
        board: Board,
        copies: &'static str,
    }

    struct Watch;

    impl SelectionWatch for Watch {}

    impl SelectionSource for App {
        fn watch(
            &self,
            _on_gesture: Box<dyn Fn(SelectionGesture) + Send>,
        ) -> Result<Box<dyn SelectionWatch>> {
            Ok(Box::new(Watch))
        }

        fn read(&self, _end: SelectionEnd) -> Result<Option<Selected>> {
            Ok(None)
        }

        fn press_copy(&self, _offer: &CopyOffer) -> Result<bool> {
            if !self.board.state(|state| state.copies_nothing) {
                self.board.copy(self.copies, false);
            }
            Ok(true)
        }

        fn front(&self) -> Option<Pid> {
            Some(APP)
        }
    }

    /// An engine, a pasteboard holding "earlier" and a listener on an app whose Copy copies
    /// `copies`.
    fn rig(copies: &'static str) -> (PressEngine, Board, Listener) {
        let board = Board::default();
        board.copy("earlier", false);
        let app = App {
            board: board.clone(),
            copies,
        };
        let hub = SelectionHub::new(move || Ok(Box::new(app.clone())));
        (PressEngine::default(), board, hub.listen(|| {}).unwrap())
    }

    fn offer() -> CopyOffer {
        CopyOffer {
            app: None,
            pid: APP,
            focus: CopyFocus::None,
        }
    }

    fn press(engine: &PressEngine, board: &Board, inbox: &Inbox) -> Press {
        let prepared = engine.prepare(board).unwrap();
        match engine.press(
            board,
            inbox,
            prepared,
            &offer(),
            SelectionEnd::default(),
            || true,
        ) {
            Ok(Pressing::Pressed(press)) => *press,
            other => panic!("not pressed: {other:?}"),
        }
    }

    #[test]
    fn a_second_press_while_one_is_awaited_is_busy() {
        let (engine, board, listener) = rig("chat words");
        let inbox = listener.inbox();
        let first = press(&engine, &board, &inbox);
        let prepared = engine.prepare(&board).unwrap();
        let second = engine.press(
            &board,
            &inbox,
            prepared,
            &offer(),
            SelectionEnd::default(),
            || true,
        );
        assert!(
            matches!(second, Ok(Pressing::NotPressed(NotPressed::Busy))),
            "{second:?}"
        );
        assert_eq!(board.change_count(), 2, "pressed once");
        assert!(matches!(
            engine.check(&board, &inbox, first),
            Some(Waited::Changed(_))
        ));
    }

    /// Presses, judges with `verdict` and returns the outcome and the marks after it.
    fn judged(copies: &'static str, verdict: PressVerdict<()>) -> (Judged<()>, OwnWrites, Board) {
        let (engine, board, listener) = rig(copies);
        let inbox = listener.inbox();
        let press = press(&engine, &board, &inbox);
        assert!(lock(&engine.marks).press_until.is_some(), "awaited");
        let Waited::Changed(press) = engine.first_wait(&board, press) else {
            panic!("the app copied");
        };
        let marks = engine.marks();
        let judged = engine
            .judge(
                &board,
                &inbox,
                &press,
                || true,
                |text| {
                    assert_eq!(text, copies);
                    assert!(marks.try_lock().is_ok(), "the marks are free");
                    verdict
                },
            )
            .unwrap();
        let own = std::mem::take(&mut *lock(&engine.marks));
        (judged, own, board)
    }

    #[test]
    fn each_verdict_keeps_or_puts_back_and_marks_it() {
        let (outcome, own, board) = judged("chat words", PressVerdict::Keep(()));
        assert!(matches!(outcome, Judged::Kept(())), "{outcome:?}");
        assert_eq!(own.press_until, None);
        let copied = OwnWrite {
            count: 2,
            recorded: true,
        };
        assert_eq!(own.last, Some(copied));
        board.state(|state| assert!(state.text == "chat words" && !state.concealed));

        let (outcome, own, board) = judged("chat words", PressVerdict::KeepConcealed(()));
        assert!(matches!(outcome, Judged::Kept(())), "{outcome:?}");
        assert_eq!(own.press_until, None);
        assert_eq!(own.last, Some(OwnWrite { count: 3, ..copied }));
        board.state(|state| assert!(state.text == "chat words" && state.concealed));

        let (outcome, own, board) = judged("chat words", PressVerdict::PutBack("why".into()));
        assert!(
            matches!(&outcome, Judged::PutBack(Some(why)) if why == "why"),
            "{outcome:?}"
        );
        assert_eq!(own.press_until, None);
        assert_eq!(own.last, Some(OwnWrite { count: 3, ..copied }));
        board.state(|state| assert!(state.text == "earlier" && state.restores == 1));
    }

    #[test]
    fn a_change_that_is_not_the_presss_is_neither_kept_nor_put_back() {
        let (engine, board, listener) = rig("chat words");
        let inbox = listener.inbox();
        let press = press(&engine, &board, &inbox);
        lock(&engine.marks).last = Some(OwnWrite {
            count: 2,
            recorded: true,
        });
        let judged = engine
            .judge(
                &board,
                &inbox,
                &press,
                || true,
                |_| -> PressVerdict<()> { panic!("no verdict asked") },
            )
            .unwrap();
        assert!(
            matches!(judged, Judged::LeftAlone(ChangeBy::Toolcrab)),
            "{judged:?}"
        );
        assert_eq!(lock(&engine.marks).press_until, None);
        board.state(|state| assert!(state.text == "chat words" && state.restores == 0));
    }

    fn set(board: &Board, flag: impl FnOnce(&mut BoardState)) {
        flag(&mut board.0.lock().unwrap());
    }

    fn press_with(
        engine: &PressEngine,
        board: &Board,
        inbox: &Inbox,
        prepared: Prepared,
    ) -> Result<Pressing> {
        engine.press(
            board,
            inbox,
            prepared,
            &offer(),
            SelectionEnd::default(),
            || true,
        )
    }

    /// An engine on `engine`'s marks whose time is what `now` holds.
    fn timed(engine: &PressEngine, now: &Arc<Mutex<Instant>>) -> PressEngine {
        let now = now.clone();
        PressEngine::with_clock(engine.marks(), move || *now.lock().unwrap())
    }

    #[test]
    fn another_engines_press_that_fails_leaves_the_awaited_mark_alone() {
        let (a, board, listener) = rig("chat words");
        let b = a.clone();
        let inbox = listener.inbox();
        let first = press(&a, &board, &inbox);
        let mark = lock(&a.marks).press_until;
        assert!(mark.is_some());

        set(&board, |state| state.unreadable = true);
        assert!(b.prepare(&board).is_err());
        set(&board, |state| state.unreadable = false);
        assert_eq!(lock(&a.marks).press_until, mark, "after a failed prepare");

        let concealed = Prepared {
            count: board.change_count(),
            ours: false,
            read: PasteboardRead::Concealed,
            empty: false,
        };
        let unreadable = press_with(&b, &board, &inbox, concealed);
        assert!(
            matches!(unreadable, Ok(Pressing::NotPressed(NotPressed::Unreadable))),
            "{unreadable:?}"
        );
        assert_eq!(lock(&a.marks).press_until, mark, "after Unreadable");

        set(&board, |state| state.inexact = true);
        let inexact = press_with(&b, &board, &inbox, b.prepare(&board).unwrap());
        set(&board, |state| state.inexact = false);
        assert!(
            matches!(inexact, Ok(Pressing::NotPressed(NotPressed::NotExact))),
            "{inexact:?}"
        );
        assert_eq!(lock(&a.marks).press_until, mark, "after NotExact");

        let busy = press_with(&b, &board, &inbox, b.prepare(&board).unwrap());
        assert!(
            matches!(busy, Ok(Pressing::NotPressed(NotPressed::Busy))),
            "{busy:?}"
        );
        assert_eq!(lock(&a.marks).press_until, mark, "after Busy");

        let Waited::Changed(first) = a.first_wait(&board, first) else {
            panic!("the app copied");
        };
        let judged = a
            .judge(&board, &inbox, &first, || true, |_| PressVerdict::Keep(()))
            .unwrap();
        assert!(matches!(judged, Judged::Kept(())), "{judged:?}");
        assert_eq!(lock(&a.marks).press_until, None);
    }

    #[test]
    fn a_dropped_press_frees_the_engine() {
        let (engine, board, listener) = rig("chat words");
        let inbox = listener.inbox();
        drop(press(&engine, &board, &inbox));
        assert_eq!(lock(&engine.marks).press_until, None);
        let again = press_with(&engine, &board, &inbox, engine.prepare(&board).unwrap());
        assert!(matches!(again, Ok(Pressing::Pressed(_))), "{again:?}");
    }

    #[test]
    fn a_mark_past_its_time_is_not_busy_and_its_press_leaves_the_next_ones_mark() {
        let (engine, board, listener) = rig("chat words");
        let now = Arc::new(Mutex::new(Instant::now()));
        let a = timed(&engine, &now);
        let b = a.clone();
        let inbox = listener.inbox();
        set(&board, |state| state.copies_nothing = true);
        let late = |now: &Arc<Mutex<Instant>>| *now.lock().unwrap() += PRESS_PENDING;

        let first = press(&a, &board, &inbox);
        late(&now);
        assert!(!lock(&a.marks).press_awaited(*now.lock().unwrap()));
        let second = press(&b, &board, &inbox);
        let mark = lock(&b.marks).press_until;
        assert!(mark.is_some());
        assert!(a.check(&board, &inbox, first).is_none(), "its time is up");
        assert_eq!(lock(&b.marks).press_until, mark, "after the late check");

        late(&now);
        let third = press(&a, &board, &inbox);
        let mark = lock(&a.marks).press_until;
        assert!(mark.is_some());
        drop(second);
        assert_eq!(lock(&a.marks).press_until, mark, "after the late drop");
        drop(third);
        assert_eq!(lock(&a.marks).press_until, None);
    }

    #[test]
    fn a_verdict_that_panics_leaves_no_mark() {
        let (engine, board, listener) = rig("chat words");
        let inbox = listener.inbox();
        let press = press(&engine, &board, &inbox);
        let Waited::Changed(press) = engine.first_wait(&board, press) else {
            panic!("the app copied");
        };
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let press = press;
            engine.judge(
                &board,
                &inbox,
                &press,
                || true,
                |_| -> PressVerdict<()> { panic!("the verdict panics") },
            )
        }));
        assert!(panicked.is_err());
        assert_eq!(lock(&engine.marks).press_until, None);
    }

    #[test]
    fn debug_prints_no_clipboard_or_copied_text() {
        let (engine, board, listener) = rig("chat words");
        let inbox = listener.inbox();
        let prepared = engine.prepare(&board).unwrap();
        assert!(!format!("{prepared:?}").contains("earlier"), "{prepared:?}");
        let press = press(&engine, &board, &inbox);
        assert!(!format!("{press:?}").contains("earlier"), "{press:?}");
        let Waited::Changed(press) = engine.first_wait(&board, press) else {
            panic!("the app copied");
        };
        let judged = engine
            .judge(
                &board,
                &inbox,
                &press,
                || true,
                |text| PressVerdict::Keep(text.to_owned()),
            )
            .unwrap();
        assert!(matches!(&judged, Judged::Kept(text) if text == "chat words"));
        assert!(!format!("{judged:?}").contains("chat words"), "{judged:?}");
    }
}
