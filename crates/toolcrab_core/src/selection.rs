//! Selections in other apps, shared by every feature that acts on them: one `SelectionHub` for
//! the app makes one source and one watch, hands every gesture to each `Listener` that watches,
//! and reads a finished selection once for all who ask (`Inbox::read`). What a listener judged
//! or pressed before stays with it. The selected text is never logged.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use anyhow::Result;
use toolcrab_platform::{
    PressWindow, Selected, SelectionEnd, SelectionGesture, SelectionSource, SelectionWatch,
};

mod apps;

pub use apps::{is_own_app, is_protected};

/// The fewest characters (without the surrounding whitespace) a copied selection has.
pub const MIN_CHARS: usize = 2;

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

/// The app's one view of selections in other apps. Cheap to clone; main thread only.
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
    /// The newest end read or being read, until the next gesture or until nothing watches.
    kept: Mutex<Option<(SelectionEnd, Arc<Slot>)>>,
    gestures: AtomicU64,
}

/// One listener's newest finished selection not taken yet, and whether it stopped.
struct Waiting {
    state: Mutex<(Option<SelectionEnd>, bool)>,
    wake: Condvar,
    on_click: Box<dyn Fn() + Send + Sync>,
}

/// One read shared by everyone who asks for its end: `{:#}` of an error.
#[derive(Default)]
struct Slot {
    read: Mutex<Option<Result<Option<Selected>, String>>>,
    done: Condvar,
}

/// A feature's registration with the hub; main thread only. Dropping it stops watching and
/// ends its `Inbox::next`.
pub struct Listener {
    hub: SelectionHub,
    inbox: Inbox,
    watching: bool,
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
                kept: Mutex::default(),
                gestures: AtomicU64::new(0),
            }),
            watch: Rc::default(),
        }
    }

    /// Registers a listener, not watching yet; `on_click` is called on the watch's thread at
    /// each plain click while it watches. Errs when no source can be made.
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
                }),
                source,
            },
            watching: false,
        })
    }
}

impl Hub {
    fn now(&self) -> Instant {
        self.clock
            .as_ref()
            .map_or_else(Instant::now, |clock| clock())
    }

    /// Hands `gesture` to every listener that watches; any gesture drops the kept read.
    fn take(&self, gesture: SelectionGesture) {
        self.gestures.fetch_add(1, Ordering::SeqCst);
        *lock(&self.kept) = None;
        for waiting in lock(&self.watching).iter() {
            match gesture {
                SelectionGesture::Selected(end) => {
                    lock(&waiting.state).0 = Some(end);
                    waiting.wake.notify_one();
                }
                SelectionGesture::Click => (waiting.on_click)(),
            }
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

    /// Leaves the listeners that watch; with none left, stops the watch and drops the kept read.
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
            *lock(&hub.kept) = None;
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self.set_watching(false);
        lock(&self.inbox.waiting.state).1 = true;
        self.inbox.waiting.wake.notify_one();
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

    /// Whether the listener was dropped.
    pub fn stopped(&self) -> bool {
        lock(&self.waiting.state).1
    }

    /// Waits for the next end (a newer one replaces one not taken), until `until` at most
    /// (`Ok(None)`); `Err` once stopped.
    pub fn next(&self, until: Option<Instant>) -> Result<Option<SelectionEnd>, Stopped> {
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

    /// Reads `end` as `read_warm` does, once for every listener that asks before the next
    /// gesture: a listener asking while another reads it waits for that read.
    pub fn read(&self, end: SelectionEnd) -> Result<Option<Selected>> {
        let (slot, first) = {
            let mut kept = lock(&self.hub.kept);
            match &*kept {
                Some((kept_end, slot)) if *kept_end == end => (slot.clone(), false),
                _ => {
                    let slot = Arc::<Slot>::default();
                    *kept = Some((end, slot.clone()));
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
        let read = self.read_warm(end);
        *lock(&slot.read) = Some(match &read {
            Ok(selected) => Ok(selected.clone()),
            Err(error) => Err(format!("{error:#}")),
        });
        slot.done.notify_all();
        if lock(&self.hub.watching).is_empty() {
            let mut kept = lock(&self.hub.kept);
            if kept
                .as_ref()
                .is_some_and(|(_, kept)| Arc::ptr_eq(kept, &slot))
            {
                *kept = None;
            }
        }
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
    use std::sync::atomic::AtomicUsize;
    use toolcrab_platform::{Editability, Pid, SelectionRead};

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
    /// A source whose reads can wait at a gate, answer `first` before a text, with a tree that
    /// may be `warming`; it counts its watches and reads.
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

    fn hub(fake: &Fake) -> SelectionHub {
        let fake = fake.clone();
        SelectionHub::new(move || Ok(Box::new(fake.clone())))
    }

    fn watching(hub: &SelectionHub) -> Listener {
        let mut listener = hub.listen(|| {}).unwrap();
        listener.set_watching(true).unwrap();
        listener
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
        let first = std::thread::spawn(move || a.read(end).unwrap());
        assert!(wait(|| fake.reads() == 1), "the first asker reads");
        let second = std::thread::spawn(move || b.read(end).unwrap());
        fake.hold(false);
        assert_eq!(first.join().unwrap(), Some(text()));
        assert_eq!(second.join().unwrap(), Some(text()));
        assert_eq!(fake.reads(), 1, "read once");
        assert_eq!(fake.0.watches.load(Ordering::SeqCst), 1, "watched once");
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
        let end = inbox.next(None).unwrap().unwrap();
        let reading = std::thread::spawn(move || inbox.read(end).unwrap());
        assert!(wait(|| fake.reads() == 1));
        assert!(fake.gesture(SelectionGesture::Selected(end_at(2.0))));
        assert_eq!(reading.join().unwrap(), None, "the empty read, not retried");
        assert_eq!(fake.reads(), 1);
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
        assert!(fake.gesture(SelectionGesture::Click));
        let counts: Vec<usize> = clicks.iter().map(|c| c.load(Ordering::SeqCst)).collect();
        assert_eq!(counts, [1, 1, 0], "the third does not watch");
        assert_eq!(listeners[2].inbox().gestures(), 1);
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

    #[test]
    fn the_kept_read_is_dropped_at_the_next_gesture_and_when_watching_stops() {
        let fake = Fake::default();
        let hub = hub(&fake);
        let kept = || lock(&hub.hub.kept).is_some();
        let (mut a, mut b) = (watching(&hub), watching(&hub));
        let end = end_at(1.0);
        assert!(fake.gesture(SelectionGesture::Selected(end)));
        a.inbox().read(end).unwrap();
        assert!(kept());
        b.inbox().read(end).unwrap();
        assert_eq!(fake.reads(), 1);
        assert!(fake.gesture(SelectionGesture::Click));
        assert!(!kept(), "a click drops it");
        b.inbox().read(end).unwrap();
        assert_eq!(fake.reads(), 2, "read again");
        assert!(fake.gesture(SelectionGesture::Selected(end)));
        assert!(!kept(), "a selection drops it");
        a.inbox().read(end).unwrap();
        a.set_watching(false).unwrap();
        assert!(kept(), "b still watches");
        b.set_watching(false).unwrap();
        assert!(!kept(), "none watches");
        a.inbox().read(end).unwrap();
        assert!(!kept(), "a read while none watches is not kept");
    }
}
