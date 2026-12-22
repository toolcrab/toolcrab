//! The list of what can be opened, kept by one service thread that scans the installed apps and
//! starts them, so no caller blocks.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use futures::channel::oneshot;
use toolcrab_platform::{AppId, AppListing};

use super::rank::{self, Home};
use super::usage::Usage;
use super::{Item, SourceId, action_key};

/// [`Launcher::refresh`] scans again only when the list is older than this.
pub const FRESH: Duration = Duration::from_secs(30);

/// The clock and the two OS calls. `apps` and `launch` block; only the service thread calls them.
pub trait System: Send + Sync {
    fn now(&self) -> SystemTime;
    /// The installed apps, in any order.
    fn apps(&self) -> Result<Vec<AppListing>>;
    /// Starts `app`, or brings it to the front when it runs.
    fn launch(&self, app: &AppId) -> Result<()>;
}

/// The real system, through `toolcrab_platform`.
pub struct RealSystem;

impl System for RealSystem {
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }

    fn apps(&self) -> Result<Vec<AppListing>> {
        toolcrab_platform::installed_apps()
    }

    fn launch(&self, app: &AppId) -> Result<()> {
        toolcrab_platform::launch_app(app)
    }
}

/// Why an item was not opened. The `Display` text is English, for the log and the commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    /// The feature is off.
    NotRunning,
    /// The key is not in the list, and the first scan has not finished.
    Loading,
    /// The key is not in the list.
    NotListed { key: String },
    /// The system did not start it; `reason` is the system's text.
    Failed { title: String, reason: String },
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotRunning => write!(f, "the app launcher is not running"),
            Self::Loading => write!(f, "the installed apps are still being listed; try again"),
            Self::NotListed { key } => {
                write!(f, "no installed app has the id `{key}` (see launcher.list)")
            }
            Self::Failed { title, reason } => write!(f, "cannot open {title}: {reason}"),
        }
    }
}

impl std::error::Error for OpenError {}

/// The result of one [`Launcher::open`]: await it, or ask with `try_recv`. `Canceled` when the
/// feature stopped before the item was opened. Dropping it does not stop the opening.
pub type Opening = oneshot::Receiver<Result<(), OpenError>>;

/// The list and the usage at one moment. Empty while the feature is off.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    /// The apps, in no particular order; see [`Self::ranked`] and [`Self::home`].
    pub items: Vec<Item>,
    pub usage: Usage,
    /// When `items` were listed; `None` while no scan has succeeded.
    pub scanned_at: Option<SystemTime>,
    /// The first scan has not ended yet. False with `scanned_at` `None`: it failed.
    pub loading: bool,
}

impl Snapshot {
    /// The items and `actions` that match `query`, best first (`rank::ranked`). `now` is
    /// [`Launcher::unix_now`].
    pub fn ranked<'a>(&'a self, actions: &'a [Item], query: &str, now: u64) -> Vec<&'a Item> {
        rank::ranked(query, self.items.iter().chain(actions), &self.usage, now)
    }

    /// What the empty field shows of the items and `actions` (`rank::home`). `now` is
    /// [`Launcher::unix_now`].
    pub fn home<'a>(&'a self, actions: &'a [Item], now: u64) -> Home<'a> {
        rank::home(self.items.iter().chain(actions), &self.usage, now)
    }
}

type OnChange = Arc<dyn Fn() + Send + Sync>;

enum Job {
    Scan,
    Open(Item, oneshot::Sender<Result<(), OpenError>>),
    /// Counts one use of this key.
    Count(String),
}

#[derive(Default)]
struct Inner {
    snapshot: Arc<Snapshot>,
    /// To the service thread; `None` while the feature is off.
    jobs: Option<Sender<Job>>,
    /// A scan waits or runs.
    scanning: bool,
    /// Raised by every start and stop: a thread of an earlier run changes nothing.
    run: u64,
}

