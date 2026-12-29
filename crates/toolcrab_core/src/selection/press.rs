//! Pressing an app's own Copy for a selection Toolcrab cannot read, one press at a time for the app
//! ([`PressEngine`]). The clipboard's watcher leaves the change of an awaited press alone
//! ([`OwnWrites::press_until`]); that change is kept or put back exactly as the caller's verdict
//! says. Only the press that set the mark clears it, however that press ends. Whether to press and
//! what to do with the copied text stay with the caller; a fetcher of a gesture gets what that
//! gesture's one press gave, as often as it asks ([`PressEngine::fetch_text`]). The copied text is
//! never logged.

use std::fmt;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use toolcrab_platform::{
    CopyOffer, Pasteboard, PasteboardContent, PasteboardRead, PasteboardSnapshot, RichText,
    SelectionEnd,
};

use super::{CopiedText, Hub, Inbox, lock};

/// How long [`PressEngine::first_wait`] waits for the clipboard to change after a press before the
/// caller goes on.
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

    /// Writes `text` as plain text, concealed when asked, and marks the change count the write left
    /// ([`Pasteboard::write_counted`]) as Toolcrab's own, recorded by the caller: a copy after it
    /// moves the count on and stays the watcher's to record. A failed write marks nothing.
    pub fn write_recorded(
        &mut self,
        pasteboard: &dyn Pasteboard,
        text: &str,
        concealed: bool,
    ) -> Result<()> {
        let content = PasteboardContent::Text(text.to_owned());
        let count = pasteboard.write_counted(&content, &RichText::default(), concealed)?;
        self.last = Some(OwnWrite {
            count,
            recorded: true,
        });
        Ok(())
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

    /// Whether the press `owner` set the mark last: no press came after it.
    fn owns(&self, owner: u64) -> bool {
        self.press_owner == owner
    }

    /// Clears the mark when the press `owner` set it; returns whether it did.
    fn end_press(&mut self, owner: u64) -> bool {
        let owns = self.owns(owner);
        if owns {
            self.press_until = None;
        }
        owns
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnWrite {
    /// The change count right after it.
    pub count: i64,
    /// Its writer recorded it (a selection copy), so the watcher must not.
    pub recorded: bool,
}

/// The one [`OwnWrites`] of the app, shared by the press engine and the clipboard's watcher. Held
/// around change-count checks and Toolcrab's own writes: [`PressEngine::press`] calls `alive` under
/// it, and [`PressEngine::judge`] holds it across the put-back and the concealed write. A [`Press`]
/// takes it when dropped, so it is never dropped with the lock held.
pub type Marks = Arc<Mutex<OwnWrites>>;

type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

/// Presses apps' own Copy for every feature, one press at a time for the app. Cheap to clone.
#[derive(Clone, Default)]
pub struct PressEngine {
    marks: Marks,
    /// `None`: [`Instant::now`].
    clock: Option<Clock>,
}

/// The clipboard right before a press may be asked for ([`PressEngine::prepare`]).
pub struct Prepared {
    /// The change count it was read at.
    count: i64,
    /// Toolcrab's own write is what it holds ([`OwnWrites::last`]).
    pub ours: bool,
    /// What it holds ([`read_clipboard`]).
    pub read: PasteboardRead,
    /// It holds nothing at all ([`Pasteboard::is_empty`]).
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

/// Why Copy was not pressed ([`PressEngine::press`]). `Debug` prints an error as `{:#}`.
pub enum NotPressed {
    /// Another press is awaited.
    Busy,
    /// What the clipboard holds could not be read, so it could not be put back.
    Unreadable,
    /// What the clipboard holds cannot be put back exactly ([`Pasteboard::snapshot`]).
    NotExact,
    /// The clipboard changed since [`PressEngine::prepare`], or the caller stopped.
    Changed,
    /// The app left the front; with the error when pressing failed.
    NotFront(Option<anyhow::Error>),
}

impl fmt::Debug for NotPressed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => f.write_str("Busy"),
            Self::Unreadable => f.write_str("Unreadable"),
            Self::NotExact => f.write_str("NotExact"),
            Self::Changed => f.write_str("Changed"),
            Self::NotFront(None) => f.write_str("NotFront(None)"),
            Self::NotFront(Some(error)) => write!(f, "NotFront({error:#})"),
        }
    }
}

/// The outcome of [`PressEngine::press`].
#[derive(Debug)]
pub enum Pressing {
    NotPressed(NotPressed),
    Pressed(Box<Press>),
}

/// A pressed Copy after a wait ([`PressEngine::first_wait`], [`PressEngine::check`]).
#[derive(Debug)]
pub enum Waited {
    /// The clipboard changed: for [`PressEngine::judge`].
    Changed(Press),
    /// Not yet: still awaited.
    Awaited(Press),
}

/// The caller's verdict on the plain text a pressed Copy left ([`PressEngine::judge`]); `T` goes
/// back to it with [`Judged::Kept`].
pub enum PressVerdict<T> {
    Keep(T),
    /// Kept, written again concealed so other clipboard managers skip it.
    KeepConcealed(T),
    /// Kept with no own-write mark, so the clipboard's watcher records it as the user's copy.
    KeepAsUsers(T),
    /// Put back what the clipboard held before, for the reason given.
    PutBack(String),
}

/// What [`PressEngine::judge`] did with the change.
pub enum Judged<T> {
    /// It is not the press's: left alone.
    LeftAlone(ChangeBy),
    /// The clipboard changed again while it was read, the caller stopped, or a later press
    /// took the mark: left alone.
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

/// What [`PressEngine::fetch_text`] got for a gesture. `Debug` gives the text's length alone.
pub enum Fetched {
    /// The plain text the gesture's press of the app's Copy gave; `kept`: that press kept its
    /// copy on the clipboard, else what the clipboard held before is back, or the clipboard
    /// changed meanwhile.
    Text { text: String, kept: bool },
    /// The gesture's press ended with no plain text for its presser: none was copied (in its time
    /// and [`PRESS_WAIT`] more), the change was Toolcrab's or the user's, or the press was
    /// overtaken.
    NoText,
    /// Copy was not pressed for the gesture, for that reason.
    NotPressed(NotPressed),
    /// Copy was not pressed for the gesture: the caller's own check refused, for that reason.
    Refused(String),
    /// The listener stopped, a newer gesture came or the caller's own check of whether to go on
    /// failed; any press made has ended, its copy kept, put back or left as the user's unless the
    /// listener stopped.
    Gone,
}

impl fmt::Debug for Fetched {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text { text, kept } => f
                .debug_struct("Text")
                .field("chars", &text.chars().count())
                .field("kept", kept)
                .finish(),
            Self::NoText => f.write_str("NoText"),
            Self::NotPressed(why) => f.debug_tuple("NotPressed").field(why).finish(),
            Self::Refused(why) => f.debug_tuple("Refused").field(why).finish(),
            Self::Gone => f.write_str("Gone"),
        }
    }
}

