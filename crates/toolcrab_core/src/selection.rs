//! Selections in other apps for the features that listen to them: one `SelectionHub` for the
//! app makes one source and one watch, hands every gesture to each `Listener` that watches, and
//! shares a read in flight with every listener asking for the same end (`Inbox::read`); nothing
//! read is kept once the read ends. What a listener judged or pressed before stays with it, but
//! for what an app's pressed Copy gave: while a listener fetches (`Listener::set_fetching`), the
//! hub keeps it for the gesture it was pressed at, until the next gesture, until the fetchers
//! forget that gesture (`Inbox::forget_copied`) or until the last fetcher stops fetching.
//! `PressEngine` presses an app's own Copy for any feature (`press`, `fetch_text`). The selected
//! text is never logged.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use anyhow::Result;
use toolcrab_platform::{
    PressWindow, Selected, SelectionEnd, SelectionGesture, SelectionSource, SelectionWatch,
};

mod apps;
mod press;

pub use apps::{is_own_app, is_protected, shows_a_panel_above_selection};
pub use press::{
    ChangeBy, Fetched, Judged, Marks, NotPressed, OwnWrite, OwnWrites, PRESS_PENDING, PRESS_POLL,
    PRESS_WAIT, Prepared, Press, PressEngine, PressVerdict, Pressing, SNAPSHOT_CAP, Waited,
    read_clipboard,
};

/// The fewest characters (without the surrounding whitespace) a copied selection has.
pub const MIN_CHARS: usize = 2;

/// Whether `text` has fewer than `MIN_CHARS` characters without the surrounding whitespace.
pub fn too_short(text: &str) -> bool {
    text.trim().chars().nth(MIN_CHARS - 1).is_none()
}

/// Why a gesture never presses an app's own Copy, whatever the app and the switches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoPress {
    /// A window under the press moved or changed size: a window drag or resize.
    WindowMoved,
    /// The press was on a window's title bar: a window drag, or a double click that zooms.
    TitleBar,
    /// The same press and release in the same app as the last press, with no click between:
    /// the same selection again.
    Again,
}

/// Whether a finished gesture may press an app's Copy (`None`, else why not), from where its
/// press landed (`window`) and whether it is the last pressed gesture again (`again`).
pub fn gesture_may_press(window: PressWindow, again: bool) -> Option<NoPress> {
    match window {
        PressWindow::Moved => Some(NoPress::WindowMoved),
        PressWindow::TitleBar => Some(NoPress::TitleBar),
        PressWindow::Content | PressWindow::Unknown => again.then_some(NoPress::Again),
    }
}

/// How long after its tree was switched on an app may still be building it, so a read that
/// finds nothing there is tried again.
pub const WARMING_FOR: Duration = Duration::from_secs(3);
/// When an empty read is tried again in an app whose tree is being built, counted from it.
pub const RETRIES: [Duration; 4] = [
    Duration::from_millis(300),
    Duration::from_millis(800),
    Duration::from_millis(1500),
    Duration::from_millis(2500),
];

/// When try `attempt` (from 0) reads again after an empty read in an app whose tree was set
/// about `warming` before it, counted from that read; `None`: give up.
fn retry_at(warming: Duration, attempt: usize) -> Option<Duration> {
    if warming > WARMING_FOR {
        return None;
    }
    RETRIES.get(attempt).copied()
}

type MakeSource = Box<dyn Fn() -> Result<Box<dyn SelectionSource>> + Send + Sync>;
type Clock = Box<dyn Fn() -> Instant + Send + Sync>;

/// The one source and watch of selections in other apps for the features that listen to it.
/// Cheap to clone; main thread only.
#[derive(Clone)]
pub struct SelectionHub {
    hub: Arc<Hub>,
    /// The one watch, while a listener watches.
    watch: Rc<RefCell<Option<Box<dyn SelectionWatch>>>>,
}

struct Hub {
    make: MakeSource,
    /// `None`: `Instant::now`.
    clock: Option<Clock>,
    /// The source while a listener holds it.
    source: Mutex<Option<Weak<dyn SelectionSource>>>,
    /// The listeners that watch.
    watching: Mutex<Vec<Arc<Waiting>>>,
    /// The end being read and its read, while that read is in flight and no gesture came since.
    reading: Mutex<Option<(SelectionEnd, Arc<Slot>)>>,
    gestures: AtomicU64,
    /// The reads of the source started since the last gesture.
    reads: AtomicU64,
    /// What a press of an app's Copy gave for the gesture it was made at, for the fetchers.
    copied: Mutex<Copied>,
}

/// The listeners that fetch, and what a press gave while one does.
#[derive(Default)]
struct Copied {
    fetchers: usize,
    /// The gesture count the press was made at, and what it gave.
    slot: Option<(u64, CopiedText)>,
}

impl Copied {
    /// Whether the slot holds the press `owner` made at `gestures` as awaited.
    fn awaits(&self, gestures: u64, owner: u64) -> bool {
        matches!(
            self.slot,
            Some((at, CopiedText::Awaited { owner: by, .. })) if at == gestures && by == owner
        )
    }
}

