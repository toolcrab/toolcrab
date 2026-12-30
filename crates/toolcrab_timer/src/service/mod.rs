//! The timers' logic: parsing, the state machine, the file, and a waiter thread that sleeps
//! until the nearest end or removal (no ticking). Must not import gpui.

pub mod duration;
pub mod retention;
pub mod store;
pub mod timers;

#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, LockResult, Mutex, MutexGuard, WaitTimeoutResult};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

use anyhow::Result;
use toolcrab_core::notice::{Activity, Glyph, Label, Notice, Notifier, Priority};
use toolcrab_platform::{Sounder, TrayMark};

use retention::KeepDone;
use store::Store;
use timers::{Timer, Timers};

/// The compact activity on the closed island while a timer runs.
pub const ACTIVITY: &str = "timer.running";

/// The kind of the "Timer done" notice.
pub const DONE_NOTICE: &str = "timer.done";
/// The system sound played when a timer ends.
pub const DONE_SOUND: &str = "Glass";
/// The most labels a notice for several ended timers names; the others are counted.
const NAMED_AT_MOST: usize = 3;

/// The notice for the timers that ended together: "Timer done" for one, "N timers done" for
/// several, with each timer as "label · set time" (an unlabeled one as its set time alone),
/// joined, at most [`NAMED_AT_MOST`], then "+N more". `None` without any.
fn done_notice(ended: &[Timer]) -> Option<Notice> {
    let labels: Vec<String> = ended
        .iter()
        .map(|timer| {
            let time = duration::format_remaining(timer.total());
            match timer.label.as_deref().map(str::trim) {
                Some(label) if !label.is_empty() => format!("{label} · {time}"),
                _ => time,
            }
        })
        .collect();
    let mut notice = match ended {
        [] => return None,
        [_] => Notice::new(DONE_NOTICE, Glyph::Timer, Label::key("timer.notice.done")),
        _ => Notice::new(
            DONE_NOTICE,
            Glyph::Timer,
            Label::plural("timer.notice.done_many", ended.len() as u64),
        ),
    };
    let named = &labels[..labels.len().min(NAMED_AT_MOST)];
    let joined = named.join(", ");
    let others = ended.len() - named.len();
    notice = notice.detail(match others {
        0 => Label::Plain(joined),
        _ => Label::plural("timer.notice.more", others as u64).arg("labels", joined),
    });
    notice.priority = Priority::High;
    notice.duration = Duration::from_secs(5);
    Some(notice)
}

/// The waiter looks at the clock at least this often while a timer runs: the monotonic
/// timeout does not advance while the Mac sleeps, but the wall clock does.
pub const MAX_WAIT: Duration = Duration::from_secs(10);
/// The waiter looks at the clock at least this often while a done timer waits to be removed,
/// for the same reason.
pub const SWEEP_WAIT: Duration = Duration::from_secs(60);

pub trait Clock: Send + Sync {
    fn now(&self) -> SystemTime;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }
}

pub type OnChange = Arc<dyn Fn() + Send + Sync>;

/// Gets a "Timer done" notice that no island showed. Called on the poster's thread.
pub type OnUnshown = Arc<dyn Fn(Notice) + Send + Sync>;

#[derive(Default)]
struct Inner {
    timers: Timers,
    store: Option<Store>,
    stopping: bool,
    /// `[timer] keep_done`; `None` until the settings are applied, and nothing is removed.
    keep: Option<KeepDone>,
}

/// What the waiter, the UI and the commands share; lives as long as the feature.
pub struct Shared {
    inner: Mutex<Inner>,
    wake: Wake,
    clock: Box<dyn Clock>,
    sounder: Box<dyn Sounder>,
    sound: AtomicBool,
    notifier: Mutex<Notifier>,
    on_change: Mutex<Option<OnChange>>,
    on_unshown: Mutex<Option<OnUnshown>>,
    /// The number of the round the waiter is in; 0 before the first one.
    #[cfg(test)]
    rounds: AtomicUsize,
    /// The number of the round the waiter last went to sleep in; 0 before the first sleep.
    #[cfg(test)]
    slept_in: AtomicUsize,
}

/// Wakes the waiter: a [`Condvar`] that in tests also tells how it was last waited on.
///
/// Decision record: `docs/adr/0131-tests-wait-on-state.md`.
#[derive(Default)]
struct Wake {
    condvar: Condvar,
    /// The timeout of the latest wait (inner `None`: without one); `None` before the first wait.
    #[cfg(test)]
    last_wait: Mutex<Option<Option<Duration>>>,
}

impl Wake {
    fn notify_all(&self) {
        self.condvar.notify_all();
    }