/// What the service thread, the UI and the commands share; lives as long as the feature. Every
/// public method may be called on any thread and returns at once.
pub struct Launcher {
    system: Box<dyn System>,
    inner: Mutex<Inner>,
    /// Held by a service thread around the usage file, so the thread of a new run reads what
    /// the last one wrote. Never taken by a caller.
    file: Mutex<()>,
    on_change: Mutex<Option<OnChange>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Launcher {
    pub fn new(system: Box<dyn System>) -> Self {
        Self {
            system,
            inner: Mutex::default(),
            file: Mutex::default(),
            on_change: Mutex::default(),
        }
    }

    /// The current state; cheap (a shared pointer). It does not change: take a new one after
    /// `on_change`.
    pub fn snapshot(&self) -> Arc<Snapshot> {
        lock(&self.inner).snapshot.clone()
    }

    /// The time for `Snapshot::ranked` and `Snapshot::home`, in unix seconds.
    pub fn unix_now(&self) -> u64 {
        self.system
            .now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_secs())
    }

    /// Sets the one callback that runs when the snapshot changed: after each scan and each
    /// successful open or counted action (on the service thread), and at a stop (on the caller's).
    pub fn on_change(&self, callback: impl Fn() + Send + Sync + 'static) {
        *lock(&self.on_change) = Some(Arc::new(callback));
    }

    /// Asks for a new scan when the list is older than [`FRESH`] or no scan has succeeded.
    /// Nothing while a scan is under way or the feature is off.
    pub fn refresh(&self) {
        let now = self.system.now();
        let mut inner = lock(&self.inner);
        // A list from the future: the clock was moved back, so its age is unknown.
        let fresh = inner
            .snapshot
            .scanned_at
            .and_then(|at| now.duration_since(at).ok())
            .is_some_and(|age| age <= FRESH);
        if fresh || inner.scanning {
            return;
        }
        if let Some(jobs) = &inner.jobs {
            inner.scanning = jobs.send(Job::Scan).is_ok();
        }
    }

    /// Opens the item with `key` (`Item::key`), or brings it to the front when it runs. A key
    /// that is not in the current list is refused at once. The result comes when the system
    /// answered; by then a success is counted in the usage. Scans and openings share one queue:
    /// this one begins after those asked for before it, however long they take, and then takes at
    /// most about 10 s for an app.
    pub fn open(&self, key: &str) -> Opening {
        let (done, opening) = oneshot::channel();
        let inner = lock(&self.inner);
        let Some(jobs) = &inner.jobs else {
            let _ = done.send(Err(OpenError::NotRunning));
            return opening;
        };
        let snapshot = &inner.snapshot;
        match snapshot.items.iter().find(|item| item.key == key) {
            Some(item) => {
                let _ = jobs.send(Job::Open(item.clone(), done));
            }
            None => {
                let _ = done.send(Err(match snapshot.loading {
                    true => OpenError::Loading,
                    false => OpenError::NotListed { key: key.into() },
                }));
            }
        }
        opening
    }

    /// Counts one run of the action `id` in the usage, under its [`action_key`]. Nothing while
    /// the feature is off.
    pub fn count_action(&self, id: &str) {
        if let Some(jobs) = &lock(&self.inner).jobs {
            let _ = jobs.send(Job::Count(action_key(id)));
        }
    }

    /// Starts the service thread, which loads the usage from `usage_file` and scans.
    pub(crate) fn start(self: &Arc<Self>, usage_file: PathBuf) -> Result<()> {
        let (sender, jobs) = mpsc::channel();
        let launcher = self.clone();
        let mut inner = lock(&self.inner);
        let run = inner.run + 1;
        thread::Builder::new()
            .name("toolcrab-launcher".into())
            .spawn(move || launcher.work(run, &usage_file, jobs))?;
        *inner = Inner {
            snapshot: Arc::new(Snapshot {
                loading: true,
                ..Snapshot::default()
            }),
            scanning: sender.send(Job::Scan).is_ok(),
            jobs: Some(sender),
            run,
        };
        Ok(())
    }