/// What a press of an app's Copy gave (`PressEngine::fetch_text`). No `Debug`: it holds text.
#[derive(Clone)]
enum CopiedText {
    /// The press `owner` is awaited until the time given.
    Awaited { owner: u64, until: Instant },
    /// Its plain text, and whether its copy was kept on the clipboard.
    Text { text: String, kept: bool },
    /// It ended with no plain text.
    NoText,
    /// The fetchers do not want this gesture's press (`Inbox::forget_copied`): nothing of it is
    /// kept.
    Forgotten,
}

/// What the hub keeps of a press of an app's Copy for the current gesture (`Inbox::copied`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopiedState {
    /// Nothing was pressed while a listener fetched, or the gesture was forgotten.
    Empty,
    /// A press is awaited.
    Awaited,
    /// A press gave plain text.
    Text,
    /// A press ended with no plain text.
    NoText,
}

/// One listener's newest finished selection not taken yet, with the gesture count it got, and
/// whether it stopped.
struct Waiting {
    state: Mutex<(Option<(SelectionEnd, u64)>, bool)>,
    wake: Condvar,
    on_click: Box<dyn Fn() + Send + Sync>,
    /// Whether a plain click's end is also put as the newest end (`Listener::set_clicks`).
    clicks: AtomicBool,
}

/// One read in flight, shared by everyone who asks for its end while it runs: `{:#}` of an
/// error.
#[derive(Default)]
struct Slot {
    read: Mutex<Option<Result<Option<Selected>, String>>>,
    done: Condvar,
}

/// A feature's registration with the hub; main thread only. Dropping it stops watching and
/// fetching and ends its `Inbox::next`.
pub struct Listener {
    hub: SelectionHub,
    inbox: Inbox,
    watching: bool,
    fetching: bool,
}

/// A listener's side for its own thread: its finished selections and their reads.
#[derive(Clone)]
pub struct Inbox {
    hub: Arc<Hub>,
    waiting: Arc<Waiting>,
    source: Arc<dyn SelectionSource>,
}

/// The listener stopped (`Inbox::next`).
#[derive(Debug)]
pub struct Stopped;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SelectionHub {
    /// A hub over the source `make` makes at the first `listen`; made again at a `listen`
    /// after a failure, or once no listener nor its `Inbox` holds it any more.
    pub fn new(
        make: impl Fn() -> Result<Box<dyn SelectionSource>> + Send + Sync + 'static,
    ) -> Self {
        Self::build(Box::new(make), None)
    }

    /// Like `new`, with `clock` as the time the retries of `Inbox::read` go by; their waits
    /// poll it, so a clock a test holds may move without waking them.
    pub fn with_clock(
        make: impl Fn() -> Result<Box<dyn SelectionSource>> + Send + Sync + 'static,
        clock: impl Fn() -> Instant + Send + Sync + 'static,
    ) -> Self {
        Self::build(Box::new(make), Some(Box::new(clock)))
    }

    fn build(make: MakeSource, clock: Option<Clock>) -> Self {
        Self {
            hub: Arc::new(Hub {
                make,
                clock,
                source: Mutex::default(),
                watching: Mutex::default(),
                reading: Mutex::default(),
                gestures: AtomicU64::new(0),
                reads: AtomicU64::new(0),
                copied: Mutex::default(),
            }),
            watch: Rc::default(),
        }
    }

    /// Registers a listener, not watching yet; `on_click` is called on the watch's thread at
    /// each plain click while it watches, and may be called once more just after it stopped.
    /// Errs when no source can be made.
    pub fn listen(&self, on_click: impl Fn() + Send + Sync + 'static) -> Result<Listener> {
        let source = {
            let mut source = lock(&self.hub.source);
            match source.as_ref().and_then(Weak::upgrade) {
                Some(made) => made,
                None => {
                    let made: Arc<dyn SelectionSource> = Arc::from((self.hub.make)()?);
                    *source = Some(Arc::downgrade(&made));
                    made
                }
            }
        };
        Ok(Listener {
            hub: self.clone(),
            inbox: Inbox {
                hub: self.hub.clone(),
                waiting: Arc::new(Waiting {
                    state: Mutex::default(),
                    wake: Condvar::new(),
                    on_click: Box::new(on_click),
                    clicks: AtomicBool::new(false),
                }),
                source,
            },
            watching: false,
            fetching: false,
        })
    }
}

impl Hub {
    fn now(&self) -> Instant {
        self.clock
            .as_ref()
            .map_or_else(Instant::now, |clock| clock())
    }

    /// Hands `gesture` to every listener that watches; after any gesture no asker joins the
    /// read in flight, and the hub keeps nothing of an earlier press of an app's Copy. A click
    /// drops an end a listener has not taken yet; a listener that asked for clicks then gets
    /// the click's end as its newest.
    fn take(&self, gesture: SelectionGesture) {
        let gestures = {
            // Counted under the slot, which is checked against the count under it.
            let mut copied = lock(&self.copied);
            copied.slot = None;
            self.gestures.fetch_add(1, Ordering::SeqCst) + 1
        };
        *lock(&self.reading) = None;
        self.reads.store(0, Ordering::SeqCst);
        let watching = lock(&self.watching).clone();
        for waiting in &watching {
            match gesture {
                SelectionGesture::Selected(end) => {
                    lock(&waiting.state).0 = Some((end, gestures));
                    waiting.wake.notify_one();
                }
                SelectionGesture::Click(end) => {
                    lock(&waiting.state).0 = None;
                    (waiting.on_click)();
                    if waiting.clicks.load(Ordering::SeqCst) {
                        lock(&waiting.state).0 = Some((end, gestures));
                        waiting.wake.notify_one();
                    }
                }
            }
        }
    }