/// An app's pressed Copy whose copy is awaited: what judges it and what undoes it. Dropping it ends
/// the press ([`OwnWrites::press_until`] is cleared, if this press set it).
pub struct Press {
    /// The app's Copy that was pressed.
    pub offer: CopyOffer,
    /// The gesture that pressed it; kept for the caller, the engine does not read it.
    pub end: SelectionEnd,
    /// The change count right before the press.
    count: i64,
    /// Until when a change is judged as its copy ([`OwnWrites::press_until`] agrees).
    until: Instant,
    /// [`Inbox::gestures`] at the press.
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

/// A press's own mark in `marks` ([`OwnWrites::start_press`]) and what the hub keeps of it for the
/// gesture count `gestures`, both ended when dropped.
struct PressMark {
    marks: Marks,
    owner: u64,
    hub: Arc<Hub>,
    gestures: u64,
}

impl PressMark {
    /// Clears the mark, if this press still owns it, then ends what the hub keeps of it with no
    /// text; locks `marks`, then the hub's.
    fn end(&self) {
        lock(&self.marks).end_press(self.owner);
        self.gave(None);
    }

    /// Ends what the hub keeps of this press with its text and whether it was kept.
    fn gave(&self, text: Option<(String, bool)>) {
        self.hub.copy_ended(self.gestures, self.owner, text);
    }

    /// Ends a press whose Copy was not pressed: clears the mark, if this press still owns it,
    /// then drops what the hub keeps of it, so the gesture shows no press.
    fn not_pressed(self) {
        lock(&self.marks).end_press(self.owner);
        self.hub.copy_not_pressed(self.gestures, self.owner);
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

/// What tells a clipboard change during an awaited press apart ([`change_by`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct ChangeSigns {
    /// Toolcrab wrote the change itself.
    toolcrab: bool,
    /// The copy key (macOS: Command; Windows: Ctrl) was held as the change came.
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
    /// [`PressEngine::press`].
    pub fn prepare(&self, pasteboard: &dyn Pasteboard) -> Result<Prepared> {
        let count = pasteboard.change_count();
        let ours = lock(&self.marks).at(count).is_some();
        Prepared::read(pasteboard, count, ours)
    }

    /// Presses `offer` once, after the gesture `end` read from `inbox`, when what the clipboard
    /// held at `prepared` can be put back exactly (at most [`SNAPSHOT_CAP`]), it has not changed
    /// since, `alive` holds and no other press is awaited ([`OwnWrites::press_awaited`]). Returns
    /// right after the press; the press is then awaited for [`PRESS_PENDING`], until it is judged,
    /// or until the [`Press`] is dropped. `end` is kept on the `Press` for the caller. When Copy
    /// could not be pressed ([`NotPressed::NotFront`]), the press ends and the hub keeps nothing of
    /// it.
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
        let (owner, gestures) = {
            let mut own = lock(&self.marks);
            if own.press_awaited(now) {
                return not(NotPressed::Busy);
            }
            // Read before `alive`, which may check it, so the press is kept for that gesture.
            let gestures = inbox.gestures();
            if pasteboard.change_count() != prepared.count || !alive() {
                return not(NotPressed::Changed);
            }
            let owner = own.start_press(until);
            // Under the marks, so a caller that finds the press busy finds it in the hub too.
            inbox.hub.copy_awaited(gestures, owner, until);
            (owner, gestures)
        };
        let mark = PressMark {
            marks: self.marks.clone(),
            owner,
            hub: inbox.hub.clone(),
            gestures,
        };
        log::debug!("selection: pressing Copy at gesture {gestures}");
        let pressed = inbox.source().press_copy(offer);
        if !matches!(pressed, Ok(true)) {
            mark.not_pressed();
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

    /// Waits up to [`PRESS_WAIT`] for the clipboard to change after `press`.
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

    /// Judges the clipboard change that came while `press` was awaited, once it settled. The change
    /// is left alone when Toolcrab or the user made it, when it changed again or when `alive` fails
    /// meanwhile. Plain text alone (no files, no image) goes to `verdict`, called with no lock of
    /// the engine held, and is kept or put back as that says; anything else is put back. Nothing is
    /// put back once the clipboard no longer holds the change. Every outcome ends the press; an
    /// error leaves that to dropping it. While a listener fetches and the press's gesture is not
    /// forgotten, the hub then keeps for that gesture the plain text and whether it was kept
    /// (`Kept`, or put back or not), or no text (any other outcome), as [`Inbox::copied`] tells.
    /// Once a later press took the mark (this one's time ran out), nothing is touched, neither the
    /// clipboard nor what the later press set: [`Judged::Overtaken`].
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
        let owner = press.mark.owner;
        {
            let own = lock(&self.marks);
            if !own.owns(owner) {
                return Ok(Judged::Overtaken);
            }
            signs.toolcrab = own.at(copied).is_some();
        }
        let by = change_by(signs);
        if by != ChangeBy::Press {
            press.mark.end();
            return Ok(Judged::LeftAlone(by));
        }
        let undo = |text: Option<&str>, why: Option<String>| -> Result<Judged<T>> {
            let judged = {
                let mut own = lock(&self.marks);
                if !own.end_press(owner) {
                    return Ok(Judged::Overtaken);
                }
                let before = press.before.as_ref().map(|(content, rich)| (content, rich));
                if pasteboard.restore_snapshot(&press.earlier, before, copied)? {
                    own.last = Some(OwnWrite {
                        count: pasteboard.change_count(),
                        recorded: true,
                    });
                    Judged::PutBack(why)
                } else {
                    Judged::NotPutBack(why)
                }
            };
            press.mark.gave(text.map(|text| (text.to_owned(), false)));
            Ok(judged)
        };
        let read = pasteboard.read()?;
        if pasteboard.change_count() != copied || !alive() {
            press.mark.end();
            return Ok(Judged::Overtaken);
        }
        let Some(text) = copied_text(&read) else {
            return undo(None, None);
        };
        let (kept, own_write_concealed) = match verdict(text) {
            PressVerdict::Keep(kept) => (kept, Some(false)),
            PressVerdict::KeepConcealed(kept) => (kept, Some(true)),
            PressVerdict::KeepAsUsers(kept) => (kept, None),
            PressVerdict::PutBack(why) => return undo(Some(text), Some(why)),
        };
        {
            let mut own = lock(&self.marks);
            if !own.end_press(owner) {
                return Ok(Judged::Overtaken);
            }
            if let Some(concealed) = own_write_concealed {
                own.last = Some(OwnWrite {
                    count: copied,
                    recorded: true,
                });
                if concealed {
                    own.write_recorded(pasteboard, text, true)?;
                }
            }
        }
        press.mark.gave(Some((text.to_owned(), true)));
        Ok(Judged::Kept(kept))
    }

    /// The plain text an app's Copy gives for the gesture counted `gestures` ([`Inbox::gestures`]
    /// when its end came). The caller must fetch
    /// ([`Listener::set_fetching`](super::Listener::set_fetching)): `offer` is then pressed at most
    /// once per gesture for every fetcher while nobody forgot the gesture
    /// ([`Inbox::forget_copied`]), and a second call for that gesture gets the same text and
    /// `kept`, which tell what that press did, and presses nothing. A call that finds the gesture's
    /// press still awaited waits for it.
    ///
    /// `may_press` gets the clipboard as read before a press; when it errs, nothing is pressed
    /// ([`Fetched::Refused`]). With `keep` the copy stays as the user's
    /// ([`PressVerdict::KeepAsUsers`]), else what the clipboard held before is put back. `alive`,
    /// `inbox` stopping and a newer gesture decide only whether to start: once Copy is pressed, the
    /// press goes on to its end (kept or put back) unless `inbox` stops or, while nothing was
    /// copied yet, a newer gesture comes, and gives [`Fetched::Gone`] when they no longer hold. A
    /// new gesture or a copy later than the wait is treated as the user's and stays.
    ///
    /// Blocks about [`PRESS_PENDING`] + [`PRESS_WAIT`], plus the clipboard reads: never call it on
    /// the UI thread.
    #[expect(
        clippy::too_many_arguments,
        reason = "the clipboard, the inbox and the offer belong to different owners, and `alive` and `may_press` are the caller's closures of unnamed types"
    )]
    pub fn fetch_text(
        &self,
        pasteboard: &dyn Pasteboard,
        inbox: &Inbox,
        offer: &CopyOffer,
        gestures: u64,
        keep: bool,
        alive: impl Fn() -> bool,
        may_press: impl FnOnce(&Prepared) -> Result<(), String>,
    ) -> Result<Fetched> {
        let started = Instant::now();
        let live = || inbox.gestures() == gestures && !inbox.stopped() && alive();
        let (how, mut fetched) =
            self.fetch(pasteboard, inbox, offer, gestures, keep, &live, may_press)?;
        if !live() {
            fetched = Fetched::Gone;
        }
        log::debug!(
            "selection: fetch for gesture {gestures} {how}, got {fetched:?} after {} ms",
            started.elapsed().as_millis()
        );
        Ok(fetched)
    }