    /// Stops the service without waiting for a scan or an opening under way: what it still does
    /// changes nothing here. Openings that wait are cancelled.
    pub(crate) fn stop(&self) {
        {
            let mut inner = lock(&self.inner);
            *inner = Inner {
                run: inner.run + 1,
                ..Inner::default()
            };
        }
        self.notify();
    }

    fn work(&self, run: u64, usage_file: &Path, jobs: Receiver<Job>) {
        {
            let _file = lock(&self.file);
            let usage = Usage::load(usage_file).unwrap_or_else(|error| {
                log::warn!("the app usage starts empty: {error:#}");
                Usage::default()
            });
            self.update(run, |inner| {
                Arc::make_mut(&mut inner.snapshot).usage = usage;
            });
        }
        for job in jobs {
            // A closed channel still hands out the jobs sent before.
            if lock(&self.inner).run != run {
                return;
            }
            match job {
                Job::Scan => self.scan(run),
                Job::Open(item, done) => {
                    let _ = done.send(self.launch(run, usage_file, &item));
                }
                Job::Count(key) => self.count(run, usage_file, &key),
            }
        }
    }

    fn scan(&self, run: u64) {
        let apps = self.system.apps();
        let now = self.system.now();
        let changed = self.update(run, |inner| {
            inner.scanning = false;
            let snapshot = Arc::make_mut(&mut inner.snapshot);
            snapshot.loading = false;
            match apps {
                Ok(apps) => {
                    snapshot.items = apps.into_iter().map(item).collect();
                    snapshot.scanned_at = Some(now);
                }
                Err(error) => log::warn!("cannot list the installed apps: {error:#}"),
            }
        });
        if changed.is_some() {
            self.notify();
        }
    }

    fn launch(&self, run: u64, usage_file: &Path, item: &Item) -> Result<(), OpenError> {
        if let Err(error) = self.system.launch(&AppId::parse(&item.key)) {
            let error = OpenError::Failed {
                title: item.title.clone(),
                reason: format!("{error:#}"),
            };
            log::warn!("{error}");
            return Err(error);
        }
        self.count(run, usage_file, &item.key);
        Ok(())
    }

    /// Counts one use of `key` and saves the usage, unless `run` is over.
    fn count(&self, run: u64, usage_file: &Path, key: &str) {
        let now = self.unix_now();
        {
            let _file = lock(&self.file);
            let usage = self.update(run, |inner| {
                let usage = &mut Arc::make_mut(&mut inner.snapshot).usage;
                usage.record(key, now);
                usage.clone()
            });
            let Some(usage) = usage else { return };
            if let Err(error) = usage.save(usage_file) {
                log::error!("cannot save the app usage: {error:#}");
            }
        }
        self.notify();
    }

    /// Applies `change`, unless `run` is over.
    fn update<R>(&self, run: u64, change: impl FnOnce(&mut Inner) -> R) -> Option<R> {
        let mut inner = lock(&self.inner);
        (inner.run == run).then(|| change(&mut inner))
    }

    fn notify(&self) {
        let on_change = lock(&self.on_change).clone();
        if let Some(on_change) = on_change {
            on_change();
        }
    }
}