    /// Keeps the press `owner`, made at the gesture count `gestures`, as awaited until `until`,
    /// while a listener fetches, no gesture came since and that gesture is not forgotten.
    fn copy_awaited(&self, gestures: u64, owner: u64, until: Instant) {
        let mut copied = lock(&self.copied);
        let forgotten = matches!(copied.slot, Some((at, CopiedText::Forgotten)) if at == gestures);
        if copied.fetchers > 0 && self.gestures.load(Ordering::SeqCst) == gestures && !forgotten {
            copied.slot = Some((gestures, CopiedText::Awaited { owner, until }));
        }
    }

    /// Ends the awaited press `owner` made at `gestures` with its text and whether it was kept
    /// (`None`: no plain text); nothing when the hub does not keep that press as awaited.
    fn copy_ended(&self, gestures: u64, owner: u64, text: Option<(String, bool)>) {
        let mut copied = lock(&self.copied);
        if copied.awaits(gestures, owner) {
            let ended = text.map_or(CopiedText::NoText, |(text, kept)| CopiedText::Text {
                text,
                kept,
            });
            copied.slot = Some((gestures, ended));
        }
    }

    /// Drops the awaited press `owner` made at `gestures`, whose Copy was not pressed after all;
    /// nothing when the hub does not keep that press as awaited.
    fn copy_not_pressed(&self, gestures: u64, owner: u64) {
        let mut copied = lock(&self.copied);
        if copied.awaits(gestures, owner) {
            copied.slot = None;
        }
    }

    /// A copy of what the hub keeps of the press made at `gestures`; takes nothing.
    fn copied_at(&self, gestures: u64) -> Option<CopiedText> {
        match &lock(&self.copied).slot {
            Some((at, text)) if *at == gestures => Some(text.clone()),
            _ => None,
        }
    }
}

impl Listener {
    /// The side for the listener's thread.
    pub fn inbox(&self) -> Inbox {
        self.inbox.clone()
    }

    /// Whether this listener watches.
    pub fn watching(&self) -> bool {
        self.watching
    }

    /// Starts (`on`) or stops this listener's watching; the hub watches while one listener
    /// does. Stopping drops the selection waiting to be taken. Errs when the watch cannot
    /// start, and the listener does not watch then.
    pub fn set_watching(&mut self, on: bool) -> Result<()> {
        if on == self.watching {
            return Ok(());
        }
        let hub = &self.hub.hub;
        if on {
            lock(&hub.watching).push(self.inbox.waiting.clone());
            if self.hub.watch.borrow().is_none() {
                let fan = hub.clone();
                match self
                    .inbox
                    .source
                    .watch(Box::new(move |gesture| fan.take(gesture)))
                {
                    Ok(watch) => *self.hub.watch.borrow_mut() = Some(watch),
                    Err(error) => {
                        self.forget();
                        return Err(error);
                    }
                }
            }
            self.watching = true;
            return Ok(());
        }
        self.forget();
        lock(&self.inbox.waiting.state).0 = None;
        self.watching = false;
        Ok(())
    }

    /// Leaves the listeners that watch; with none left, stops the watch.
    fn forget(&self) {
        let hub = &self.hub.hub;
        let none_left = {
            let mut watching = lock(&hub.watching);
            watching.retain(|waiting| !Arc::ptr_eq(waiting, &self.inbox.waiting));
            watching.is_empty()
        };
        if none_left {
            let watch = self.hub.watch.borrow_mut().take();
            drop(watch);
        }
    }

    /// Whether this listener gets plain clicks' ends (`set_clicks`).
    pub fn clicks(&self) -> bool {
        self.inbox.waiting.clicks.load(Ordering::SeqCst)
    }

    /// Asks (`on`) or stops asking for plain clicks' ends: while on and watching, a click's end
    /// is this listener's newest end, as a finished selection's is, after its `on_click`. Off by
    /// default; kept across `set_watching`.
    pub fn set_clicks(&mut self, on: bool) {
        self.inbox.waiting.clicks.store(on, Ordering::SeqCst);
    }

    /// Whether this listener fetches.
    pub fn fetching(&self) -> bool {
        self.fetching
    }

    /// Starts (`on`) or stops this listener's fetching: while one listener fetches, the hub
    /// keeps what a press of an app's Copy gives for the gesture it was made at
    /// (`PressEngine::fetch_text`); once none does, it drops it and keeps nothing. A press made
    /// before fetching is on is never kept, so switch it on before the gestures it fetches for.
    pub fn set_fetching(&mut self, on: bool) {
        if on == self.fetching {
            return;
        }
        let mut copied = lock(&self.hub.hub.copied);
        if on {
            copied.fetchers += 1;
        } else {
            copied.fetchers -= 1;
            if copied.fetchers == 0 {
                copied.slot = None;
            }
        }
        self.fetching = on;
    }