    /// [`PressEngine::fetch_text`] before its last check of `live`, with how it went for the log.
    ///
    /// Decision record: `docs/adr/0065-pressing-an-apps-copy.md`.
    #[expect(
        clippy::too_many_arguments,
        reason = "takes what `fetch_text` takes, which it splits off only to log how each way out went"
    )]
    fn fetch(
        &self,
        pasteboard: &dyn Pasteboard,
        inbox: &Inbox,
        offer: &CopyOffer,
        gestures: u64,
        keep: bool,
        live: &dyn Fn() -> bool,
        may_press: impl FnOnce(&Prepared) -> Result<(), String>,
    ) -> Result<(&'static str, Fetched)> {
        if !live() {
            return Ok(("gave up before it began", Fetched::Gone));
        }
        if let Some(found) = self.kept_for(inbox, gestures, live) {
            return Ok(found);
        }
        let prepared = self.prepare(pasteboard)?;
        if let Err(why) = may_press(&prepared) {
            return Ok(("did not press", Fetched::Refused(why)));
        }
        let pressing = self.press(
            pasteboard,
            inbox,
            prepared,
            offer,
            SelectionEnd::default(),
            live,
        )?;
        let press = match pressing {
            Pressing::Pressed(press) => *press,
            Pressing::NotPressed(NotPressed::Busy) => {
                let busy = ("did not press", Fetched::NotPressed(NotPressed::Busy));
                return Ok(self.kept_for(inbox, gestures, live).unwrap_or(busy));
            }
            Pressing::NotPressed(why) => return Ok(("did not press", Fetched::NotPressed(why))),
        };
        let mut press = press;
        let press = loop {
            match self.check(pasteboard, inbox, press) {
                Some(Waited::Changed(changed)) => break changed,
                Some(Waited::Awaited(awaited)) => press = awaited,
                None => return Ok(("pressed Copy, nothing copied", Fetched::NoText)),
            }
            if inbox.gestures() != gestures {
                drop(press);
                return Ok(("pressed Copy, a newer gesture came first", Fetched::Gone));
            }
            thread::sleep(PRESS_POLL);
        };
        let mut verdict_text = None;
        let judged = self.judge(
            pasteboard,
            inbox,
            &press,
            || !inbox.stopped(),
            |text| {
                verdict_text = Some(text.to_owned());
                if keep {
                    PressVerdict::KeepAsUsers(())
                } else {
                    PressVerdict::PutBack("the fetcher keeps no copy".into())
                }
            },
        )?;
        let fetched = match (judged, verdict_text) {
            (Judged::Kept(()), Some(text)) => Fetched::Text { text, kept: true },
            (Judged::PutBack(_) | Judged::NotPutBack(_), Some(text)) => {
                Fetched::Text { text, kept: false }
            }
            _ => Fetched::NoText,
        };
        Ok(("pressed Copy", fetched))
    }

    /// What the hub keeps of the press made at `gestures`: its text, its end with none, or, while
    /// it is awaited, what it gives by its time and [`PRESS_WAIT`] more (`Gone` once `live` fails).
    /// `None`: it keeps nothing of a press at that gesture, or no more while waiting.
    fn kept_for(
        &self,
        inbox: &Inbox,
        gestures: u64,
        live: &dyn Fn() -> bool,
    ) -> Option<(&'static str, Fetched)> {
        let mut how = "found the gesture's press";
        loop {
            let until = match inbox.hub.copied_at(gestures)? {
                CopiedText::Text { text, kept } => {
                    return Some((how, Fetched::Text { text, kept }));
                }
                CopiedText::NoText => return Some((how, Fetched::NoText)),
                CopiedText::Forgotten => return None,
                CopiedText::Awaited { until, .. } => until,
            };
            how = "waited for the gesture's press";
            if !live() {
                return Some((how, Fetched::Gone));
            }
            if self.now() >= until + PRESS_WAIT {
                return Some((how, Fetched::NoText));
            }
            thread::sleep(PRESS_POLL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::selection::{CopiedState, Listener, SelectionHub};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use toolcrab_platform::{
        CopyFocus, Pid, Selected, SelectionGesture, SelectionSource, SelectionWatch,
    };

    fn click() -> SelectionGesture {
        SelectionGesture::Click(SelectionEnd::default())
    }

    #[test]
    fn only_plain_text_without_files_or_an_image_is_a_copied_text() {
        let content = |content| PasteboardRead::Content {
            content,
            source_app: None,
            rich: toolcrab_platform::RichText::default(),
        };
        let text = content(PasteboardContent::Text("chat words".into()));
        assert_eq!(copied_text(&text), Some("chat words"));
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
    /// restores. Its flags make a read fail, a snapshot inexact, the app's Copy copy nothing,
    /// and its press find the app not in front or fail; `on_press` runs once after a press. A
    /// write raises the count by one plus `write_extra`, or fails at `write_fails`; the user
    /// copies `after_write` right after it, and `during_read` while the next read runs.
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
        not_front: bool,
        press_fails: bool,
        presses: usize,
        on_press: Option<Box<dyn FnOnce() + Send>>,
        write_extra: i64,
        write_fails: bool,
        after_write: Option<&'static str>,
        during_read: Option<&'static str>,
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
            let (text, during) = {
                let mut state = self.0.lock().unwrap();
                anyhow::ensure!(!state.unreadable, "unreadable");
                (state.text.clone(), state.during_read.take())
            };
            if let Some(during) = during {
                self.copy(during, false);
            }
            Ok(PasteboardRead::Content {
                content: PasteboardContent::Text(text),
                source_app: None,
                rich: RichText::default(),
            })
        }

        fn write(
            &self,
            content: &PasteboardContent,
            rich: &RichText,
            concealed: bool,
        ) -> Result<()> {
            self.write_counted(content, rich, concealed).map(drop)
        }

        fn write_counted(
            &self,
            content: &PasteboardContent,
            _rich: &RichText,
            concealed: bool,
        ) -> Result<i64> {
            let PasteboardContent::Text(text) = content else {
                anyhow::bail!("text only");
            };
            anyhow::ensure!(!self.state(|state| state.write_fails), "the write failed");
            self.copy(text, concealed);
            let (count, after) = {
                let mut state = self.0.lock().unwrap();
                state.count += state.write_extra;
                (state.count, state.after_write)
            };
            if let Some(after) = after {
                self.copy(after, false);
            }
            Ok(count)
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
            let on_press = {
                let mut state = self.board.0.lock().unwrap();
                anyhow::ensure!(!state.press_fails, "no menu");
                if state.not_front {
                    return Ok(false);
                }
                state.presses += 1;
                state.on_press.take()
            };
            if !self.board.state(|state| state.copies_nothing) {
                self.board.copy(self.copies, false);
            }
            if let Some(on_press) = on_press {
                on_press();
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
        let judged = press_and_judge(&engine, &board, &listener.inbox(), verdict);
        let own = std::mem::take(&mut *lock(&engine.marks));
        (judged, own, board)
    }

    /// Presses and judges at once with `verdict`, as copy on select does, on a rig whose app
    /// copies "chat words"; returns the outcome.
    fn press_and_judge(
        engine: &PressEngine,
        board: &Board,
        inbox: &Inbox,
        verdict: PressVerdict<()>,
    ) -> Judged<()> {
        let copies = "chat words";
        let press = press(engine, board, inbox);
        assert!(lock(&engine.marks).press_until.is_some(), "awaited");
        let Waited::Changed(press) = engine.first_wait(board, press) else {
            panic!("the app copied");
        };
        let marks = engine.marks();
        let judged = engine
            .judge(
                board,
                inbox,
                &press,
                || true,
                |text| {
                    assert_eq!(text, copies);
                    assert!(marks.try_lock().is_ok(), "the marks are free");
                    verdict
                },
            )
            .unwrap();
        assert!(
            matches!(judged, Judged::Kept(()) | Judged::PutBack(_)),
            "{judged:?}"
        );
        judged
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

    /// An engine on `engine`'s marks whose time moves on by `step` at each read, and that time.
    fn stepping(engine: &PressEngine, step: Duration) -> (PressEngine, Arc<Mutex<Instant>>) {
        let now = Arc::new(Mutex::new(Instant::now()));
        let clock = now.clone();
        let engine = PressEngine::with_clock(engine.marks(), move || {
            let mut now = clock.lock().unwrap();
            *now += step;
            *now
        });
        (engine, now)
    }

    /// Runs `then` at the next press on `board`, after keeping the mark that press set, which
    /// it returns.
    fn at_press(
        board: &Board,
        marks: Marks,
        then: impl FnOnce() + Send + 'static,
    ) -> Arc<Mutex<Option<Instant>>> {
        let mark = Arc::new(Mutex::new(None));
        let kept = mark.clone();
        set(board, |state| {
            state.on_press = Some(Box::new(move || {
                *kept.lock().unwrap() = lock(&marks).press_until;
                then();
            }));
        });
        mark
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

    /// A rig whose listener fetches, and its inbox.
    fn fetching(copies: &'static str) -> (PressEngine, Board, Listener, Inbox) {
        let (engine, board, mut listener) = rig(copies);
        listener.set_fetching(true);
        let inbox = listener.inbox();
        (engine, board, listener, inbox)
    }

    fn presses(board: &Board) -> usize {
        board.state(|state| state.presses)
    }

    /// A `may_press` that always allows the press.
    fn allow(_: &Prepared) -> Result<(), String> {
        Ok(())
    }

    /// What a second caller fetches for the current gesture.
    fn fetch(engine: &PressEngine, board: &Board, inbox: &Inbox, keep: bool) -> Fetched {
        engine
            .fetch_text(
                board,
                inbox,
                &offer(),
                inbox.gestures(),
                keep,
                || true,
                allow,
            )
            .unwrap()
    }

    /// What `engine` fetches for the gesture counted `gestures`, with an `alive` that counts its
    /// calls in `calls`: from the second call on, the fetch waits for the gesture's press.
    fn counted_fetch(
        engine: &PressEngine,
        board: &Board,
        inbox: &Inbox,
        gestures: u64,
        calls: &AtomicUsize,
    ) -> Result<Fetched> {
        engine.fetch_text(
            board,
            inbox,
            &offer(),
            gestures,
            false,
            || {
                calls.fetch_add(1, Ordering::SeqCst);
                true
            },
            allow,
        )
    }

    /// Waits until `calls` counts `at_least`.
    fn wait_calls(calls: &AtomicUsize, at_least: usize) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while calls.load(Ordering::SeqCst) < at_least {
            assert!(Instant::now() < deadline, "the fetch never waited");
            thread::sleep(PRESS_POLL);
        }
    }

    fn text_of(fetched: Fetched) -> (String, bool) {
        match fetched {
            Fetched::Text { text, kept } => (text, kept),
            other => panic!("no text: {other:?}"),
        }
    }

    #[test]
    fn fetches_get_the_text_the_gestures_press_gave_and_press_nothing() {
        for (verdict, kept) in [
            (PressVerdict::Keep(()), true),
            (PressVerdict::PutBack("why".into()), false),
        ] {
            let (copier, board, _listener, inbox) = fetching("chat words");
            press_and_judge(&copier, &board, &inbox, verdict);
            assert_eq!(inbox.copied(), CopiedState::Text);
            for keep in [false, true] {
                let fetched = fetch(&copier.clone(), &board, &inbox, keep);
                assert_eq!(text_of(fetched), ("chat words".into(), kept));
            }
            assert_eq!(presses(&board), 1, "the copier's press alone");
            assert_eq!(inbox.copied(), CopiedState::Text, "still kept");
        }
    }

    #[test]
    fn a_fetch_after_a_press_with_no_text_gives_no_text_and_presses_nothing() {
        let (copier, board, _listener, inbox) = fetching("chat words");
        set(&board, |state| state.copies_nothing = true);
        drop(press(&copier, &board, &inbox));
        assert_eq!(inbox.copied(), CopiedState::NoText);
        let fetched = fetch(&copier.clone(), &board, &inbox, false);
        assert!(matches!(fetched, Fetched::NoText), "{fetched:?}");
        assert_eq!(presses(&board), 1);
    }

    #[test]
    fn a_fetch_during_an_awaited_press_waits_for_its_text() {
        let (copier, board, _listener, inbox) = fetching("chat words");
        let pill = copier.clone();
        set(&board, |state| state.copies_nothing = true);
        let press = press(&copier, &board, &inbox);
        assert_eq!(inbox.copied(), CopiedState::Awaited);
        let calls = AtomicUsize::new(0);
        let fetched = thread::scope(|scope| {
            let fetching =
                scope.spawn(|| counted_fetch(&pill, &board, &inbox, inbox.gestures(), &calls));
            wait_calls(&calls, 2);
            board.copy("chat words", false);
            let Some(Waited::Changed(press)) = copier.check(&board, &inbox, press) else {
                panic!("the app copied");
            };
            let judged = copier.judge(
                &board,
                &inbox,
                &press,
                || true,
                |_| PressVerdict::<()>::PutBack("why".into()),
            );
            assert!(matches!(judged, Ok(Judged::PutBack(_))), "{judged:?}");
            fetching.join().unwrap().unwrap()
        });
        assert_eq!(text_of(fetched), ("chat words".into(), false));
        assert_eq!(presses(&board), 1, "never pressed again");
    }

    #[test]
    fn an_awaited_press_that_ends_with_no_text_gives_no_text_and_no_second_press() {
        let (copier, board, _listener, inbox) = fetching("chat words");
        let pill = copier.clone();
        set(&board, |state| state.copies_nothing = true);
        let press = press(&copier, &board, &inbox);
        let calls = AtomicUsize::new(0);
        let fetched = thread::scope(|scope| {
            let fetching =
                scope.spawn(|| counted_fetch(&pill, &board, &inbox, inbox.gestures(), &calls));
            wait_calls(&calls, 2);
            drop(press);
            fetching.join().unwrap().unwrap()
        });
        assert!(matches!(fetched, Fetched::NoText), "{fetched:?}");
        let again = fetch(&pill, &board, &inbox, false);
        assert!(matches!(again, Fetched::NoText), "{again:?}");
        assert_eq!(presses(&board), 1);
    }

    #[test]
    fn a_fetch_waiting_for_a_press_gives_up_at_a_new_gesture() {
        let (copier, board, _listener, inbox) = fetching("chat words");
        set(&board, |state| state.copies_nothing = true);
        let _press = press(&copier, &board, &inbox);
        let gestures = inbox.gestures();
        let calls = AtomicUsize::new(0);
        let fetched = thread::scope(|scope| {
            let fetching = scope.spawn(|| counted_fetch(&copier, &board, &inbox, gestures, &calls));
            wait_calls(&calls, 2);
            inbox.hub.take(click());
            fetching.join().unwrap().unwrap()
        });
        assert!(matches!(fetched, Fetched::Gone), "{fetched:?}");
        assert_eq!(presses(&board), 1);
    }

    #[test]
    fn a_fetch_with_nothing_pressed_presses_once_and_puts_back_or_keeps_as_the_users() {
        let (pill, board, _listener, inbox) = fetching("chat words");
        let fetched = fetch(&pill, &board, &inbox, false);
        assert_eq!(text_of(fetched), ("chat words".into(), false));
        assert_eq!(presses(&board), 1);
        board.state(|state| assert!(state.text == "earlier" && state.restores == 1));
        assert_eq!(inbox.copied(), CopiedState::Text, "kept for the gesture");
        let own = lock(&pill.marks);
        assert_eq!(own.press_until, None);
        assert_eq!(
            own.at(board.change_count()).map(|own| own.recorded),
            Some(true)
        );
        drop(own);
        let again = fetch(&pill, &board, &inbox, true);
        assert_eq!(text_of(again), ("chat words".into(), false), "what it did");
        assert_eq!(presses(&board), 1, "no second press");
        board.state(|state| assert!(state.restores == 1));

        let (pill, board, _listener, inbox) = fetching("chat words");
        let fetched = fetch(&pill, &board, &inbox, true);
        assert_eq!(text_of(fetched), ("chat words".into(), true));
        assert_eq!(presses(&board), 1);
        board.state(|state| assert!(state.text == "chat words" && state.restores == 0));
        let own = lock(&pill.marks);
        assert_eq!((own.press_until, own.last), (None, None));
        drop(own);
        let again = fetch(&pill, &board, &inbox, false);
        assert_eq!(text_of(again), ("chat words".into(), true), "what it did");
        assert_eq!(presses(&board), 1, "no second press");
    }

    /// Keeps the app's copy as a likely password on a board whose writes raise the count by
    /// `rise`, after `set` changed it; the outcome, the marks and the board.
    fn kept_concealed(
        rise: i64,
        set: impl FnOnce(&mut BoardState),
    ) -> (Judged<()>, OwnWrites, Board) {
        let (engine, board, listener) = rig("chat words");
        {
            let mut state = board.0.lock().unwrap();
            state.write_extra = rise - 1;
            set(&mut state);
        }
        let inbox = listener.inbox();
        let press = press(&engine, &board, &inbox);
        let Waited::Changed(press) = engine.first_wait(&board, press) else {
            panic!("the app copied");
        };
        let judged = engine.judge(
            &board,
            &inbox,
            &press,
            || true,
            |_| PressVerdict::KeepConcealed(()),
        );
        let judged = match judged {
            Ok(judged) => judged,
            Err(error) => {
                assert!(
                    format!("{error:#}").contains("the write failed"),
                    "{error:#}"
                );
                Judged::Overtaken
            }
        };
        let own = std::mem::take(&mut *lock(&engine.marks));
        (judged, own, board)
    }

    #[test]
    fn a_concealed_write_again_is_ours_whatever_it_raises_the_count_by() {
        for rise in [1, 2, 5, 7] {
            let (outcome, own, board) = kept_concealed(rise, |_| {});
            assert!(
                matches!(outcome, Judged::Kept(())),
                "rise {rise}: {outcome:?}"
            );
            let count = 2 + rise;
            assert_eq!(board.change_count(), count, "rise {rise}");
            let ours = OwnWrite {
                count,
                recorded: true,
            };
            assert_eq!(own.last, Some(ours), "rise {rise}");
            board.state(|state| assert!(state.text == "chat words" && state.concealed));
        }
    }

    #[test]
    fn a_copy_right_after_the_concealed_write_is_not_ours() {
        for rise in [1, 2, 5, 7] {
            let (outcome, own, board) =
                kept_concealed(rise, |state| state.after_write = Some("the user's copy"));
            assert!(
                matches!(outcome, Judged::Kept(())),
                "rise {rise}: {outcome:?}"
            );
            assert_eq!(board.change_count(), 2 + rise + 1, "rise {rise}");
            assert_eq!(own.last.map(|own| own.count), Some(2 + rise), "rise {rise}");
            assert_eq!(
                own.at(board.change_count()),
                None,
                "rise {rise}: the user's"
            );
        }
    }

    #[test]
    fn a_failed_concealed_write_leaves_only_the_apps_copy_marked() {
        for rise in [1, 5] {
            let (_, own, board) = kept_concealed(rise, |state| state.write_fails = true);
            assert_eq!(board.change_count(), 2, "rise {rise}: nothing written");
            let copied = OwnWrite {
                count: 2,
                recorded: true,
            };
            assert_eq!(own.last, Some(copied), "rise {rise}");
        }
    }

    #[test]
    fn kept_as_the_users_leaves_no_own_write_mark() {
        let (outcome, own, board) = judged("chat words", PressVerdict::KeepAsUsers(()));
        assert!(matches!(outcome, Judged::Kept(())), "{outcome:?}");
        assert_eq!((own.press_until, own.last), (None, None));
        board.state(|state| assert!(state.text == "chat words" && !state.concealed));
    }

    #[test]
    fn the_hub_keeps_a_presss_text_only_for_a_fetcher_and_the_gesture() {
        let (engine, board, mut listener) = rig("chat words");
        let inbox = listener.inbox();
        let kept = || {
            !matches!(
                lock(&inbox.hub.copied).slot,
                None | Some((_, CopiedText::Forgotten))
            )
        };
        press_and_judge(&engine, &board, &inbox, PressVerdict::Keep(()));
        assert!(!kept(), "no fetcher");
        assert_eq!(inbox.copied(), CopiedState::Empty);

        listener.set_fetching(true);
        press_and_judge(&engine, &board, &inbox, PressVerdict::Keep(()));
        assert_eq!(inbox.copied(), CopiedState::Text);
        inbox.hub.take(click());
        assert!(!kept(), "a new gesture");

        press_and_judge(&engine, &board, &inbox, PressVerdict::Keep(()));
        inbox.forget_copied(inbox.gestures());
        assert!(!kept(), "no longer wanted");
        inbox.hub.take(click());

        press_and_judge(&engine, &board, &inbox, PressVerdict::Keep(()));
        listener.set_fetching(false);
        assert!(!kept(), "the fetcher stopped fetching");

        listener.set_fetching(true);
        press_and_judge(&engine, &board, &inbox, PressVerdict::Keep(()));
        listener.stop();
        assert!(!kept(), "the fetcher stopped");
    }

    #[test]
    fn an_expired_press_whose_successor_pressed_is_overtaken_and_touches_nothing() {
        let (engine, board, _listener, inbox) = fetching("chat words");
        let now = Arc::new(Mutex::new(Instant::now()));
        let (a, b) = (timed(&engine, &now), timed(&engine, &now));
        set(&board, |state| state.copies_nothing = true);
        let first = press(&a, &board, &inbox);
        *now.lock().unwrap() += PRESS_PENDING;
        set(&board, |state| state.copies_nothing = false);
        let second = press(&b, &board, &inbox);
        let mark = lock(&b.marks).press_until;
        let judged = a.judge(
            &board,
            &inbox,
            &first,
            || true,
            |_| -> PressVerdict<()> { panic!("no verdict asked") },
        );
        assert!(matches!(judged, Ok(Judged::Overtaken)), "{judged:?}");
        drop(first);
        board.state(|state| assert!(state.text == "chat words" && state.restores == 0));
        assert_eq!(lock(&b.marks).press_until, mark, "the successor's mark");
        assert_eq!(lock(&b.marks).last, None);
        assert_eq!(inbox.copied(), CopiedState::Awaited, "the successor's");
        let Waited::Changed(second) = b.first_wait(&board, second) else {
            panic!("the app copied");
        };
        let judged = b.judge(&board, &inbox, &second, || true, |_| PressVerdict::Keep(()));
        assert!(matches!(judged, Ok(Judged::Kept(()))), "{judged:?}");
    }

    #[test]
    fn a_press_that_did_not_happen_leaves_the_hub_empty_and_a_fetch_presses_after_it() {
        for fails in [false, true] {
            let (engine, board, _listener, inbox) = fetching("chat words");
            set(&board, |state| {
                state.not_front = !fails;
                state.press_fails = fails;
            });
            let pressing = press_with(&engine, &board, &inbox, engine.prepare(&board).unwrap());
            assert!(
                matches!(
                    &pressing,
                    Ok(Pressing::NotPressed(NotPressed::NotFront(error))) if error.is_some() == fails
                ),
                "{pressing:?}"
            );
            assert_eq!(inbox.copied(), CopiedState::Empty);
            assert_eq!(lock(&engine.marks).press_until, None);
            set(&board, |state| {
                (state.not_front, state.press_fails) = (false, false)
            });
            let fetched = fetch(&engine, &board, &inbox, false);
            assert_eq!(text_of(fetched), ("chat words".into(), false));
            assert_eq!(presses(&board), 1, "the fetch's own press");
        }
    }

    #[test]
    fn a_forgotten_gesture_keeps_no_press_until_the_next_gesture() {
        let (engine, board, _listener, inbox) = fetching("chat words");
        let awaited = press(&engine, &board, &inbox);
        assert_eq!(inbox.copied(), CopiedState::Awaited);
        inbox.forget_copied(inbox.gestures());
        assert_eq!(
            inbox.copied(),
            CopiedState::Empty,
            "forgotten while awaited"
        );
        let Waited::Changed(awaited) = engine.first_wait(&board, awaited) else {
            panic!("the app copied");
        };
        let judged = engine.judge(
            &board,
            &inbox,
            &awaited,
            || true,
            |_| PressVerdict::Keep(()),
        );
        assert!(matches!(judged, Ok(Judged::Kept(()))), "{judged:?}");
        drop(awaited);
        assert_eq!(
            inbox.copied(),
            CopiedState::Empty,
            "the awaited press ended"
        );

        let again = press(&engine, &board, &inbox);
        assert_eq!(
            inbox.copied(),
            CopiedState::Empty,
            "a new press at the gesture"
        );
        drop(again);
        press_and_judge(&engine, &board, &inbox, PressVerdict::Keep(()));
        assert_eq!(inbox.copied(), CopiedState::Empty, "a new press judged");

        inbox.hub.take(click());
        press_and_judge(&engine, &board, &inbox, PressVerdict::Keep(()));
        assert_eq!(inbox.copied(), CopiedState::Text, "the next gesture");
    }

    #[test]
    fn a_fetch_whose_caller_closes_after_its_press_still_puts_back_and_is_gone() {
        let (pill, board, _listener, inbox) = fetching("chat words");
        let fetched = pill
            .fetch_text(
                &board,
                &inbox,
                &offer(),
                inbox.gestures(),
                false,
                || presses(&board) == 0,
                allow,
            )
            .unwrap();
        assert!(matches!(fetched, Fetched::Gone), "{fetched:?}");
        assert_eq!(presses(&board), 1);
        board.state(|state| assert!(state.text == "earlier" && state.restores == 1));
        assert_eq!(lock(&pill.marks).press_until, None);
    }

    #[test]
    fn a_gesture_during_the_fetchers_own_press_is_gone_and_leaves_the_copy() {
        let (pill, board, _listener, inbox) = fetching("chat words");
        let hub = inbox.hub.clone();
        set(&board, |state| {
            state.on_press = Some(Box::new(move || hub.take(click())));
        });
        let gestures = inbox.gestures();
        let fetched = pill
            .fetch_text(&board, &inbox, &offer(), gestures, false, || true, allow)
            .unwrap();
        assert!(matches!(fetched, Fetched::Gone), "{fetched:?}");
        assert_eq!(presses(&board), 1);
        board.state(|state| assert!(state.text == "chat words" && state.restores == 0));
        assert_eq!(lock(&pill.marks).press_until, None);
    }

    #[test]
    fn a_gesture_while_the_fetchers_own_press_copied_nothing_ends_its_mark_at_once() {
        let (engine, board, _listener, inbox) = fetching("chat words");
        let (pill, now) = stepping(&engine, PRESS_WAIT);
        set(&board, |state| state.copies_nothing = true);
        let hub = inbox.hub.clone();
        let mark = at_press(&board, engine.marks(), move || {
            hub.take(click());
        });
        let gestures = inbox.gestures();
        let fetched = pill
            .fetch_text(&board, &inbox, &offer(), gestures, false, || true, allow)
            .unwrap();
        assert!(matches!(fetched, Fetched::Gone), "{fetched:?}");
        assert_eq!(presses(&board), 1);
        assert_eq!(lock(&pill.marks).press_until, None);
        let until = mark.lock().unwrap().expect("marked at the press");
        assert!(*now.lock().unwrap() < until, "ended before its time");
    }

    #[test]
    fn the_fetchers_own_press_that_copies_nothing_gives_no_text_at_its_time() {
        let (engine, board, _listener, inbox) = fetching("chat words");
        let (pill, now) = stepping(&engine, PRESS_WAIT);
        set(&board, |state| state.copies_nothing = true);
        let mark = at_press(&board, engine.marks(), || {});
        let fetched = fetch(&pill, &board, &inbox, false);
        assert!(matches!(fetched, Fetched::NoText), "{fetched:?}");
        assert_eq!(presses(&board), 1);
        assert_eq!(lock(&pill.marks).press_until, None);
        assert_eq!(inbox.copied(), CopiedState::NoText);
        let until = mark.lock().unwrap().expect("marked at the press");
        assert!(*now.lock().unwrap() >= until, "not before its time");
    }

    #[test]
    fn a_fetch_waits_for_an_awaited_press_its_time_and_the_wait_more() {
        let (engine, board, _listener, inbox) = fetching("chat words");
        let now = Arc::new(Mutex::new(Instant::now()));
        let copier = timed(&engine, &now);
        set(&board, |state| state.copies_nothing = true);
        let deadline = *now.lock().unwrap() + PRESS_PENDING + PRESS_WAIT;
        let _awaited = press(&copier, &board, &inbox);
        let calls = AtomicUsize::new(0);
        let alive = || {
            match calls.fetch_add(1, Ordering::SeqCst) {
                1 => *now.lock().unwrap() = deadline - PRESS_POLL,
                2 => *now.lock().unwrap() = deadline,
                _ => {}
            }
            true
        };
        let fetched = copier
            .fetch_text(
                &board,
                &inbox,
                &offer(),
                inbox.gestures(),
                false,
                alive,
                allow,
            )
            .unwrap();
        assert!(matches!(fetched, Fetched::NoText), "{fetched:?}");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            4,
            "two turns and the checks around them"
        );
        assert_eq!(presses(&board), 1);
    }

    #[test]
    fn a_fetch_while_an_earlier_gestures_press_is_awaited_is_busy() {
        let (copier, board, _listener, inbox) = fetching("chat words");
        set(&board, |state| state.copies_nothing = true);
        let _awaited = press(&copier, &board, &inbox);
        inbox.hub.take(click());
        let fetched = fetch(&copier.clone(), &board, &inbox, false);
        assert!(
            matches!(fetched, Fetched::NotPressed(NotPressed::Busy)),
            "{fetched:?}"
        );
        assert_eq!(presses(&board), 1);
    }

    #[test]
    fn a_fetch_that_does_not_press_tells_why() {
        let (pill, board, _listener, inbox) = fetching("chat words");
        set(&board, |state| state.inexact = true);
        let fetched = fetch(&pill, &board, &inbox, false);
        assert!(
            matches!(fetched, Fetched::NotPressed(NotPressed::NotExact)),
            "{fetched:?}"
        );
        set(&board, |state| state.inexact = false);

        let calls = AtomicUsize::new(0);
        let fetched = pill
            .fetch_text(
                &board,
                &inbox,
                &offer(),
                inbox.gestures(),
                false,
                || calls.fetch_add(1, Ordering::SeqCst) != 1,
                allow,
            )
            .unwrap();
        assert!(
            matches!(fetched, Fetched::NotPressed(NotPressed::Changed)),
            "{fetched:?}"
        );
        let calls = AtomicUsize::new(0);
        let fetched = pill
            .fetch_text(
                &board,
                &inbox,
                &offer(),
                inbox.gestures(),
                false,
                || calls.fetch_add(1, Ordering::SeqCst) == 0,
                allow,
            )
            .unwrap();
        assert!(matches!(fetched, Fetched::Gone), "{fetched:?}");

        assert_eq!(presses(&board), 0);
        assert_eq!(lock(&pill.marks).press_until, None);
        assert_eq!(inbox.copied(), CopiedState::Empty);
    }

    #[test]
    fn a_fetch_asks_may_press_on_the_read_it_presses_over_and_a_refusal_presses_nothing() {
        let (engine, board, _listener, inbox) = fetching("chat words");
        let mut asked = Vec::new();
        let fetched = engine
            .fetch_text(
                &board,
                &inbox,
                &offer(),
                inbox.gestures(),
                false,
                || true,
                |prepared| {
                    asked.push((prepared.count, prepared.read.clone()));
                    Err("as told".into())
                },
            )
            .unwrap();
        assert!(
            matches!(&fetched, Fetched::Refused(why) if why == "as told"),
            "{fetched:?}"
        );
        let earlier = PasteboardRead::Content {
            content: PasteboardContent::Text("earlier".into()),
            source_app: None,
            rich: RichText::default(),
        };
        assert_eq!(asked, [(board.change_count(), earlier)], "asked once");
        assert_eq!(presses(&board), 0);
        board.state(|state| assert!(state.text == "earlier" && state.restores == 0));
        assert_eq!(lock(&engine.marks).press_until, None);
        assert_eq!(inbox.copied(), CopiedState::Empty, "the hub keeps nothing");

        let fetched = fetch(&engine, &board, &inbox, false);
        assert_eq!(text_of(fetched), ("chat words".into(), false));
        assert_eq!(presses(&board), 1, "an allowed fetch presses after it");
        let kept = engine
            .fetch_text(
                &board,
                &inbox,
                &offer(),
                inbox.gestures(),
                false,
                || true,
                |_| -> Result<(), String> { panic!("not asked for the gesture's press") },
            )
            .unwrap();
        assert_eq!(text_of(kept), ("chat words".into(), false));
        assert_eq!(presses(&board), 1);
    }

    #[test]
    fn a_press_overtaken_while_its_verdict_runs_touches_nothing() {
        for verdict in [PressVerdict::PutBack("why".into()), PressVerdict::Keep(())] {
            let (engine, board, _listener, inbox) = fetching("chat words");
            let now = Arc::new(Mutex::new(Instant::now()));
            let (a, b) = (timed(&engine, &now), timed(&engine, &now));
            let first = press(&a, &board, &inbox);
            let Waited::Changed(first) = a.first_wait(&board, first) else {
                panic!("the app copied");
            };
            let (mut successor, mut mark) = (None, None);
            let judged = a.judge(
                &board,
                &inbox,
                &first,
                || true,
                |_| {
                    *now.lock().unwrap() += PRESS_PENDING;
                    set(&board, |state| state.copies_nothing = true);
                    successor = Some(press(&b, &board, &inbox));
                    mark = lock(&b.marks).press_until;
                    verdict
                },
            );
            assert!(matches!(judged, Ok(Judged::Overtaken)), "{judged:?}");
            assert!(mark.is_some(), "the successor pressed");
            drop(first);
            assert_eq!(lock(&b.marks).press_until, mark, "the successor's mark");
            assert_eq!(lock(&b.marks).last, None, "nothing marked");
            board.state(|state| assert!(state.restores == 0 && !state.concealed));
            assert_eq!(inbox.copied(), CopiedState::Awaited, "the successor's");
            assert_eq!(presses(&board), 2);
            drop(successor);
        }
    }

    #[test]
    fn a_change_overtaken_with_no_later_press_ends_the_press_and_stays() {
        for (during_read, alive, left) in [
            (Some("the user's copy"), true, "the user's copy"),
            (None, false, "chat words"),
        ] {
            let (engine, board, _listener, inbox) = fetching("chat words");
            let first = press(&engine, &board, &inbox);
            let Waited::Changed(first) = engine.first_wait(&board, first) else {
                panic!("the app copied");
            };
            set(&board, |state| state.during_read = during_read);
            let judged = engine.judge(
                &board,
                &inbox,
                &first,
                || alive,
                |_| -> PressVerdict<()> { panic!("no verdict asked") },
            );
            assert!(matches!(judged, Ok(Judged::Overtaken)), "{judged:?}");
            let own = |engine: &PressEngine| {
                let own = lock(&engine.marks);
                (own.press_until, own.last)
            };
            assert_eq!(own(&engine), (None, None), "ended before it is dropped");
            assert_eq!(inbox.copied(), CopiedState::NoText);
            board.state(|state| assert!(state.text == left && state.restores == 0));
            let second = press(&engine, &board, &inbox);
            let mark = own(&engine);
            drop(first);
            assert_eq!(own(&engine), mark, "the next press's mark");
            drop(second);
        }
    }

    #[test]
    fn debug_of_a_press_error_prints_its_chain_on_one_line() {
        let error = anyhow::anyhow!("no menu").context("pressing Copy");
        let fetched = Fetched::NotPressed(NotPressed::NotFront(Some(error)));
        assert_eq!(
            format!("{fetched:?}"),
            "NotPressed(NotFront(pressing Copy: no menu))"
        );
    }

    #[test]
    fn debug_of_a_fetched_text_prints_its_length_alone() {
        let fetched = Fetched::Text {
            text: "chat words".into(),
            kept: true,
        };
        let printed = format!("{fetched:?}");
        assert!(!printed.contains("chat words"), "{printed}");
        assert!(printed.contains("10"), "{printed}");
    }
}