fn item(app: AppListing) -> Item {
    Item {
        source: SourceId::Apps,
        key: app.id.to_string(),
        title: app.name,
        keywords: app.keywords,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Condvar;
    use std::time::Instant;
    use toolcrab_core::testing::{TempDir, assert_mode};

    #[derive(Default)]
    pub(crate) struct World {
        /// Seconds since [`START`].
        pub clock: u64,
        /// `(id, name)`; `None`: the scan fails.
        pub apps: Option<Vec<(&'static str, &'static str)>>,
        pub scans: usize,
        /// The launches, those that failed too.
        pub launched: Vec<String>,
        /// Why every launch fails.
        pub refusal: Option<&'static str>,
        /// While true, a scan or a launch that began does not end.
        pub held: bool,
    }

    pub(crate) const START: u64 = 1_800_000_000;

    #[derive(Clone, Default)]
    pub(crate) struct FakeSystem(Arc<(Mutex<World>, Condvar)>);

    impl FakeSystem {
        pub(crate) fn new(apps: &[(&'static str, &'static str)]) -> Self {
            let system = Self::default();
            system.set(|world| world.apps = Some(apps.to_vec()));
            system
        }

        pub(crate) fn set(&self, change: impl FnOnce(&mut World)) {
            change(&mut self.0.0.lock().unwrap());
            self.0.1.notify_all();
        }

        pub(crate) fn get<R>(&self, read: impl FnOnce(&World) -> R) -> R {
            read(&self.0.0.lock().unwrap())
        }

        fn wait_released(&self) -> MutexGuard<'_, World> {
            let world = self.0.0.lock().unwrap();
            self.0.1.wait_while(world, |world| world.held).unwrap()
        }
    }

    impl System for FakeSystem {
        fn now(&self) -> SystemTime {
            UNIX_EPOCH + Duration::from_secs(START + self.get(|world| world.clock))
        }

        fn apps(&self) -> Result<Vec<AppListing>> {
            self.set(|world| world.scans += 1);
            let world = self.wait_released();
            let apps = world.apps.as_ref();
            let apps = apps.ok_or_else(|| anyhow::anyhow!("the folder is locked"))?;
            Ok(apps
                .iter()
                .map(|&(id, name)| AppListing {
                    id: AppId::parse(id),
                    name: name.into(),
                    keywords: vec![format!("{name} keyword")],
                })
                .collect())
        }

        fn launch(&self, app: &AppId) -> Result<()> {
            self.set(|world| world.launched.push(app.to_string()));
            match self.wait_released().refusal {
                Some(reason) => anyhow::bail!(reason),
                None => Ok(()),
            }
        }
    }

    /// Waits until `done`, for at most 5 s.
    #[track_caller]
    pub(crate) fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < deadline, "timed out: {what}");
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// A started launcher without its thread: the scans and openings asked for are done by
    /// [`Self::work`], on the caller's thread, as a test under gpui's scheduler needs it.
    pub(crate) struct ByHand {
        pub launcher: Arc<Launcher>,
        jobs: Receiver<Job>,
        dir: TempDir,
    }

    impl ByHand {
        /// Started, the first scan still to do.
        pub(crate) fn start(name: &str, system: FakeSystem) -> Self {
            let (sender, jobs) = mpsc::channel();
            sender.send(Job::Scan).unwrap();
            let launcher = Launcher::new(Box::new(system));
            *lock(&launcher.inner) = Inner {
                snapshot: Arc::new(Snapshot {
                    loading: true,
                    ..Snapshot::default()
                }),
                jobs: Some(sender),
                scanning: true,
                run: 0,
            };
            Self {
                launcher: Arc::new(launcher),
                jobs,
                dir: TempDir::new(name),
            }
        }

        /// Does what was asked for since the last call.
        pub(crate) fn work(&self) {
            for job in self.jobs.try_iter() {
                match job {
                    Job::Scan => self.launcher.scan(0),
                    Job::Open(item, done) => {
                        let file = self.dir.path().join("usage.json");
                        let _ = done.send(self.launcher.launch(0, &file, &item));
                    }
                    Job::Count(key) => {
                        let file = self.dir.path().join("usage.json");
                        self.launcher.count(0, &file, &key);
                    }
                }
            }
        }
    }

    const APPS: [(&str, &str); 2] = [("org.a.mail", "Mail"), ("desktop:zed", "Zed")];

    struct Rig {
        launcher: Arc<Launcher>,
        system: FakeSystem,
        dir: TempDir,
    }

    impl Rig {
        /// Started, not yet scanned for sure.
        fn start(name: &str, system: FakeSystem) -> Self {
            let rig = Self {
                launcher: Arc::new(Launcher::new(Box::new(system.clone()))),
                system,
                dir: TempDir::new(name),
            };
            rig.launcher.start(rig.file()).unwrap();
            rig
        }

        fn ready(name: &str) -> Self {
            let rig = Self::start(name, FakeSystem::new(&APPS));
            rig.wait_loaded();
            rig
        }

        fn file(&self) -> PathBuf {
            self.dir.path().join("launcher/usage.json")
        }

        fn wait_loaded(&self) {
            wait_for("the first scan", || !self.launcher.snapshot().loading);
        }

        fn titles(&self) -> Vec<String> {
            let snapshot = self.launcher.snapshot();
            snapshot
                .items
                .iter()
                .map(|item| item.title.clone())
                .collect()
        }

        fn count(&self, key: &str) -> u32 {
            let usage = &self.launcher.snapshot().usage;
            usage.get(key).map_or(0, |used| used.count)
        }

        fn open(&self, key: &str) -> Result<(), OpenError> {
            futures::executor::block_on(self.launcher.open(key)).expect("an answer")
        }

        /// The scans begun, once the thread has done all it was asked: a job for an unlisted
        /// key never reaches it, so an opening of a listed one marks the end.
        fn scans(&self) -> usize {
            self.open("org.a.mail").unwrap();
            self.system.get(|world| world.scans)
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.system.set(|world| world.held = false);
            self.launcher.stop();
        }
    }

    #[test]
    fn a_start_lists_the_apps_as_items_and_tells_the_ui() {
        let system = FakeSystem::new(&APPS);
        system.set(|world| world.held = true);
        let rig = Rig::start("launcher-start", system);
        let (sender, changes) = mpsc::channel();
        rig.launcher.on_change(move || {
            let _ = sender.send(());
        });
        let before = rig.launcher.snapshot();
        assert!(before.loading && before.items.is_empty() && before.scanned_at.is_none());
        rig.system.set(|world| world.held = false);
        changes.recv_timeout(Duration::from_secs(5)).unwrap();
        let after = rig.launcher.snapshot();
        assert!(!after.loading);
        assert_eq!(after.scanned_at, Some(rig.system.now()));
        let zed = Item {
            source: SourceId::Apps,
            key: "desktop:zed".into(),
            title: "Zed".into(),
            keywords: vec!["Zed keyword".into()],
        };
        assert_eq!(after.items[1], zed);
        assert!(before.loading, "a snapshot never changes");
        rig.launcher.stop();
        changes.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(rig.titles().is_empty(), "nothing while off");
    }

    #[test]
    fn a_refresh_scans_only_a_list_older_than_thirty_seconds() {
        let rig = Rig::ready("launcher-refresh");
        for (clock, scans) in [(0, 1), (29, 1), (30, 1), (31, 2), (61, 2), (62, 3)] {
            rig.system.set(|world| world.clock = clock);
            rig.launcher.refresh();
            assert_eq!(rig.scans(), scans, "at {clock} s");
        }
        rig.system.set(|world| world.clock = 10);
        rig.launcher.refresh();
        assert_eq!(rig.scans(), 4, "the clock was moved back");
    }

    #[test]
    fn a_refresh_shows_what_was_installed_and_removed_since() {
        let rig = Rig::ready("launcher-refresh-list");
        rig.system.set(|world| {
            world.clock = 31;
            world.apps = Some(vec![("new", "New")]);
        });
        rig.launcher.refresh();
        wait_for("the new list", || rig.titles() == ["New"]);
        let gone = OpenError::NotListed {
            key: "org.a.mail".into(),
        };
        assert_eq!(rig.open("org.a.mail"), Err(gone));
    }

    #[test]
    fn refreshes_during_a_scan_add_none() {
        let system = FakeSystem::new(&APPS);
        system.set(|world| world.held = true);
        let rig = Rig::start("launcher-refresh-twice", system);
        for _ in 0..3 {
            rig.launcher.refresh();
        }
        rig.system.set(|world| world.held = false);
        rig.wait_loaded();
        assert_eq!(rig.scans(), 1);
    }

    #[test]
    fn a_failed_scan_keeps_the_list_and_the_next_refresh_tries_again() {
        let rig = Rig::ready("launcher-scan-error");
        let scanned_at = rig.launcher.snapshot().scanned_at;
        rig.system.set(|world| {
            world.clock = 31;
            world.apps = None;
        });
        rig.launcher.refresh();
        assert_eq!(rig.scans(), 2);
        assert_eq!(rig.titles(), ["Mail", "Zed"]);
        assert_eq!(rig.launcher.snapshot().scanned_at, scanned_at);
        rig.system.set(|world| world.apps = Some(vec![]));
        rig.launcher.refresh();
        wait_for("the empty list", || rig.titles().is_empty());
    }

    #[test]
    fn a_first_scan_that_fails_ends_the_loading_and_a_refresh_repeats_it_at_once() {
        let rig = Rig::start("launcher-first-error", FakeSystem::default());
        rig.wait_loaded();
        assert_eq!(rig.launcher.snapshot().scanned_at, None);
        rig.system.set(|world| world.apps = Some(APPS.to_vec()));
        rig.launcher.refresh();
        wait_for("the list", || rig.titles() == ["Mail", "Zed"]);
    }

    #[test]
    fn an_opening_starts_the_app_counts_it_and_saves_the_count() {
        let rig = Rig::ready("launcher-open");
        assert!(!rig.file().exists());
        rig.open("desktop:zed").unwrap();
        rig.system.set(|world| world.clock = 5);
        rig.open("desktop:zed").unwrap();
        let launched = rig.system.get(|world| world.launched.clone());
        assert_eq!(launched, ["desktop:zed", "desktop:zed"]);
        let snapshot = rig.launcher.snapshot();
        let used = snapshot.usage.get("desktop:zed").unwrap();
        assert_eq!((used.count, used.last_used), (2, START + 5));
        assert_eq!(Usage::load(&rig.file()).unwrap(), snapshot.usage);
        assert_mode(&rig.file(), 0o600);
        assert_mode(rig.file().parent().unwrap(), 0o700);
        let home = snapshot.home(&[], rig.launcher.unix_now());
        assert_eq!(home.most_used[0].title, "Zed");
        assert_eq!(home.all.len(), 2);
    }

    #[test]
    fn a_refused_start_reaches_the_caller_and_is_not_counted() {
        let rig = Rig::ready("launcher-open-refused");
        rig.system
            .set(|world| world.refusal = Some("it is damaged"));
        let refused = OpenError::Failed {
            title: "Mail".into(),
            reason: "it is damaged".into(),
        };
        assert_eq!(rig.open("org.a.mail"), Err(refused));
        assert_eq!(rig.count("org.a.mail"), 0);
        assert!(!rig.file().exists());
        rig.system.set(|world| world.refusal = None);
        rig.open("org.a.mail").unwrap();
        assert_eq!(rig.count("org.a.mail"), 1, "the thread goes on");
    }

    #[test]
    fn a_key_that_is_not_in_the_list_never_reaches_the_system() {
        let rig = Rig::ready("launcher-open-unlisted");
        for key in ["", "org.a", "ORG.A.MAIL", "org.a.mail ", "/bin/sh"] {
            let unlisted = OpenError::NotListed { key: key.into() };
            assert_eq!(rig.open(key), Err(unlisted));
        }
        assert!(rig.system.get(|world| world.launched.is_empty()));
    }

    #[test]
    fn an_action_is_counted_and_saved_but_never_reaches_the_system() {
        let rig = Rig::ready("launcher-count-action");
        // An id that looks like a bundle id, and one of an app in the list.
        for id in ["color.pick", "com.apple.Safari", "org.a.mail"] {
            let key = action_key(id);
            for used in [1, 2] {
                rig.launcher.count_action(id);
                wait_for("the count", || rig.count(&key) == used);
                let unlisted = OpenError::NotListed { key: key.clone() };
                assert_eq!(rig.open(&key), Err(unlisted), "though it is in the usage");
            }
        }
        assert_eq!(rig.count("org.a.mail"), 0, "the app of that id is another");
        assert!(rig.system.get(|world| world.launched.is_empty()));
        wait_for("the saved count", || {
            Usage::load(&rig.file()).unwrap() == rig.launcher.snapshot().usage
        });
        rig.launcher.stop();
        rig.launcher.count_action("color.pick");
        assert_eq!(rig.count("action:color.pick"), 0, "nothing while off");
    }

    #[test]
    fn before_the_first_list_and_while_off_nothing_opens() {
        let system = FakeSystem::new(&APPS);
        system.set(|world| world.held = true);
        let rig = Rig::start("launcher-open-early", system);
        assert_eq!(rig.open("org.a.mail"), Err(OpenError::Loading));
        rig.launcher.stop();
        assert_eq!(rig.open("org.a.mail"), Err(OpenError::NotRunning));
        rig.launcher.refresh();
        assert!(rig.system.get(|world| world.launched.is_empty()));
    }

    #[test]
    fn a_stop_does_not_wait_and_cancels_what_has_not_begun() {
        let rig = Rig::ready("launcher-stop");
        rig.system.set(|world| world.held = true);
        let begun = rig.launcher.open("org.a.mail");
        let waiting = rig.launcher.open("desktop:zed");
        wait_for("the launch", || {
            rig.system.get(|world| world.launched.len() == 1)
        });
        rig.launcher.stop();
        rig.system.set(|world| world.held = false);
        assert_eq!(futures::executor::block_on(begun), Ok(Ok(())));
        assert!(futures::executor::block_on(waiting).is_err(), "cancelled");
        assert_eq!(rig.system.get(|world| world.launched.len()), 1);
        assert!(!rig.file().exists(), "the old run writes nothing");
    }

    #[test]
    fn a_new_run_ignores_the_scan_of_the_last_one_and_keeps_the_usage() {
        let rig = Rig::ready("launcher-restart");
        rig.open("org.a.mail").unwrap();
        rig.system.set(|world| {
            world.held = true;
            world.clock = 31;
        });
        rig.launcher.refresh();
        wait_for("the second scan", || {
            rig.system.get(|world| world.scans == 2)
        });
        rig.launcher.stop();
        rig.launcher.start(rig.file()).unwrap();
        wait_for("the third scan", || {
            rig.system.get(|world| world.scans == 3)
        });
        assert!(rig.launcher.snapshot().loading);
        rig.system.set(|world| world.held = false);
        rig.wait_loaded();
        assert_eq!(rig.titles(), ["Mail", "Zed"]);
        assert_eq!(rig.count("org.a.mail"), 1);
        rig.open("org.a.mail").unwrap();
        assert_eq!(rig.count("org.a.mail"), 2);
    }

    #[test]
    fn a_broken_usage_file_is_kept_aside_and_the_usage_starts_empty() {
        let system = FakeSystem::new(&APPS);
        let dir = TempDir::new("launcher-broken-usage");
        let file = dir.path().join("usage.json");
        std::fs::write(&file, "garbage").unwrap();
        let launcher = Arc::new(Launcher::new(Box::new(system.clone())));
        launcher.start(file.clone()).unwrap();
        wait_for("the first scan", || !launcher.snapshot().loading);
        assert_eq!(launcher.snapshot().usage, Usage::default());
        let broken = dir.path().join("usage.json.broken");
        assert_eq!(std::fs::read_to_string(&broken).unwrap(), "garbage");
        futures::executor::block_on(launcher.open("org.a.mail"))
            .unwrap()
            .unwrap();
        assert!(Usage::load(&file).unwrap().get("org.a.mail").is_some());
        assert_eq!(std::fs::read_to_string(&broken).unwrap(), "garbage");
        launcher.stop();
    }
}