    /// Stops watching and fetching for good and ends `Inbox::next`, as dropping the listener
    /// does.
    pub fn stop(&mut self) {
        self.set_fetching(false);
        let _ = self.set_watching(false);
        lock(&self.inbox.waiting.state).1 = true;
        self.inbox.waiting.wake.notify_one();
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Ends the read in `slot` when dropped, also on unwind: fills `slot` with `read` (none: an
/// error), takes it out of `Hub::reading` if still there and wakes who waits for it.
struct Ending<'a> {
    hub: &'a Hub,
    slot: Arc<Slot>,
    read: Option<Result<Option<Selected>, String>>,
}

impl Drop for Ending<'_> {
    fn drop(&mut self) {
        let read = self
            .read
            .take()
            .unwrap_or_else(|| Err("the read of the selection failed".into()));
        *lock(&self.slot.read) = Some(read);
        {
            let mut reading = lock(&self.hub.reading);
            if reading
                .as_ref()
                .is_some_and(|(_, slot)| Arc::ptr_eq(slot, &self.slot))
            {
                *reading = None;
            }
        }
        self.slot.done.notify_all();
    }
}

impl Inbox {
    /// The source every listener reads, for what else a feature asks of it.
    pub fn source(&self) -> &dyn SelectionSource {
        self.source.as_ref()
    }

    /// How many gestures came while the hub watched.
    pub fn gestures(&self) -> u64 {
        self.hub.gestures.load(Ordering::SeqCst)
    }

    /// How many reads of the source started since the last gesture; an ask that joined a read
    /// in flight (`read`) starts none.
    pub fn reads(&self) -> u64 {
        self.hub.reads.load(Ordering::SeqCst)
    }

    /// Whether the listener was dropped.
    pub fn stopped(&self) -> bool {
        lock(&self.waiting.state).1
    }

    /// What the hub keeps of a press of an app's Copy for the current gesture.
    pub fn copied(&self) -> CopiedState {
        let copied = lock(&self.hub.copied);
        match &copied.slot {
            Some((at, text)) if *at == self.gestures() => match text {
                CopiedText::Awaited { .. } => CopiedState::Awaited,
                CopiedText::Text { .. } => CopiedState::Text,
                CopiedText::NoText => CopiedState::NoText,
                CopiedText::Forgotten => CopiedState::Empty,
            },
            _ => CopiedState::Empty,
        }
    }

    /// For every fetcher of the hub, until the next gesture: keeps nothing more of a press of
    /// an app's Copy at the gesture counted `gestures`, neither what it keeps now nor a press
    /// awaited or made later at it. Nothing once a newer gesture came.
    pub fn forget_copied(&self, gestures: u64) {
        let mut copied = lock(&self.hub.copied);
        if copied.fetchers > 0 && self.gestures() == gestures {
            copied.slot = Some((gestures, CopiedText::Forgotten));
        }
    }