    /// [`Condvar::wait`].
    fn wait<'a>(&self, inner: MutexGuard<'a, Inner>) -> LockResult<MutexGuard<'a, Inner>> {
        #[cfg(test)]
        lock(&self.last_wait).replace(None);
        self.condvar.wait(inner)
    }

    /// [`Condvar::wait_timeout`].
    fn wait_timeout<'a>(
        &self,
        inner: MutexGuard<'a, Inner>,
        timeout: Duration,
    ) -> LockResult<(MutexGuard<'a, Inner>, WaitTimeoutResult)> {
        #[cfg(test)]
        lock(&self.last_wait).replace(Some(timeout));
        self.condvar.wait_timeout(inner, timeout)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Shared {
    pub fn new(clock: Box<dyn Clock>, sounder: Box<dyn Sounder>) -> Self {
        Self {
            inner: Mutex::default(),
            wake: Wake::default(),
            clock,
            sounder,
            sound: AtomicBool::new(true),
            notifier: Mutex::default(),
            on_change: Mutex::new(None),
            on_unshown: Mutex::new(None),
            #[cfg(test)]
            rounds: AtomicUsize::new(0),
            #[cfg(test)]
            slept_in: AtomicUsize::new(0),
        }
    }

    pub fn now(&self) -> SystemTime {
        self.clock.now()
    }

    pub fn set_notifier(&self, notifier: Notifier) {
        *lock(&self.notifier) = notifier;
    }

    pub fn set_on_change(&self, on_change: OnChange) {
        *lock(&self.on_change) = Some(on_change);
    }

    pub fn set_on_unshown(&self, on_unshown: OnUnshown) {
        *lock(&self.on_unshown) = Some(on_unshown);
    }

    /// Shows `notice` on the island; false when no island is connected.
    pub fn show_notice(&self, notice: Notice) -> bool {
        lock(&self.notifier).notice(notice)
    }

    /// Whether an island shows the notices ([`Self::show_notice`] would answer true).
    pub fn island_connected(&self) -> bool {
        lock(&self.notifier).connected()
    }

    /// `[timer] sound`.
    pub fn set_sound(&self, on: bool) {
        self.sound.store(on, Ordering::SeqCst);
    }

    /// `[timer] keep_done`: the waiter removes the finished timers older than it at once.
    pub fn set_keep(&self, keep: KeepDone) {
        lock(&self.inner).keep = Some(keep);
        self.wake.notify_all();
    }

    fn notify(&self) {
        let on_change = lock(&self.on_change).clone();
        if let Some(on_change) = on_change {
            on_change();
        }
    }

    /// The timers as shown (see [`Timers::sorted`]).
    pub fn timers(&self) -> Vec<Timer> {
        lock(&self.inner).timers.sorted()
    }

    /// The running timer that ends first.
    pub fn nearest(&self) -> Option<Timer> {
        lock(&self.inner).timers.nearest().cloned()
    }

    /// Shows the nearest running timer's time left as the island activity, or clears it;
    /// true while a timer runs (the caller asks again in a second).
    pub fn show_activity(&self) -> bool {
        let now = self.now();
        let nearest = self.nearest();
        let notifier = lock(&self.notifier).clone();
        match nearest {
            Some(timer) => {
                notifier.set_activity(Activity {
                    id: ACTIVITY,
                    glyph: Glyph::Timer,
                    text: Some(duration::format_remaining(timer.remaining(now)).into()),
                    priority: Priority::High,
                    left: Some(timer.left(now)),
                    attention: None,
                });
                true
            }
            None => {
                notifier.clear_activity(ACTIVITY);
                false
            }
        }
    }

    /// The tray mark of [`Timers::next_up`]; `None` with no such timer.
    pub fn tray_mark(&self) -> Option<TrayMark> {
        let now = self.now();
        let timer = lock(&self.inner).timers.next_up().cloned()?;
        Some(TrayMark::timer(timer.left(now)))
    }

    pub fn is_running(&self) -> bool {
        lock(&self.inner).store.is_some()
    }

    /// Applies `change` at the current time, saves, wakes the waiter and tells the UI.
    /// Timers already due end first, with their notice and sound, whatever `change` does.
    pub fn change<R>(
        &self,
        change: impl FnOnce(&mut Timers, SystemTime) -> Result<R, String>,
    ) -> Result<R, String> {
        let now = self.now();
        let (result, ended) = {
            let mut inner = lock(&self.inner);
            if inner.store.is_none() {
                return Err("the timer is not running".into());
            }
            let ended = inner.timers.refresh(now);
            let result = change(&mut inner.timers, now);
            if result.is_ok() || !ended.is_empty() {
                save(&inner);
            }
            (result, collect(&inner, &ended))
        };
        if result.is_err() && ended.is_empty() {
            return result;
        }
        self.announce(&ended);
        self.wake.notify_all();
        self.notify();
        result
    }

    /// Loads the saved timers, none from a broken file. The ones that ended meanwhile still count
    /// as running: the waiter or the next [`Self::change`] ends them, and they signal once.
    pub(crate) fn load(&self, store: Store) {
        let timers = store.load().unwrap_or_else(|error| {
            log::warn!("the timers start empty: {error:#}");
            Timers::default()
        });
        let mut inner = lock(&self.inner);
        inner.timers = timers;
        inner.store = Some(store);
        inner.stopping = false;
    }

    /// Ends the timers whose time is over: done, saved, one notice and one sound for all.
    fn end_due(&self) {
        let ended = {
            let mut inner = lock(&self.inner);
            let ids = inner.timers.refresh(self.now());
            if ids.is_empty() {
                return;
            }
            save(&inner);
            collect(&inner, &ids)
        };
        self.announce(&ended);
        self.notify();
    }

    /// Removes the done timers older than `keep`, saves and tells the UI.
    fn sweep(&self) {
        {
            let mut inner = lock(&self.inner);
            let Some(keep) = inner.keep else {
                return;
            };
            if inner.store.is_none() || inner.timers.sweep(keep, self.now()).is_empty() {
                return;
            }
            save(&inner);
        }
        self.notify();
    }

    /// One notice for the timers that ended together ([`done_notice`]) and one sound; nothing
    /// without any. A notice no island showed goes to `on_unshown`.
    fn announce(&self, ended: &[Timer]) {
        let Some(notice) = done_notice(ended) else {
            return;
        };
        if !self.show_notice(notice.clone()) {
            let on_unshown = lock(&self.on_unshown).clone();
            if let Some(on_unshown) = on_unshown {
                on_unshown(notice);
            }
        }
        if self.sound.load(Ordering::SeqCst) {
            self.sounder.play();
        }
    }

    /// The waiter: ends due timers and removes old done ones, then sleeps until the nearest
    /// end (at most [`MAX_WAIT`]) or removal (at most [`SWEEP_WAIT`]), or until a change; with
    /// neither it sleeps until a change.
    fn run(&self) {
        loop {
            #[cfg(test)]
            self.rounds.fetch_add(1, Ordering::SeqCst);
            self.end_due();
            self.sweep();
            let inner = lock(&self.inner);
            if inner.stopping {
                return;
            }
            let now = self.now();
            let until = |at: SystemTime, most: Duration| {
                at.duration_since(now).unwrap_or(Duration::ZERO).min(most)
            };
            let end = inner.timers.next_end().map(|end| until(end, MAX_WAIT));
            let expiry = inner
                .keep
                .and_then(|keep| inner.timers.next_expiry(keep))
                .map(|at| until(at, SWEEP_WAIT));
            let wait = end.into_iter().chain(expiry).min();
            #[cfg(test)]
            self.slept_in
                .store(self.rounds.load(Ordering::SeqCst), Ordering::SeqCst);
            match wait {
                None => drop(self.wake.wait(inner)),
                Some(wait) => drop(self.wake.wait_timeout(inner, wait)),
            }
        }
    }

    fn stop(&self) {
        lock(&self.inner).stopping = true;
        self.wake.notify_all();
    }
}

fn collect(inner: &Inner, ids: &[u32]) -> Vec<Timer> {
    ids.iter()
        .filter_map(|id| inner.timers.get(*id).cloned())
        .collect()
}

fn save(inner: &Inner) {
    if let Some(store) = &inner.store
        && let Err(error) = store.save(&inner.timers)
    {
        log::error!("cannot save the timers: {error:#}");
    }
}

/// Runs the waiter thread while it exists.
pub struct Waiter {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Waiter {
    pub fn start(shared: Arc<Shared>, store: Store) -> Result<Self> {
        shared.load(store);
        let worker = shared.clone();
        let thread = thread::Builder::new()
            .name("toolcrab-timer".into())
            .spawn(move || worker.run())?;
        shared.notify();
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }
}

impl Drop for Waiter {
    fn drop(&mut self) {
        self.shared.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        {
            let mut inner = lock(&self.shared.inner);
            inner.store = None;
            inner.timers = Timers::default();
        }
        self.shared.notify();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::time::Instant;
    use toolcrab_core::notice::Glance;
    use toolcrab_core::testing::TempDir;

    use timers::tests::at;

    /// Timers set for `(seconds, label)` that ended together.
    fn ended(set: &[(u64, Option<&str>)]) -> Vec<Timer> {
        let mut timers = Timers::default();
        let ids: Vec<u32> = set
            .iter()
            .map(|(seconds, label)| {
                timers
                    .start(
                        Duration::from_secs(*seconds),
                        label.map(String::from),
                        at(0),
                    )
                    .unwrap()
            })
            .collect();
        let last = set.iter().map(|(seconds, _)| *seconds).max().unwrap_or(0);
        assert_eq!(timers.refresh(at(last)), ids);
        ids.iter()
            .map(|id| timers.get(*id).unwrap().clone())
            .collect()
    }

    fn text(label: &Label) -> String {
        match label {
            Label::Plain(text) => text.clone(),
            Label::Key { key, count, args } => {
                let args: Vec<(&str, &dyn std::fmt::Display)> = args
                    .iter()
                    .map(|(name, value)| (*name, value as &dyn std::fmt::Display))
                    .collect();
                match count {
                    Some(count) => toolcrab_ui::i18n::plural_in("en", key, *count, &args),
                    None => toolcrab_ui::i18n::text_in("en", key, &args),
                }
            }
        }
    }

    /// The notice's title and detail in English.
    fn said(set: &[(u64, Option<&str>)]) -> (String, String) {
        let notice = done_notice(&ended(set)).expect("a notice");
        let detail = match notice.detail {
            Some(toolcrab_core::notice::Detail::Text(label)) => text(&label),
            other => panic!("{other:?}"),
        };
        (text(&notice.text), detail)
    }

    #[test]
    fn timers_that_end_together_give_one_notice_naming_them_with_their_set_time() {
        let pair = |title: &str, detail: &str| (title.to_string(), detail.to_string());
        assert!(done_notice(&[]).is_none(), "nothing ended");
        assert_eq!(
            said(&[(1500, Some("Tea"))]),
            pair("Timer done", "Tea · 25:00")
        );
        assert_eq!(
            said(&[(1500, None)]),
            pair("Timer done", "25:00"),
            "no label: the time alone"
        );
        assert_eq!(
            said(&[(1500, Some("  "))]),
            pair("Timer done", "25:00"),
            "a blank label"
        );
        assert_eq!(
            said(&[(1, Some(" Tea "))]),
            pair("Timer done", "Tea · 0:01"),
            "the shortest timer, label trimmed"
        );
        assert_eq!(said(&[(3599, Some("A"))]).1, "A · 59:59", "under an hour");
        assert_eq!(said(&[(3600, Some("A"))]).1, "A · 1:00:00", "an hour");
        assert_eq!(
            said(&[(86_400, Some("A"))]).1,
            "A · 24:00:00",
            "the longest"
        );
        assert_eq!(
            said(&[(1500, Some("Tea")), (420, Some("Eggs"))]),
            pair("2 timers done", "Tea · 25:00, Eggs · 7:00")
        );
        assert_eq!(
            said(&[(60, None), (1500, Some("Tea")), (5400, None)]),
            pair("3 timers done", "1:00, Tea · 25:00, 1:30:00"),
            "unlabeled ones by their time"
        );
        assert_eq!(
            said(&[
                (60, Some("A")),
                (60, Some("B")),
                (60, Some("C")),
                (60, Some("D")),
                (60, None)
            ]),
            pair("5 timers done", "A · 1:00, B · 1:00, C · 1:00 +2 more"),
            "over the cap"
        );
        let notice = done_notice(&ended(&[(1, Some("A")), (1, Some("B"))])).unwrap();
        assert_eq!(
            (notice.kind, notice.priority),
            (DONE_NOTICE, Priority::High)
        );
    }

    #[test]
    fn the_more_form_fills_its_labels_and_count_in_every_language() {
        for language in toolcrab_ui::i18n::LANGUAGES {
            for count in [1, 2, 5, 21] {
                let args: [(&str, &dyn std::fmt::Display); 1] = [("labels", &"Tea")];
                let more =
                    toolcrab_ui::i18n::plural_in(language.code, "timer.notice.more", count, &args);
                let many = toolcrab_ui::i18n::plural_in(
                    language.code,
                    "timer.notice.done_many",
                    count,
                    &[],
                );
                for text in [&more, &many] {
                    assert!(
                        text.contains(&count.to_string()) && !text.contains("%{"),
                        "{} {text}",
                        language.code
                    );
                }
                assert!(more.contains("Tea"), "{} {more}", language.code);
            }
        }
    }

    /// A clock the test moves by hand.
    #[derive(Clone)]
    pub(crate) struct FakeClock(pub Arc<Mutex<SystemTime>>);

    impl Clock for FakeClock {
        fn now(&self) -> SystemTime {
            *self.0.lock().unwrap()
        }
    }

    impl FakeClock {
        pub fn set(&self, time: SystemTime) {
            *self.0.lock().unwrap() = time;
        }
    }

    #[test]
    fn the_end_sound_has_a_linux_and_a_windows_sound() {
        assert!(toolcrab_platform::linux::sound::event_id(DONE_SOUND).is_some());
        assert!(toolcrab_platform::windows::sound_event(DONE_SOUND).is_some());
    }

    #[derive(Clone, Default)]
    pub(crate) struct FakeSounder(pub Arc<AtomicUsize>);

    impl Sounder for FakeSounder {
        fn play(&self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    pub(crate) struct Rig {
        pub shared: Arc<Shared>,
        pub clock: FakeClock,
        pub sounds: FakeSounder,
        pub notices: Arc<Mutex<Vec<Notice>>>,
    }

    pub(crate) fn rig() -> Rig {
        let clock = FakeClock(Arc::new(Mutex::new(at(0))));
        let sounds = FakeSounder::default();
        let shared = Arc::new(Shared::new(
            Box::new(clock.clone()),
            Box::new(sounds.clone()),
        ));
        let notifier = Notifier::default();
        let notices: Arc<Mutex<Vec<Notice>>> = Arc::default();
        let sink = notices.clone();
        notifier.connect(Box::new(move |glance| {
            if let Glance::Notice(notice) = glance {
                sink.lock().unwrap().push(notice);
            }
        }));
        shared.set_notifier(notifier);
        Rig {
            shared,
            clock,
            sounds,
            notices,
        }
    }

    /// Polls `done`; panics with `what` when it does not hold within 3 s.
    pub(crate) fn wait_for(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Returns once the waiter has done a whole round that began after this call, and sleeps with no
    /// wake pending: only a later change, or the end of its wait, makes it go round again. It wakes
    /// the waiter itself, so it does not show that a change made before it did.
    ///
    /// Decision record: `docs/adr/0131-tests-wait-on-state.md`.
    pub(crate) fn settle(shared: &Shared) {
        let before = shared.rounds.load(Ordering::SeqCst);
        wait_for("a whole round of the waiter", || {
            let _inner = lock(&shared.inner);
            let slept = shared.slept_in.load(Ordering::SeqCst) > before;
            if !slept {
                shared.wake.notify_all();
            }
            slept
        });
    }

    /// The timeout of the waiter's latest wait (see `Wake::last_wait`).
    fn last_wait(rig: &Rig) -> Option<Option<Duration>> {
        *lock(&rig.shared.wake.last_wait)
    }

    #[test]
    fn without_running_timers_the_waiter_sleeps_until_a_change() {
        let rig = rig();
        let dir = TempDir::new("timer-idle");
        let _waiter =
            Waiter::start(rig.shared.clone(), Store::new(dir.path().to_path_buf())).unwrap();
        let sleeps = |what: &str, wait: Option<Duration>| {
            wait_for(what, || last_wait(&rig) == Some(wait));
        };
        sleeps("a sleep without a timeout, with no timer", None);
        let id = rig
            .shared
            .change(|timers, now| timers.start(Duration::from_secs(5), None, now))
            .unwrap();
        sleeps(
            "a sleep until the running timer ends",
            Some(Duration::from_secs(5)),
        );
        rig.shared
            .change(|timers, now| timers.pause(id, now))
            .unwrap();
        sleeps("a sleep without a timeout, with a paused timer", None);
        rig.shared
            .change(|timers, now| timers.start(MAX_WAIT * 6, None, now))
            .unwrap();
        sleeps("a sleep of at most MAX_WAIT", Some(MAX_WAIT));
    }

    #[test]
    fn a_timer_that_ends_gives_one_notice_and_one_sound_and_is_saved() {
        let rig = rig();
        let dir = TempDir::new("timer-end");
        let store = Store::new(dir.path().to_path_buf());
        let _waiter = Waiter::start(rig.shared.clone(), store.clone()).unwrap();
        rig.shared
            .change(|timers, now| timers.start(Duration::from_secs(5), Some("tea".into()), now))
            .unwrap();
        move_clock(&rig, at(5));
        wait_for("the end", || !rig.notices.lock().unwrap().is_empty());
        settle(&rig.shared);
        let notices = rig.notices.lock().unwrap();
        assert_eq!(notices.len(), 1);
        assert_eq!(
            (notices[0].text.clone(), notices[0].priority),
            (Label::key("timer.notice.done"), Priority::High)
        );
        assert_eq!(
            notices[0].detail,
            Some(toolcrab_core::notice::Detail::Text("tea · 0:05".into()))
        );
        assert_eq!(rig.sounds.0.load(Ordering::SeqCst), 1);
        assert!(store.load().unwrap().timers[0].is_done(), "saved as done");
    }

    #[test]
    fn timers_that_ended_while_closed_are_done_at_launch_and_signal_once() {
        let dir = TempDir::new("timer-launch");
        let store = Store::new(dir.path().to_path_buf());
        let mut saved = Timers::default();
        saved.start(Duration::from_secs(60), None, at(0)).unwrap();
        let old = saved.start(Duration::from_secs(1), None, at(0)).unwrap();
        saved.refresh(at(1));
        assert!(saved.get(old).unwrap().is_done());
        store.save(&saved).unwrap();
        let rig = rig();
        rig.clock.set(at(500));
        rig.shared.set_sound(false);
        let waiter = Waiter::start(rig.shared.clone(), store.clone()).unwrap();
        wait_for("the end at launch", || {
            !rig.notices.lock().unwrap().is_empty()
        });
        settle(&rig.shared);
        assert_eq!(
            rig.notices.lock().unwrap().len(),
            1,
            "only the timer that ended meanwhile"
        );
        assert_eq!(rig.sounds.0.load(Ordering::SeqCst), 0, "sound switched off");
        drop(waiter);
        let next = super::tests::rig();
        next.clock.set(at(600));
        let _waiter = Waiter::start(next.shared.clone(), store).unwrap();
        settle(&next.shared);
        assert!(
            next.notices.lock().unwrap().is_empty(),
            "never again after the next launch"
        );
    }

    #[test]
    fn the_activity_shows_the_nearest_running_time_and_goes_without_one() {
        let rig = rig();
        let dir = TempDir::new("timer-activity");
        let _waiter =
            Waiter::start(rig.shared.clone(), Store::new(dir.path().to_path_buf())).unwrap();
        let notifier = lock(&rig.shared.notifier).clone();
        assert!(!rig.shared.show_activity());
        assert!(notifier.activities().is_empty());
        let id = rig
            .shared
            .change(|timers, now| timers.start(Duration::from_secs(90), None, now))
            .unwrap();
        assert!(rig.shared.show_activity());
        let activity = &notifier.activities()[0];
        assert_eq!(
            (activity.id, activity.text.clone()),
            (ACTIVITY, Some("1:30".into()))
        );
        assert_eq!(activity.priority, Priority::High, "it wins over keep awake");
        let left = activity.left.expect("a timer runs out");
        assert!(left > 0.98 && left <= 1.0, "just started: {left}");
        rig.shared
            .change(|timers, now| timers.pause(id, now))
            .unwrap();
        assert!(
            !rig.shared.show_activity(),
            "a paused timer shows no activity"
        );
        assert!(notifier.activities().is_empty());
    }

    #[test]
    fn the_tray_mark_follows_the_nearest_timer_and_none_without_one() {
        let rig = rig();
        let dir = TempDir::new("timer-tray-mark");
        let _waiter =
            Waiter::start(rig.shared.clone(), Store::new(dir.path().to_path_buf())).unwrap();
        assert_eq!(rig.shared.tray_mark(), None);
        let far = rig
            .shared
            .change(|timers, now| timers.start(Duration::from_secs(1200), None, now))
            .unwrap();
        rig.shared
            .change(|timers, now| timers.start(Duration::from_secs(100), None, now))
            .unwrap();
        assert_eq!(
            rig.shared.tray_mark(),
            Some(TrayMark::Timer(toolcrab_platform::TIMER_STEPS)),
            "just started"
        );
        rig.clock.set(at(50));
        assert_eq!(
            rig.shared.tray_mark(),
            Some(TrayMark::Timer(toolcrab_platform::TIMER_STEPS / 2)),
            "the nearest one, half gone"
        );
        rig.shared
            .change(|timers, now| timers.pause(far, now))
            .unwrap();
        assert_eq!(
            rig.shared.tray_mark(),
            Some(TrayMark::Timer(toolcrab_platform::TIMER_STEPS / 2)),
            "a running timer comes before a paused one"
        );
        rig.shared
            .change(|timers, now| timers.start(Duration::from_secs(3600), None, now))
            .unwrap();
        assert_eq!(
            rig.shared.tray_mark(),
            Some(TrayMark::Timer(toolcrab_platform::TIMER_STEPS / 2)),
            "a newer timer that ends later does not take the mark"
        );
    }

    #[test]
    fn a_pause_or_add_on_another_timer_announces_a_due_one_exactly_once() {
        let rig = rig();
        let dir = TempDir::new("timer-due-change");
        let store = Store::new(dir.path().to_path_buf());
        rig.shared.load(store.clone());
        let start = |seconds, label: &str| {
            rig.shared
                .change(|timers, now| {
                    timers.start(Duration::from_secs(seconds), Some(label.into()), now)
                })
                .unwrap()
        };
        let other = start(600, "other");
        start(5, "tea");
        rig.clock.set(at(4));
        rig.shared
            .change(|timers, now| timers.add(other, 1_000, now))
            .unwrap();
        assert!(rig.notices.lock().unwrap().is_empty(), "1 s before the end");
        rig.clock.set(at(5));
        rig.shared
            .change(|timers, now| timers.pause(other, now))
            .unwrap();
        assert_eq!(rig.notices.lock().unwrap().len(), 1, "at the end");
        assert_eq!(rig.sounds.0.load(Ordering::SeqCst), 1);
        assert!(store.load().unwrap().timers.iter().any(Timer::is_done));
        rig.clock.set(at(6));
        rig.shared
            .change(|timers, now| timers.add(other, 1_000, now))
            .unwrap();
        rig.shared.end_due();
        assert_eq!(rig.notices.lock().unwrap().len(), 1, "never twice");
        assert_eq!(rig.sounds.0.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn pausing_the_due_timer_itself_fails_but_still_announces_its_end() {
        let rig = rig();
        let dir = TempDir::new("timer-due-self");
        let store = Store::new(dir.path().to_path_buf());
        rig.shared.load(store.clone());
        let id = rig
            .shared
            .change(|timers, now| timers.start(Duration::from_secs(5), None, now))
            .unwrap();
        let changes = Arc::new(AtomicUsize::new(0));
        let seen = changes.clone();
        rig.shared.set_on_change(Arc::new(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        }));
        rig.clock.set(at(30));
        assert!(
            rig.shared
                .change(|timers, now| timers.pause(id, now))
                .is_err()
        );
        assert_eq!(rig.notices.lock().unwrap().len(), 1);
        assert_eq!(rig.sounds.0.load(Ordering::SeqCst), 1);
        assert_eq!(changes.load(Ordering::SeqCst), 1, "the UI hears of the end");
        assert!(store.load().unwrap().timers[0].is_done(), "saved as done");
        assert!(
            rig.shared
                .change(|timers, now| timers.pause(id, now))
                .is_err()
        );
        assert_eq!(
            changes.load(Ordering::SeqCst),
            1,
            "a plain failure changes nothing"
        );
        assert_eq!(rig.notices.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_stopped_timer_feature_changes_nothing() {
        let rig = rig();
        let unshown = unshown(&rig);
        lock(&rig.shared.notifier).disconnect();
        assert!(
            rig.shared
                .change(|timers, now| timers.start(Duration::from_secs(1), None, now))
                .is_err()
        );
        rig.clock.set(at(5));
        rig.shared.end_due();
        assert!(
            unshown.lock().unwrap().is_empty(),
            "no sign from a module that is off"
        );
        assert_eq!(rig.sounds.0.load(Ordering::SeqCst), 0);
    }

    /// The notices `rig` hands to `on_unshown`.
    fn unshown(rig: &Rig) -> Arc<Mutex<Vec<Notice>>> {
        let unshown: Arc<Mutex<Vec<Notice>>> = Arc::default();
        let sink = unshown.clone();
        rig.shared.set_on_unshown(Arc::new(move |notice| {
            sink.lock().unwrap().push(notice);
        }));
        unshown
    }

    /// Loads an empty store and starts timers of `seconds` labelled `label`, at 0 s.
    fn started(rig: &Rig, dir: &TempDir, timers: &[(u64, &str)]) -> (Store, Vec<u32>) {
        let store = Store::new(dir.path().to_path_buf());
        rig.shared.load(store.clone());
        let ids = timers
            .iter()
            .map(|(seconds, label)| {
                rig.shared
                    .change(|timers, now| {
                        timers.start(Duration::from_secs(*seconds), Some((*label).into()), now)
                    })
                    .unwrap()
            })
            .collect();
        (store, ids)
    }

    #[test]
    fn with_an_island_the_done_notice_goes_there_and_nowhere_else() {
        let rig = rig();
        let unshown = unshown(&rig);
        let dir = TempDir::new("timer-shown");
        started(&rig, &dir, &[(5, "tea")]);
        rig.clock.set(at(5));
        rig.shared.end_due();
        assert_eq!(rig.notices.lock().unwrap().len(), 1);
        assert!(unshown.lock().unwrap().is_empty(), "no second sign");
        assert_eq!(rig.sounds.0.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn without_an_island_timers_that_end_together_give_one_unshown_notice() {
        for sound in [true, false] {
            let rig = rig();
            rig.shared.set_sound(sound);
            let unshown = unshown(&rig);
            lock(&rig.shared.notifier).disconnect();
            let dir = TempDir::new("timer-unshown");
            let (store, _) = started(&rig, &dir, &[(5, "tea"), (5, "eggs"), (60, "later")]);
            rig.clock.set(at(4));
            rig.shared.end_due();
            assert!(unshown.lock().unwrap().is_empty(), "1 s before the end");
            rig.clock.set(at(5));
            rig.shared.end_due();
            let got = unshown.lock().unwrap().clone();
            assert_eq!(got.len(), 1, "one for the batch (sound {sound})");
            assert_eq!(got[0].text, Label::plural("timer.notice.done_many", 2));
            assert_eq!(
                got[0].detail,
                Some(toolcrab_core::notice::Detail::Text(
                    "tea · 0:05, eggs · 0:05".into()
                ))
            );
            assert!(rig.notices.lock().unwrap().is_empty());
            assert_eq!(
                rig.sounds.0.load(Ordering::SeqCst),
                usize::from(sound),
                "the sound follows its switch alone"
            );
            rig.clock.set(at(30));
            rig.shared.end_due();
            assert_eq!(unshown.lock().unwrap().len(), 1, "never twice");
            rig.clock.set(at(60));
            rig.shared.end_due();
            assert_eq!(
                unshown.lock().unwrap().len(),
                2,
                "the next end gives its own"
            );
            assert!(store.load().unwrap().timers.iter().all(Timer::is_done));
        }
    }

    #[test]
    fn a_cancelled_or_paused_timer_gives_no_sign() {
        let rig = rig();
        let unshown = unshown(&rig);
        lock(&rig.shared.notifier).disconnect();
        let dir = TempDir::new("timer-cancelled");
        let (_, ids) = started(&rig, &dir, &[(5, "tea"), (5, "eggs")]);
        rig.shared
            .change(|timers, _| timers.cancel(ids[0]))
            .unwrap();
        rig.shared
            .change(|timers, now| timers.pause(ids[1], now))
            .unwrap();
        rig.clock.set(at(60));
        rig.shared.end_due();
        assert!(unshown.lock().unwrap().is_empty());
        assert_eq!(rig.sounds.0.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn an_unshown_notice_nobody_takes_leaves_the_end_intact() {
        let rig = rig();
        lock(&rig.shared.notifier).disconnect();
        let (sender, receiver) = std::sync::mpsc::channel::<Notice>();
        drop(receiver);
        rig.shared.set_on_unshown(Arc::new(move |notice| {
            let _ = sender.send(notice);
        }));
        let dir = TempDir::new("timer-unshown-lost");
        let (store, ids) = started(&rig, &dir, &[(5, "tea")]);
        rig.clock.set(at(5));
        rig.shared.end_due();
        assert_eq!(rig.sounds.0.load(Ordering::SeqCst), 1);
        assert!(store.load().unwrap().timers[0].is_done(), "saved as done");
        rig.shared
            .change(|timers, _| timers.dismiss(ids[0]))
            .unwrap();
        assert!(rig.shared.timers().is_empty());
    }

    /// A store holding one timer that ended at 1 s and one paused at 0 s.
    fn saved_with_an_old_done_timer(dir: &TempDir) -> (Store, u32, u32) {
        let store = Store::new(dir.path().to_path_buf());
        let mut saved = Timers::default();
        let paused = saved.start(Duration::from_secs(60), None, at(0)).unwrap();
        saved.pause(paused, at(0)).unwrap();
        let done = saved.start(Duration::from_secs(1), None, at(0)).unwrap();
        saved.refresh(at(1));
        store.save(&saved).unwrap();
        (store, paused, done)
    }

    fn ids(timers: &[Timer]) -> Vec<u32> {
        timers.iter().map(|timer| timer.id).collect()
    }

    #[test]
    fn at_start_old_done_timers_go_once_the_setting_is_known_and_never_before() {
        let dir = TempDir::new("timer-sweep-start");
        let (store, paused, done) = saved_with_an_old_done_timer(&dir);
        let rig = rig();
        rig.clock.set(at(1 + 3600));
        let _waiter = Waiter::start(rig.shared.clone(), store.clone()).unwrap();
        settle(&rig.shared);
        assert_eq!(
            ids(&rig.shared.timers()),
            [done, paused],
            "no setting yet: nothing goes"
        );
        rig.shared.set_keep(KeepDone::Hour);
        wait_for("the sweep", || rig.shared.timers().len() == 1);
        assert_eq!(ids(&rig.shared.timers()), [paused]);
        assert_eq!(ids(&store.load().unwrap().timers), [paused], "saved");
    }

    #[test]
    fn a_saved_setting_applied_before_start_sweeps_in_the_first_round() {
        let dir = TempDir::new("timer-sweep-first-round");
        let (store, paused, _) = saved_with_an_old_done_timer(&dir);
        let rig = rig();
        rig.shared.set_keep(KeepDone::Day);
        rig.clock.set(at(1 + 86_400));
        let _waiter = Waiter::start(rig.shared.clone(), store.clone()).unwrap();
        wait_for("the sweep", || rig.shared.timers().len() == 1);
        assert_eq!(ids(&store.load().unwrap().timers), [paused]);
        assert!(
            rig.notices.lock().unwrap().is_empty(),
            "a removal is silent"
        );
    }

    #[test]
    fn a_shorter_setting_applies_at_once_and_a_longer_one_keeps() {
        let dir = TempDir::new("timer-sweep-setting");
        let (store, paused, done) = saved_with_an_old_done_timer(&dir);
        let rig = rig();
        rig.shared.set_keep(KeepDone::Week);
        rig.clock.set(at(1 + 2 * 3600));
        let _waiter = Waiter::start(rig.shared.clone(), store.clone()).unwrap();
        let changes = Arc::new(AtomicUsize::new(0));
        let seen = changes.clone();
        rig.shared.set_on_change(Arc::new(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        }));
        for keep in [KeepDone::Forever, KeepDone::Day, KeepDone::Week] {
            rig.shared.set_keep(keep);
            settle(&rig.shared);
            assert_eq!(ids(&rig.shared.timers()), [done, paused], "{keep:?}");
        }
        assert_eq!(changes.load(Ordering::SeqCst), 0, "nothing changed");
        rig.shared.set_keep(KeepDone::Hour);
        wait_for("the sweep", || rig.shared.timers().len() == 1);
        wait_for("the UI hears of it", || changes.load(Ordering::SeqCst) == 1);
        assert_eq!(ids(&store.load().unwrap().timers), [paused]);
    }

    #[test]
    fn the_waiter_removes_a_done_timer_when_its_time_comes() {
        let rig = rig();
        rig.shared.set_keep(KeepDone::Hour);
        let dir = TempDir::new("timer-sweep-due");
        let store = Store::new(dir.path().to_path_buf());
        let _waiter = Waiter::start(rig.shared.clone(), store.clone()).unwrap();
        rig.shared
            .change(|timers, now| timers.start(Duration::from_secs(5), None, now))
            .unwrap();
        move_clock(&rig, at(5));
        wait_for("the end", || !rig.notices.lock().unwrap().is_empty());
        settle(&rig.shared);
        assert_eq!(rig.shared.timers().len(), 1, "just ended: kept");
        assert_eq!(last_wait(&rig), Some(Some(SWEEP_WAIT)), "looks again");
        move_clock(&rig, at(5 + 3599));
        settle(&rig.shared);
        assert_eq!(rig.shared.timers().len(), 1, "1 s before the hour");
        assert_eq!(
            last_wait(&rig),
            Some(Some(Duration::from_secs(1))),
            "wakes by itself at the hour"
        );
        move_clock(&rig, at(5 + 3600));
        wait_for("the sweep", || rig.shared.timers().is_empty());
        assert!(store.load().unwrap().timers.is_empty());
        assert_eq!(rig.notices.lock().unwrap().len(), 1, "no second sign");
    }

    /// Moves the fake clock to `time` and wakes the waiter.
    fn move_clock(rig: &Rig, time: SystemTime) {
        // Under the lock the waiter is either parked (and woken) or has not read the clock yet.
        let _inner = lock(&rig.shared.inner);
        rig.clock.set(time);
        rig.shared.wake.notify_all();
    }

    #[test]
    fn a_timer_that_ends_after_its_keep_period_is_announced_and_kept_a_full_period() {
        let rig = rig();
        rig.shared.set_keep(KeepDone::Hour);
        let dir = TempDir::new("timer-sweep-late-end");
        let store = Store::new(dir.path().to_path_buf());
        let _waiter = Waiter::start(rig.shared.clone(), store.clone()).unwrap();
        let id = rig
            .shared
            .change(|timers, now| timers.start(Duration::from_secs(5), None, now))
            .unwrap();
        let announced = 5 + 2 * 3600;
        move_clock(&rig, at(announced));
        wait_for("the end", || !rig.notices.lock().unwrap().is_empty());
        settle(&rig.shared);
        assert_eq!(
            ids(&rig.shared.timers()),
            [id],
            "announced and still listed"
        );
        assert_eq!(rig.notices.lock().unwrap().len(), 1);
        let saved = store.load().unwrap();
        assert_eq!(
            saved.get(id).unwrap().kept_from,
            Some(timers::millis(at(announced)))
        );
        move_clock(&rig, at(announced + 3599));
        settle(&rig.shared);
        assert_eq!(ids(&rig.shared.timers()), [id], "1 s before the hour");
        move_clock(&rig, at(announced + 3600));
        wait_for("the sweep", || rig.shared.timers().is_empty());
        assert!(store.load().unwrap().timers.is_empty());
    }

    #[test]
    fn a_timer_that_ended_days_before_the_launch_stays_a_full_period_across_restarts() {
        let dir = TempDir::new("timer-sweep-launch-late");
        let store = Store::new(dir.path().to_path_buf());
        let mut saved = Timers::default();
        let id = saved.start(Duration::from_secs(60), None, at(0)).unwrap();
        store.save(&saved).unwrap();
        let launch = 60 + 3 * 86_400;
        let first = rig();
        first.shared.set_keep(KeepDone::Day);
        first.clock.set(at(launch));
        let waiter = Waiter::start(first.shared.clone(), store.clone()).unwrap();
        wait_for("the end at launch", || {
            !first.notices.lock().unwrap().is_empty()
        });
        settle(&first.shared);
        assert_eq!(
            ids(&first.shared.timers()),
            [id],
            "announced and still listed"
        );
        drop(waiter);
        let next = rig();
        next.shared.set_keep(KeepDone::Day);
        next.clock.set(at(launch + 86_399));
        let waiter = Waiter::start(next.shared.clone(), store.clone()).unwrap();
        settle(&next.shared);
        assert_eq!(
            ids(&next.shared.timers()),
            [id],
            "the next launch keeps the base"
        );
        assert!(next.notices.lock().unwrap().is_empty(), "never twice");
        drop(waiter);
        let last = rig();
        last.shared.set_keep(KeepDone::Day);
        last.clock.set(at(launch + 86_400));
        let _waiter = Waiter::start(last.shared.clone(), store.clone()).unwrap();
        wait_for("the sweep", || last.shared.timers().is_empty());
        assert!(store.load().unwrap().timers.is_empty());
    }

    #[test]
    fn a_pinned_old_timer_stays_and_an_unpin_keeps_it_a_full_period_from_then() {
        let dir = TempDir::new("timer-sweep-unpin");
        let (store, paused, done) = saved_with_an_old_done_timer(&dir);
        let mut saved = store.load().unwrap();
        saved.set_pinned(done, true, at(1)).unwrap();
        store.save(&saved).unwrap();
        let rig = rig();
        rig.shared.set_keep(KeepDone::Hour);
        let unpinned = 1 + 7 * 86_400;
        rig.clock.set(at(unpinned));
        let _waiter = Waiter::start(rig.shared.clone(), store.clone()).unwrap();
        settle(&rig.shared);
        assert_eq!(ids(&rig.shared.timers()), [done, paused], "pinned");
        rig.shared
            .change(|timers, now| timers.set_pinned(done, false, now))
            .unwrap();
        settle(&rig.shared);
        assert_eq!(
            ids(&rig.shared.timers()),
            [done, paused],
            "not at the unpin"
        );
        assert_eq!(ids(&store.load().unwrap().timers), [paused, done], "saved");
        move_clock(&rig, at(unpinned + 3599));
        settle(&rig.shared);
        assert_eq!(ids(&rig.shared.timers()), [done, paused], "1 s before");
        move_clock(&rig, at(unpinned + 3600));
        wait_for("the sweep", || rig.shared.timers().len() == 1);
        assert_eq!(ids(&store.load().unwrap().timers), [paused]);
    }

    #[test]
    fn a_clock_that_went_back_keeps_the_done_timer() {
        let dir = TempDir::new("timer-sweep-back");
        let (store, paused, done) = saved_with_an_old_done_timer(&dir);
        let rig = rig();
        rig.shared.set_keep(KeepDone::Hour);
        rig.clock.set(at(0));
        let _waiter = Waiter::start(rig.shared.clone(), store).unwrap();
        settle(&rig.shared);
        assert_eq!(ids(&rig.shared.timers()), [done, paused]);
    }

    #[test]
    fn a_stopped_feature_sweeps_nothing() {
        let rig = rig();
        rig.shared.set_keep(KeepDone::Hour);
        rig.clock.set(at(100_000));
        rig.shared.sweep();
        assert!(rig.shared.timers().is_empty());
    }

    #[test]
    fn show_notice_reports_whether_an_island_got_it() {
        let rig = rig();
        let notice = Notice::new(DONE_NOTICE, Glyph::Timer, "x");
        assert!(rig.shared.island_connected());
        assert!(rig.shared.show_notice(notice.clone()));
        lock(&rig.shared.notifier).disconnect();
        assert!(!rig.shared.island_connected());
        assert!(!rig.shared.show_notice(notice));
        assert_eq!(rig.notices.lock().unwrap().len(), 1);
    }
}