    /// Waits for the next end and the gesture count it got (`gestures`), until `until` at most
    /// (`Ok(None)`); `Err` once stopped. A newer gesture replaces an end not taken: a newer end
    /// takes its place, a click leaves none.
    pub fn next(&self, until: Option<Instant>) -> Result<Option<(SelectionEnd, u64)>, Stopped> {
        let mut state = lock(&self.waiting.state);
        loop {
            if state.1 {
                return Err(Stopped);
            }
            if let Some(end) = state.0.take() {
                return Ok(Some(end));
            }
            state = match until {
                None => self
                    .waiting
                    .wake
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner),
                Some(until) => {
                    let Some(left) = until.checked_duration_since(Instant::now()) else {
                        return Ok(None);
                    };
                    self.waiting
                        .wake
                        .wait_timeout(state, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
            };
        }
    }

    /// Reads `end` as `read_warm` does: a listener asking while another reads the same end,
    /// with no gesture since, waits for that read and gets its result; a later ask reads again.
    pub fn read(&self, end: SelectionEnd) -> Result<Option<Selected>> {
        let (slot, first) = {
            let mut reading = lock(&self.hub.reading);
            match &*reading {
                Some((at, slot)) if *at == end => (slot.clone(), false),
                _ => {
                    let slot = Arc::<Slot>::default();
                    *reading = Some((end, slot.clone()));
                    self.hub.reads.fetch_add(1, Ordering::SeqCst);
                    (slot, true)
                }
            }
        };
        if !first {
            let mut read = lock(&slot.read);
            loop {
                if let Some(read) = read.as_ref() {
                    return read.clone().map_err(anyhow::Error::msg);
                }
                read = slot.done.wait(read).unwrap_or_else(PoisonError::into_inner);
            }
        }
        let mut ending = Ending {
            hub: &self.hub,
            slot,
            read: None,
        };
        let read = self.read_warm(end);
        ending.read = Some(match &read {
            Ok(selected) => Ok(selected.clone()),
            Err(error) => Err(format!("{error:#}")),
        });
        read
    }

    /// Reads `end`; when no text is found in an app whose tree is being built, reads again at
    /// `retry_at` (by the hub's clock) until text is found, a newer end comes, or the app leaves
    /// the front; then the last read.
    fn read_warm(&self, end: SelectionEnd) -> Result<Option<Selected>> {
        let source = self.source();
        let mut read = source.read(end);
        // Before `warming`, which tests wait for to move the time they hold.
        let missed = self.hub.now();
        let (Ok(None | Some(Selected::CanCopy(_))), Some((app, warming))) =
            (&read, source.warming())
        else {
            return read;
        };
        for attempt in 0.. {
            let Some(after) = retry_at(warming, attempt) else {
                break;
            };
            if self.newer_before(missed + after) {
                log::debug!("selection: no more tries, a newer selection came");
                break;
            }
            if source.warming().map(|(front, _)| front) != Some(app) {
                log::debug!("selection: no more tries, the app left the front");
                break;
            }
            read = source.read(end);
            let found = matches!(read, Ok(Some(Selected::Text(_))) | Err(_));
            log::debug!(
                "selection: try {} found {}",
                attempt + 1,
                if found { "an answer" } else { "no text" }
            );
            if found {
                return read;
            }
        }
        read
    }

    /// Waits until the hub's clock reaches `until` unless a newer end or the stop comes first
    /// (`true`).
    fn newer_before(&self, until: Instant) -> bool {
        let mut state = lock(&self.waiting.state);
        loop {
            if state.1 || state.0.is_some() {
                return true;
            }
            let mut left = until.saturating_duration_since(self.hub.now());
            if left.is_zero() {
                return false;
            }
            if self.hub.clock.is_some() {
                left = left.min(Duration::from_millis(1));
            }
            state = self
                .waiting
                .wake
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::sync::mpsc;
    use toolcrab_platform::{Editability, GestureKind, Pid, SelectionRead};

    #[test]
    fn a_moved_window_or_a_title_bar_never_presses_and_the_same_gesture_not_twice() {
        use PressWindow::{Content, Moved, TitleBar, Unknown};
        let cases = [
            (Moved, false, Some(NoPress::WindowMoved)),
            (Moved, true, Some(NoPress::WindowMoved)),
            (TitleBar, false, Some(NoPress::TitleBar)),
            (TitleBar, true, Some(NoPress::TitleBar)),
            (Content, false, None),
            (Content, true, Some(NoPress::Again)),
            (Unknown, false, None),
            (Unknown, true, Some(NoPress::Again)),
        ];
        for (window, again, expected) in cases {
            assert_eq!(
                gesture_may_press(window, again),
                expected,
                "{window:?} again {again}"
            );
        }
    }

    #[test]
    fn retries_follow_a_tree_switched_on_up_to_its_window_and_their_count() {
        let window = WARMING_FOR;
        let ms = Duration::from_millis;
        for warming in [Duration::ZERO, ms(1), window / 2, window] {
            let tries: Vec<_> = (0..)
                .map_while(|attempt| retry_at(warming, attempt))
                .collect();
            assert_eq!(tries, RETRIES, "{warming:?}");
        }
        for warming in [window + ms(1), window * 2, Duration::MAX] {
            assert_eq!(retry_at(warming, 0), None, "{warming:?}: built by now");
        }
        assert_eq!(retry_at(Duration::ZERO, 0), Some(ms(300)), "the first");
        assert_eq!(retry_at(Duration::ZERO, 3), Some(ms(2500)), "the last");
        assert_eq!(retry_at(Duration::ZERO, 4), None, "no more");
        assert_eq!(retry_at(Duration::ZERO, usize::MAX), None);
        assert!(
            RETRIES.windows(2).all(|pair| pair[0] < pair[1]),
            "later each time"
        );
    }
    /// A source whose reads can wait at a gate, then panic, answer `first` before a text, with a
    /// tree that may be `warming`; it counts its watches and reads.
    #[derive(Clone, Default)]
    struct Fake(Arc<FakeState>);

    type OnGesture = Box<dyn Fn(SelectionGesture) + Send>;

    #[derive(Default)]
    struct FakeState {
        on_gesture: Mutex<Option<OnGesture>>,
        watches: AtomicUsize,
        reads: AtomicUsize,
        held: Mutex<bool>,
        release: Condvar,
        panics: AtomicBool,
        first: Mutex<Vec<Option<Selected>>>,
        warming: Mutex<Option<(Pid, Duration)>>,
    }

    struct FakeWatch(Arc<FakeState>);

    impl SelectionWatch for FakeWatch {}

    impl Drop for FakeWatch {
        fn drop(&mut self) {
            *lock(&self.0.on_gesture) = None;
        }
    }

    impl SelectionSource for Fake {
        fn watch(
            &self,
            on_gesture: Box<dyn Fn(SelectionGesture) + Send>,
        ) -> Result<Box<dyn SelectionWatch>> {
            self.0.watches.fetch_add(1, Ordering::SeqCst);
            *lock(&self.0.on_gesture) = Some(on_gesture);
            Ok(Box::new(FakeWatch(self.0.clone())))
        }

        fn read(&self, _end: SelectionEnd) -> Result<Option<Selected>> {
            self.0.reads.fetch_add(1, Ordering::SeqCst);
            let mut held = lock(&self.0.held);
            while *held {
                held = self.0.release.wait(held).unwrap();
            }
            drop(held);
            assert!(!self.0.panics.load(Ordering::SeqCst), "the read panics");
            let mut first = lock(&self.0.first);
            Ok(if first.is_empty() {
                Some(text())
            } else {
                first.remove(0)
            })
        }

        fn warming(&self) -> Option<(Pid, Duration)> {
            *lock(&self.0.warming)
        }
    }

    impl Fake {
        /// Sends `gesture` to the live watch; false without one.
        fn gesture(&self, gesture: SelectionGesture) -> bool {
            lock(&self.0.on_gesture)
                .as_ref()
                .map(|on_gesture| on_gesture(gesture))
                .is_some()
        }

        fn hold(&self, held: bool) {
            *lock(&self.0.held) = held;
            self.0.release.notify_all();
        }

        fn reads(&self) -> usize {
            self.0.reads.load(Ordering::SeqCst)
        }
    }

    fn text() -> Selected {
        Selected::Text(SelectionRead {
            text: "hello world".into(),
            app: None,
            editability: Editability::ReadOnly,
            blocks: Vec::new(),
        })
    }

    fn end_at(x: f64) -> SelectionEnd {
        SelectionEnd {
            at: Some((x, 20.0)),
            ..SelectionEnd::default()
        }
    }

    fn plain_click() -> SelectionGesture {
        SelectionGesture::Click(SelectionEnd {
            kind: GestureKind::Click,
            ..SelectionEnd::default()
        })
    }

    fn click_at(x: f64) -> SelectionEnd {
        SelectionEnd {
            from: Some((x, 20.0)),
            kind: GestureKind::Click,
            ..end_at(x)
        }
    }

    fn hub(fake: &Fake) -> SelectionHub {
        let fake = fake.clone();
        SelectionHub::new(move || Ok(Box::new(fake.clone())))
    }

    fn watching(hub: &SelectionHub) -> Listener {
        let mut listener = hub.listen(|| {}).unwrap();
        listener.set_watching(true).unwrap();
        listener
    }

    /// How many hold the read in flight: the hub, its reader and each listener waiting for it.
    fn holding(hub: &SelectionHub) -> usize {
        lock(&hub.hub.reading)
            .as_ref()
            .map_or(0, |(_, slot)| Arc::strong_count(slot))
    }

    fn wait(done: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        true
    }

    #[test]
    fn two_listeners_asking_for_one_gesture_share_one_read() {
        let fake = Fake::default();
        let hub = hub(&fake);
        let (a, b) = (watching(&hub), watching(&hub));
        fake.hold(true);
        assert!(fake.gesture(SelectionGesture::Selected(end_at(1.0))));
        let (a, b) = (a.inbox(), b.inbox());
        let end = a.next(None).unwrap().unwrap();
        assert_eq!(b.next(None).unwrap(), Some(end), "both got it");
        let (end, _) = end;
        let first = std::thread::spawn(move || a.read(end).unwrap());
        assert!(wait(|| fake.reads() == 1), "the first asker reads");
        let second = std::thread::spawn(move || b.read(end).unwrap());
        assert!(
            wait(|| holding(&hub) == 3),
            "the second waits for that read"
        );
        fake.hold(false);
        assert_eq!(first.join().unwrap(), Some(text()));
        assert_eq!(second.join().unwrap(), Some(text()));
        assert_eq!(fake.reads(), 1, "read once");
        assert_eq!(fake.0.watches.load(Ordering::SeqCst), 1, "watched once");
        assert_eq!(holding(&hub), 0, "nothing kept");
    }

    #[test]
    fn the_reads_of_a_gesture_count_each_read_started_until_the_next_gesture() {
        let fake = Fake::default();
        let hub = hub(&fake);
        let (a, b) = (watching(&hub), watching(&hub));
        fake.hold(true);
        assert!(fake.gesture(SelectionGesture::Selected(end_at(1.0))));
        let (a, b) = (a.inbox(), b.inbox());
        let (end, _) = a.next(None).unwrap().unwrap();
        assert_eq!(a.reads(), 0, "none yet");
        let first = std::thread::spawn({
            let a = a.clone();
            move || a.read(end).unwrap()
        });
        assert!(wait(|| fake.reads() == 1));
        let joined = std::thread::spawn({
            let b = b.clone();
            move || b.read(end).unwrap()
        });
        assert!(wait(|| holding(&hub) == 3), "the second joined");
        fake.hold(false);
        first.join().unwrap();
        joined.join().unwrap();
        assert_eq!((a.reads(), b.reads()), (1, 1), "a joined ask starts none");
        b.read(end).unwrap();
        assert_eq!(a.reads(), 2, "an ask after the read ended starts one");
        assert!(fake.gesture(plain_click()));
        assert_eq!(a.reads(), 0, "a gesture starts the count again");
    }

    #[test]
    fn too_short_counts_the_characters_without_the_surrounding_whitespace() {
        let short = "a".repeat(MIN_CHARS - 1);
        for (text, want) in [
            (String::new(), true),
            ("   ".into(), true),
            (short.clone(), true),
            (format!("  {short}\n"), true),
            ("é".repeat(MIN_CHARS - 1), true),
            ("é".repeat(MIN_CHARS), false),
            (format!(" {} ", "b".repeat(MIN_CHARS)), false),
        ] {
            assert_eq!(too_short(&text), want, "{text:?}");
        }
    }

    #[test]
    fn a_listener_tells_whether_it_fetches_and_stops_fetching_when_stopped() {
        let fake = Fake::default();
        let hub = hub(&fake);
        let mut listener = watching(&hub);
        assert!(!listener.fetching());
        listener.set_fetching(true);
        assert!(listener.fetching());
        listener.stop();
        assert!(!listener.fetching() && !listener.watching());
    }

    #[test]
    fn an_ask_after_the_read_ended_reads_again() {
        let fake = Fake::default();
        let hub = hub(&fake);
        let (a, b) = (watching(&hub), watching(&hub));
        let end = end_at(1.0);
        assert!(fake.gesture(SelectionGesture::Selected(end)));
        assert_eq!(a.inbox().read(end).unwrap(), Some(text()));
        assert_eq!(holding(&hub), 0, "nothing kept");
        assert_eq!(b.inbox().read(end).unwrap(), Some(text()));
        assert_eq!(fake.reads(), 2, "read again");
    }

    #[test]
    fn after_a_gesture_an_ask_does_not_join_the_read_in_flight() {
        let fake = Fake::default();
        let hub = hub(&fake);
        let (a, b) = (watching(&hub), watching(&hub));
        let end = end_at(1.0);
        fake.hold(true);
        assert!(fake.gesture(SelectionGesture::Selected(end)));
        let (a, b) = (a.inbox(), b.inbox());
        let first = std::thread::spawn(move || a.read(end).unwrap());
        assert!(wait(|| fake.reads() == 1));
        // An equal end, as every end is on X11.
        assert!(fake.gesture(SelectionGesture::Selected(end)));
        let second = std::thread::spawn(move || b.read(end).unwrap());
        assert!(wait(|| fake.reads() == 2), "the later ask reads itself");
        fake.hold(false);
        assert_eq!(first.join().unwrap(), Some(text()));
        assert_eq!(second.join().unwrap(), Some(text()));
        assert_eq!(fake.reads(), 2);
        assert_eq!(holding(&hub), 0, "nothing kept");
    }

    #[test]
    fn a_reader_that_panics_gives_the_waiting_listener_an_error() {
        let fake = Fake::default();
        let hub = hub(&fake);
        let (a, b) = (watching(&hub), watching(&hub));
        let end = end_at(1.0);
        fake.hold(true);
        assert!(fake.gesture(SelectionGesture::Selected(end)));
        let (a, b) = (a.inbox(), b.inbox());
        let first = std::thread::spawn(move || a.read(end).map(drop));
        assert!(wait(|| fake.reads() == 1));
        let (sent, got) = mpsc::channel();
        std::thread::spawn(move || sent.send(b.read(end).map(drop)));
        assert!(
            wait(|| holding(&hub) == 3),
            "the second waits for that read"
        );
        fake.0.panics.store(true, Ordering::SeqCst);
        fake.hold(false);
        assert!(first.join().is_err(), "the reader panicked");
        let waited = got.recv_timeout(Duration::from_secs(5)).expect("no hang");
        assert!(waited.is_err(), "the waiting listener gets an error");
        assert_eq!(holding(&hub), 0, "nothing kept");
    }

    #[test]
    fn a_newer_end_ends_the_retries() {
        let fake = Fake::default();
        let at = Instant::now();
        let hub = SelectionHub::with_clock(
            {
                let fake = fake.clone();
                move || Ok(Box::new(fake.clone()))
            },
            move || at,
        );
        let listener = watching(&hub);
        *lock(&fake.0.warming) = Some((Pid(7), Duration::ZERO));
        lock(&fake.0.first).push(None);
        assert!(fake.gesture(SelectionGesture::Selected(end_at(1.0))));
        let inbox = listener.inbox();
        let (end, _) = inbox.next(None).unwrap().unwrap();
        let reading = std::thread::spawn(move || inbox.read(end).unwrap());
        assert!(wait(|| fake.reads() == 1));
        assert!(fake.gesture(SelectionGesture::Selected(end_at(2.0))));
        assert_eq!(reading.join().unwrap(), None, "the empty read, not retried");
        assert_eq!(fake.reads(), 1);
    }

    #[test]
    fn an_end_carries_its_count_and_a_click_drops_one_not_taken() {
        let fake = Fake::default();
        let hub = hub(&fake);
        let listener = watching(&hub);
        let inbox = listener.inbox();
        assert!(fake.gesture(SelectionGesture::Selected(end_at(1.0))));
        assert!(fake.gesture(SelectionGesture::Selected(end_at(2.0))));
        let taken = inbox.next(Some(Instant::now())).unwrap();
        assert!(fake.gesture(plain_click()));
        assert_eq!(
            taken,
            Some((end_at(2.0), 2)),
            "the count it was counted with"
        );
        assert_eq!(inbox.gestures(), 3);
        assert!(fake.gesture(SelectionGesture::Selected(end_at(3.0))));
        assert!(fake.gesture(plain_click()));
        assert_eq!(
            inbox.next(Some(Instant::now())).unwrap(),
            None,
            "the click dropped the end before it"
        );
    }

    #[test]
    fn a_click_is_handed_on_with_the_listeners_free() {
        let fake = Fake::default();
        let hub = hub(&fake);
        let free = Arc::new(AtomicBool::new(false));
        let mut listener = {
            let (inner, free) = (Arc::downgrade(&hub.hub), free.clone());
            hub.listen(move || {
                let inner = inner.upgrade().unwrap();
                free.store(inner.watching.try_lock().is_ok(), Ordering::SeqCst);
            })
            .unwrap()
        };
        listener.set_watching(true).unwrap();
        assert!(fake.gesture(plain_click()));
        assert!(
            free.load(Ordering::SeqCst),
            "on_click may touch the listeners"
        );
    }

    #[test]
    fn a_click_reaches_every_watching_listener() {
        let fake = Fake::default();
        let hub = hub(&fake);
        let clicks: Vec<Arc<AtomicUsize>> = (0..3).map(|_| Arc::default()).collect();
        let mut listeners: Vec<Listener> = clicks
            .iter()
            .map(|count| {
                let count = count.clone();
                hub.listen(move || {
                    count.fetch_add(1, Ordering::SeqCst);
                })
                .unwrap()
            })
            .collect();
        listeners[0].set_watching(true).unwrap();
        listeners[1].set_watching(true).unwrap();
        assert!(fake.gesture(plain_click()));
        let counts: Vec<usize> = clicks.iter().map(|c| c.load(Ordering::SeqCst)).collect();
        assert_eq!(counts, [1, 1, 0], "the third does not watch");
        assert_eq!(listeners[2].inbox().gestures(), 1);
    }

    /// A watching listener counting its `on_click` calls, asking for clicks or not.
    fn counting(hub: &SelectionHub, clicks: bool) -> (Listener, Arc<AtomicUsize>) {
        let count = Arc::new(AtomicUsize::new(0));
        let mut listener = {
            let count = count.clone();
            hub.listen(move || {
                count.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap()
        };
        listener.set_clicks(clicks);
        listener.set_watching(true).unwrap();
        (listener, count)
    }

    #[test]
    fn a_listener_that_asked_for_clicks_gets_a_clicks_end_in_place_of_one_not_taken() {
        let fake = Fake::default();
        let hub = hub(&fake);
        let (listener, clicked) = counting(&hub, true);
        assert!(listener.clicks());
        let inbox = listener.inbox();
        assert!(fake.gesture(SelectionGesture::Selected(end_at(1.0))));
        assert!(fake.gesture(SelectionGesture::Click(click_at(2.0))));
        assert_eq!(clicked.load(Ordering::SeqCst), 1, "its on_click was called");
        assert_eq!(
            inbox.next(Some(Instant::now())).unwrap(),
            Some((click_at(2.0), 2)),
            "the click's end with its count replaced the end not taken"
        );
        assert_eq!(inbox.next(Some(Instant::now())).unwrap(), None);
    }

    #[test]
    fn a_listener_that_did_not_ask_for_clicks_gets_no_clicks_end() {
        let fake = Fake::default();
        let hub = hub(&fake);
        let (listener, clicked) = counting(&hub, false);
        assert!(!listener.clicks(), "off by default");
        let inbox = listener.inbox();
        assert!(fake.gesture(SelectionGesture::Selected(end_at(1.0))));
        assert!(fake.gesture(SelectionGesture::Click(click_at(2.0))));
        assert_eq!(clicked.load(Ordering::SeqCst), 1);
        assert_eq!(inbox.next(Some(Instant::now())).unwrap(), None);
    }

    #[test]
    fn a_click_gives_its_end_only_to_the_listener_that_asked_until_it_stops_asking() {
        let fake = Fake::default();
        let hub = hub(&fake);
        let (mut asking, asking_clicked) = counting(&hub, true);
        let (plain, plain_clicked) = counting(&hub, false);
        let (asking_inbox, plain_inbox) = (asking.inbox(), plain.inbox());
        assert!(fake.gesture(SelectionGesture::Click(click_at(3.0))));
        assert_eq!(
            asking_inbox.next(Some(Instant::now())).unwrap(),
            Some((click_at(3.0), 1))
        );
        assert_eq!(plain_inbox.next(Some(Instant::now())).unwrap(), None);
        asking.set_clicks(false);
        assert!(!asking.clicks());
        assert!(fake.gesture(SelectionGesture::Click(click_at(4.0))));
        assert_eq!(
            asking_inbox.next(Some(Instant::now())).unwrap(),
            None,
            "no more ends once it stopped asking"
        );
        assert_eq!(asking_clicked.load(Ordering::SeqCst), 2);
        assert_eq!(plain_clicked.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn the_hub_watches_only_while_a_listener_wants_it() {
        let fake = Fake::default();
        let hub = hub(&fake);
        let end = SelectionGesture::Selected(end_at(1.0));
        let mut a = hub.listen(|| {}).unwrap();
        let mut b = hub.listen(|| {}).unwrap();
        assert!(!fake.gesture(end), "no listener watches");
        a.set_watching(true).unwrap();
        b.set_watching(true).unwrap();
        assert!(fake.gesture(end));
        a.set_watching(false).unwrap();
        assert!(fake.gesture(end), "b still watches");
        assert_eq!(a.inbox().next(Some(Instant::now())).unwrap(), None);
        b.set_watching(false).unwrap();
        assert!(!fake.gesture(end), "none watches");
        b.set_watching(true).unwrap();
        assert!(fake.gesture(end));
        let inbox = b.inbox();
        drop(b);
        assert!(!fake.gesture(end), "a dropped listener stops watching");
        assert!(inbox.next(None).is_err(), "and its inbox stops");
        assert_eq!(fake.0.watches.load(Ordering::SeqCst), 2);
    }
}
