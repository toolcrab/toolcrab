//! The list of what can be opened, kept by one service thread that scans the installed apps and
//! starts them, so no caller blocks. Each file is opened on a thread of its own: a dead network
//! share may never answer.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use futures::channel::oneshot;
use toolcrab_platform::{AppId, AppListing};

use super::usage::Usage;
use super::{Item, SourceId, action_key, file_key};

/// [`Launcher::refresh`] scans again only when the list is older than this.
pub const FRESH: Duration = Duration::from_secs(30);

/// The clock and the OS calls. All but `now` block: only the service thread calls `apps` and
/// `launch`, only the thread of [`Pictures`](super::files::preview::Pictures) `is_cloud_only` and
/// `picture`, only a thread of its own `open_folder_access`, and only the thread of a file opening
/// the others. A system that does not implement those about files neither opens nor shows any, nor
/// gives a picture.
pub trait System: Send + Sync {
    fn now(&self) -> SystemTime;
    /// The installed apps, in any order.
    fn apps(&self) -> Result<Vec<AppListing>>;
    /// Starts `app`, or brings it to the front when it runs.
    fn launch(&self, app: &AppId) -> Result<()>;
    /// Whether opening `path` could run something; an error of kind `NotFound` when it is gone.
    fn file_runs(&self, _path: &Path) -> io::Result<bool> {
        Err(io::ErrorKind::Unsupported.into())
    }
    /// Opens `path` in its default app.
    fn open_file(&self, _path: &Path) -> Result<()> {
        anyhow::bail!("opens no files")
    }
    /// Shows `path` in the file manager.
    fn reveal(&self, _path: &Path) -> Result<()> {
        anyhow::bail!("shows no files")
    }
    /// Opens the system's settings where apps are allowed to read the user's folders.
    fn open_folder_access(&self) -> Result<()> {
        anyhow::bail!("opens no settings")
    }
    /// Whether the content of `path` is still in the cloud, without downloading it; an error of
    /// kind `NotFound` when it is gone.
    fn is_cloud_only(&self, _path: &Path) -> io::Result<bool> {
        Err(io::ErrorKind::Unsupported.into())
    }
    /// A PNG of `path` that fits in `width` × `height` points at `scale` pixels per point. May
    /// download the file.
    fn picture(&self, _path: &Path, _width: f64, _height: f64, _scale: f64) -> Result<Vec<u8>> {
        anyhow::bail!("gives no pictures")
    }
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

    fn file_runs(&self, path: &Path) -> io::Result<bool> {
        toolcrab_platform::file_runs(path)
    }

    fn open_folder_access(&self) -> Result<()> {
        toolcrab_platform::open_system_settings(toolcrab_platform::SystemSetting::FilesAndFolders)
    }

    fn open_file(&self, path: &Path) -> Result<()> {
        toolcrab_platform::open_file(path)
    }

    fn reveal(&self, path: &Path) -> Result<()> {
        toolcrab_platform::reveal_in_file_manager(path)
    }

    fn is_cloud_only(&self, path: &Path) -> io::Result<bool> {
        std::fs::metadata(path).map(|file| toolcrab_platform::is_cloud_only_by_path(&file))
    }

    fn picture(&self, path: &Path, width: f64, height: f64, scale: f64) -> Result<Vec<u8>> {
        toolcrab_platform::file_thumbnail(path, width, height, scale)
    }
}

/// Why an item or a file was not opened. The `Display` text is English, for the log and the
/// commands. The variants of a file hold neither its name nor the system's text, which may contain
/// the path.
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
    /// The file was deleted.
    FileGone,
    /// The system neither opened the file nor showed it in its folder, or the file was not found
    /// and may be on a disk that is not connected.
    FileFailed,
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
            Self::FileGone => write!(f, "the file is not there any more"),
            Self::FileFailed => write!(f, "the system could not open or show the file"),
        }
    }
}

impl std::error::Error for OpenError {}

/// The result of one [`Launcher::open`]: await it, or ask with `try_recv`. `Canceled` when the
/// feature stopped before the item was opened. Dropping it does not stop the opening.
pub type Opening = oneshot::Receiver<Result<(), OpenError>>;

/// What [`Launcher::open_file`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileOpened {
    /// Its default app got it.
    Opened,
    /// It could run something, or the system did not tell: it was shown in its folder instead.
    ShownInFolder,
}

/// The result of one [`Launcher::open_file`] (`T` is [`FileOpened`]) or [`Launcher::reveal`]
/// (`()`): await it, or ask with `try_recv`. It does not come while the file's disk does not answer,
/// and is [`OpenError::NotRunning`] when the feature stopped before the file was opened or shown.
/// Dropping it does not stop the opening.
pub type FileOpening<T> = oneshot::Receiver<Result<T, OpenError>>;

/// The list and the usage at one moment. Empty while the feature is off.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    /// The apps, in no particular order; `rank` orders them.
    pub items: Vec<Item>,
    pub usage: Usage,
    /// When `items` were listed; `None` while no scan has succeeded.
    pub scanned_at: Option<SystemTime>,
    /// The first scan has not ended yet. False with `scanned_at` `None`: it failed.
    pub loading: bool,
}

type OnChange = Arc<dyn Fn() + Send + Sync>;
type IsDeleted = Box<dyn Fn(&Path) -> bool + Send + Sync>;

enum Job {
    Scan,
    Open(Item, oneshot::Sender<Result<(), OpenError>>),
    /// Counts one use of this key.
    Count(String),
    /// Drops this key from the usage.
    Forget(String),
    /// Drops the files that are under none of these folders.
    ForgetFilesOutside(Vec<PathBuf>),
    /// Drops the files that are under one of the `removed` folders and under none of `kept`.
    ForgetFilesUnder {
        removed: Vec<PathBuf>,
        kept: Vec<PathBuf>,
    },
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
    /// [`Launcher::tell_deleted_by`].
    is_deleted: OnceLock<IsDeleted>,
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
            is_deleted: OnceLock::new(),
        }
    }

    /// For the calls that need no run of the service.
    pub(crate) fn system(&self) -> &dyn System {
        &*self.system
    }

    /// Opens the system's settings where the user allows Toolcrab to read a folder. A failure is
    /// only logged.
    pub fn open_folder_access(self: &Arc<Self>) {
        let launcher = self.clone();
        let spawned = thread::Builder::new()
            .name("toolcrab-launcher-access".into())
            .spawn(move || {
                if let Err(error) = launcher.system.open_folder_access() {
                    log::error!("the settings of the access to folders did not open: {error:#}");
                }
            });
        if let Err(error) = spawned {
            log::error!(
                "cannot start the thread that opens the settings of the access to folders: {}",
                error.kind()
            );
        }
    }

    /// The current state; cheap (a shared pointer). It does not change: take a new one after
    /// `on_change`.
    pub fn snapshot(&self) -> Arc<Snapshot> {
        lock(&self.inner).snapshot.clone()
    }

    /// The time for `rank`, in unix seconds.
    pub fn unix_now(&self) -> u64 {
        self.system
            .now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_secs())
    }

    /// Sets the one callback that runs when the snapshot changed: after each scan and each
    /// change of the usage (on the service thread), and at a stop (on the caller's).
    pub fn on_change(&self, callback: impl Fn() + Send + Sync + 'static) {
        *lock(&self.on_change) = Some(Arc::new(callback));
    }

    /// Sets, once, what tells whether a file that was not found is known to be deleted. Without it
    /// none is. It runs on the thread of the file, so it may wait for the disk.
    pub(crate) fn tell_deleted_by(
        &self,
        is_deleted: impl Fn(&Path) -> bool + Send + Sync + 'static,
    ) {
        let _ = self.is_deleted.set(Box::new(is_deleted));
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

    /// Opens the file at `path` in its default app. One that could run something (a program, a
    /// script, a shortcut), or of which the system does not tell, is never opened but shown in
    /// its folder. Only for the user's own click or Enter, never for a command.
    ///
    /// Waits for no scan and no other opening. A success is counted under [`file_key`] soon after
    /// the result; a file known to be deleted leaves the usage.
    pub fn open_file(self: &Arc<Self>, path: &Path) -> FileOpening<FileOpened> {
        self.on_file_thread(path, |launcher, run, path| {
            let runs = launcher.look_at_file(run, path)?;
            // A stop that came while the disk did not answer.
            if launcher.update(run, |_| ()).is_none() {
                return Err(OpenError::NotRunning);
            }
            let opened = if runs {
                launcher.show_file(path)?;
                FileOpened::ShownInFolder
            } else {
                if launcher.system.open_file(path).is_err() {
                    log::warn!("the system could not open a file");
                    return Err(OpenError::FileFailed);
                }
                FileOpened::Opened
            };
            if let Some(key) = file_key(path) {
                launcher.send(run, Job::Count(key));
            }
            Ok(opened)
        })
    }

    /// Shows the file at `path` in the file manager; not counted as a use. A file known to
    /// be deleted leaves the usage.
    pub fn reveal(self: &Arc<Self>, path: &Path) -> FileOpening<()> {
        self.on_file_thread(path, |launcher, run, path| {
            launcher.look_at_file(run, path)?;
            if launcher.update(run, |_| ()).is_none() {
                return Err(OpenError::NotRunning);
            }
            launcher.show_file(path)
        })
    }

    /// Drops from the usage the files that are under none of `folders`: those of folders the user
    /// removed. `folders` must hold every chosen folder, also one whose disk is unplugged. Looks
    /// at no disk: a folder that is a link must be given as its target, under which its files are
    /// listed. Nothing while the feature is off.
    pub(crate) fn forget_files_outside(&self, folders: Vec<PathBuf>) {
        if let Some(jobs) = &lock(&self.inner).jobs {
            let _ = jobs.send(Job::ForgetFilesOutside(folders));
        }
    }

    /// Drops from the usage the files that are under one of the `removed` folders and under none of
    /// `kept`. Unlike [`Launcher::forget_files_outside`] it needs no knowledge of the other
    /// folders. Looks at no disk. Nothing while the feature is off.
    pub(crate) fn forget_files_under(&self, removed: Vec<PathBuf>, kept: Vec<PathBuf>) {
        if let Some(jobs) = &lock(&self.inner).jobs {
            let _ = jobs.send(Job::ForgetFilesUnder { removed, kept });
        }
    }

    /// Runs `work` with the current run and `path` on a thread of its own, which is never joined.
    fn on_file_thread<T: Send + 'static>(
        self: &Arc<Self>,
        path: &Path,
        work: impl FnOnce(&Self, u64, &Path) -> Result<T, OpenError> + Send + 'static,
    ) -> FileOpening<T> {
        let run = {
            let inner = lock(&self.inner);
            inner.jobs.is_some().then_some(inner.run)
        };
        let Some(run) = run else {
            return answered(Err(OpenError::NotRunning));
        };
        let (done, opening) = oneshot::channel();
        let (launcher, path) = (self.clone(), path.to_path_buf());
        let spawned = thread::Builder::new()
            .name("toolcrab-launcher-file".into())
            .spawn(move || {
                let _ = done.send(work(&launcher, run, &path));
            });
        if let Err(error) = spawned {
            log::error!(
                "cannot start the thread that opens a file: {}",
                error.kind()
            );
            return answered(Err(OpenError::FileFailed));
        }
        opening
    }

    /// Whether the file must not be opened, only shown; what the system does not tell counts so.
    fn look_at_file(&self, run: u64, path: &Path) -> Result<bool, OpenError> {
        match self.system.file_runs(path) {
            Ok(runs) => Ok(runs),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let is_deleted = self.is_deleted.get().is_some_and(|tells| tells(path));
                if !is_deleted {
                    log::warn!("a file was not found, but it may not be deleted");
                    return Err(OpenError::FileFailed);
                }
                if let Some(key) = file_key(path) {
                    self.send(run, Job::Forget(key));
                }
                Err(OpenError::FileGone)
            }
            Err(error) => {
                log::warn!("cannot tell whether a file runs: {}", error.kind());
                Ok(true)
            }
        }
    }

    fn show_file(&self, path: &Path) -> Result<(), OpenError> {
        self.system.reveal(path).map_err(|_| {
            log::warn!("the system could not show a file in its folder");
            OpenError::FileFailed
        })
    }

    /// Hands `job` to the service thread, unless `run` is over. The thread of a file asks for the
    /// sender only here: one it kept would hold the service thread of an ended run.
    fn send(&self, run: u64, job: Job) {
        self.update(run, |inner| {
            if let Some(jobs) = &inner.jobs {
                let _ = jobs.send(job);
            }
        });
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
            self.run_job(run, usage_file, job);
        }
    }

    fn run_job(&self, run: u64, usage_file: &Path, job: Job) {
        match job {
            Job::Scan => self.scan(run),
            Job::Open(item, done) => {
                let _ = done.send(self.launch(run, usage_file, &item));
            }
            Job::Count(key) => self.count(run, usage_file, &key),
            Job::Forget(key) => {
                self.change_usage(run, usage_file, |usage| usage.forget(&key));
            }
            Job::ForgetFilesOutside(folders) => {
                self.change_usage(run, usage_file, |usage| {
                    usage.forget_files_outside(&folders)
                });
            }
            Job::ForgetFilesUnder { removed, kept } => {
                self.change_usage(run, usage_file, |usage| {
                    usage.forget_files_under(&removed, &kept)
                });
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
        self.change_usage(run, usage_file, |usage| {
            usage.record(key, now);
            true
        });
    }

    /// Applies `change`, which tells whether it changed anything, and then saves the usage.
    /// Nothing when `run` is over.
    fn change_usage(&self, run: u64, usage_file: &Path, change: impl FnOnce(&mut Usage) -> bool) {
        {
            let _file = lock(&self.file);
            let usage = self.update(run, |inner| {
                let usage = &mut Arc::make_mut(&mut inner.snapshot).usage;
                change(usage).then(|| usage.clone())
            });
            let Some(usage) = usage.flatten() else { return };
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

fn answered<T>(result: Result<T, OpenError>) -> FileOpening<T> {
    let (done, opening) = oneshot::channel();
    let _ = done.send(result);
    opening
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
    use crate::service::rank;
    use std::sync::Condvar;
    use std::time::Instant;
    use toolcrab_core::testing::{TempDir, assert_mode, capture_logs, logged};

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
        /// The answer about every file: it runs, or the kind of the error.
        pub file_runs: Option<io::Result<bool>>,
        /// The answer about every file: it is in the cloud, or the kind of the error.
        pub file_in_cloud: Option<io::Result<bool>>,
        /// The calls for a picture under way, and the most there were at once.
        pub pictures: usize,
        pub most_pictures: usize,
        /// A picture is a real PNG, another one for each file.
        pub gives_png: bool,
        /// The thread of each call for a picture.
        pub picture_threads: Vec<(thread::ThreadId, Option<String>)>,
        /// Why no file is opened or shown and none has a picture.
        pub file_refusal: Option<&'static str>,
        /// The calls about files, those that failed too.
        pub file_calls: Vec<(FileCall, PathBuf)>,
        /// Such a call that began does not end.
        pub file_held: Option<FileCall>,
        /// A file that is not found may be on a disk that is away.
        pub disk_away: bool,
        /// How often the settings of the access to folders were opened.
        pub folder_access_opened: usize,
        /// While true, such an opening that began does not end.
        pub folder_access_held: bool,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum FileCall {
        Look,
        Open,
        Reveal,
        Cloud,
        Picture,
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

        fn file_call(&self, call: FileCall, path: &Path) -> MutexGuard<'_, World> {
            self.set(|world| world.file_calls.push((call, path.into())));
            let world = self.0.0.lock().unwrap();
            let held = |world: &mut World| world.file_held == Some(call);
            self.0.1.wait_while(world, held).unwrap()
        }

        fn act_on_file(&self, call: FileCall, path: &Path) -> Result<()> {
            match self.file_call(call, path).file_refusal {
                Some(reason) => anyhow::bail!("{}: {reason}", path.display()),
                None => Ok(()),
            }
        }
    }

    /// Two pixels, a black and a white one.
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x02\0\0\0\x01\x08\0\0\0\0\xd1I V\
        \0\0\0\x0bIDATx\xdac`\xf8\x0f\0\x01\x02\x01\0\xd1\x1a\xcb\x8f\0\0\0\0IEND\xaeB`\x82";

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

        fn file_runs(&self, path: &Path) -> io::Result<bool> {
            answer_about(path, &self.file_call(FileCall::Look, path).file_runs)
        }

        fn open_folder_access(&self) -> Result<()> {
            self.set(|world| world.folder_access_opened += 1);
            let world = self.0.0.lock().unwrap();
            let held = |world: &mut World| world.folder_access_held;
            drop(self.0.1.wait_while(world, held).unwrap());
            Ok(())
        }

        fn open_file(&self, path: &Path) -> Result<()> {
            self.act_on_file(FileCall::Open, path)
        }

        fn reveal(&self, path: &Path) -> Result<()> {
            self.act_on_file(FileCall::Reveal, path)
        }

        fn is_cloud_only(&self, path: &Path) -> io::Result<bool> {
            answer_about(path, &self.file_call(FileCall::Cloud, path).file_in_cloud)
        }

        /// The bytes tell what was asked for, after a PNG if `World::gives_png`: a decoder stops at
        /// its end.
        fn picture(&self, path: &Path, width: f64, height: f64, scale: f64) -> Result<Vec<u8>> {
            let thread = thread::current();
            self.set(|world| {
                world.pictures += 1;
                world.most_pictures = world.most_pictures.max(world.pictures);
                let name = thread.name().map(str::to_string);
                world.picture_threads.push((thread.id(), name));
            });
            let done = self.act_on_file(FileCall::Picture, path);
            self.set(|world| world.pictures -= 1);
            let asked = format!("{} {width}x{height}@{scale}", path.display()).into_bytes();
            let png = if self.get(|world| world.gives_png) {
                PNG
            } else {
                b""
            };
            done.map(|()| [png, &asked].concat())
        }
    }

    /// `false` without an `answer`; an error names the file, as those of a system can.
    fn answer_about(path: &Path, answer: &Option<io::Result<bool>>) -> io::Result<bool> {
        match answer {
            None => Ok(false),
            Some(Ok(answer)) => Ok(*answer),
            Some(Err(error)) => {
                let text = format!("{}: {error}", path.display());
                Err(io::Error::new(error.kind(), text))
            }
        }
    }

    /// The most a test waits for what must happen. Far above what a busy computer needs: only a
    /// test that fails waits this long.
    pub(crate) const PATIENCE: Duration = Duration::from_secs(60);

    /// Waits until `done`, for at most [`PATIENCE`].
    #[track_caller]
    pub(crate) fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + PATIENCE;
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
            launcher.tell_deleted_by(|_| true);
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
                let file = self.dir.path().join("usage.json");
                self.launcher.run_job(0, &file, job);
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
            let system = rig.system.clone();
            rig.launcher
                .tell_deleted_by(move |_| !system.get(|world| world.disk_away));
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

        fn open_file(&self, path: impl AsRef<Path>) -> Result<FileOpened, OpenError> {
            let opening = self.launcher.open_file(path.as_ref());
            futures::executor::block_on(opening).expect("an answer")
        }

        fn reveal(&self, path: &str) -> Result<(), OpenError> {
            let opening = self.launcher.reveal(Path::new(path));
            futures::executor::block_on(opening).expect("an answer")
        }

        /// The calls about files since the last time.
        fn file_calls(&self) -> Vec<FileCall> {
            let mut calls = Vec::new();
            self.system
                .set(|world| calls = std::mem::take(&mut world.file_calls));
            calls.into_iter().map(|(call, _)| call).collect()
        }

        fn wait_file_call(&self, call: FileCall) {
            wait_for("the call", || {
                let last = |world: &World| world.file_calls.last().map(|(last, _)| *last);
                self.system.get(last) == Some(call)
            });
        }

        /// Waits until the service thread did what it was asked before.
        fn settle(&self) {
            self.open("org.a.mail").unwrap();
        }

        fn saved(&self) -> Usage {
            Usage::load(&self.file()).unwrap()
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
            self.system.set(|world| {
                world.held = false;
                world.file_held = None;
            });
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
        let home = rank::home(&snapshot.items, &snapshot.usage, rig.launcher.unix_now());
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

    const FILE: &str = "/docs/Plan.pdf";
    const KEY: &str = "file:/docs/Plan.pdf";

    #[test]
    fn a_document_is_opened_and_counted_under_its_path() {
        let rig = Rig::ready("launcher-file-open");
        assert_eq!(rig.open_file(FILE), Ok(FileOpened::Opened));
        let calls = rig.system.get(|world| world.file_calls.clone());
        let path = PathBuf::from(FILE);
        assert_eq!(
            calls,
            [(FileCall::Look, path.clone()), (FileCall::Open, path)]
        );
        wait_for("the count", || rig.count(KEY) == 1);
        let used = rig.launcher.snapshot().usage.get(KEY).unwrap();
        assert_eq!(used.last_used, START);
        wait_for("the saved count", || rig.saved().get(KEY).is_some());
        let usage = &rig.launcher.snapshot().usage;
        assert_eq!(usage.files().collect::<Vec<_>>(), [Path::new(FILE)]);
        assert_eq!(rig.titles(), ["Mail", "Zed"], "a file is no item");
    }

    #[test]
    fn a_file_that_runs_or_may_run_is_shown_in_its_folder_and_never_opened() {
        let rig = Rig::ready("launcher-file-runs");
        let answers = [
            Ok(true),
            Err(io::ErrorKind::PermissionDenied.into()),
            Err(io::ErrorKind::TimedOut.into()),
        ];
        for (answer, used) in answers.into_iter().zip(1..) {
            rig.system.set(|world| world.file_runs = Some(answer));
            assert_eq!(rig.open_file(FILE), Ok(FileOpened::ShownInFolder));
            assert_eq!(rig.file_calls(), [FileCall::Look, FileCall::Reveal]);
            wait_for("the count", || rig.count(KEY) == used);
        }
        rig.system.set(|world| world.file_refusal = Some("no"));
        assert_eq!(rig.open_file(FILE), Err(OpenError::FileFailed));
        assert_eq!(rig.file_calls(), [FileCall::Look, FileCall::Reveal]);
        rig.settle();
        assert_eq!(rig.count(KEY), 3, "a failure is not counted");
    }

    #[test]
    fn a_gone_file_is_neither_opened_nor_shown_and_leaves_the_saved_usage() {
        let rig = Rig::ready("launcher-file-gone");
        let open = |rig: &Rig| rig.open_file(FILE).map(drop);
        let reveal = |rig: &Rig| rig.reveal(FILE);
        for ask in [&open as &dyn Fn(&Rig) -> _, &reveal] {
            rig.system.set(|world| world.file_runs = None);
            rig.open_file(FILE).unwrap();
            rig.open_file("/docs/other").unwrap();
            wait_for("the saved counts", || rig.saved().files().count() == 2);
            rig.file_calls();

            let gone = io::ErrorKind::NotFound.into();
            rig.system.set(|world| world.file_runs = Some(Err(gone)));
            assert_eq!(ask(&rig), Err(OpenError::FileGone));
            assert_eq!(rig.file_calls(), [FileCall::Look]);
            wait_for("the saved usage without it", || {
                rig.saved().get(KEY).is_none()
            });
            assert_eq!(rig.count(KEY), 0);
            assert!(rig.count("file:/docs/other") > 0);
        }
    }

    #[test]
    fn a_file_whose_disk_is_away_fails_and_keeps_its_usage() {
        let rig = Rig::ready("launcher-file-away");
        rig.open_file(FILE).unwrap();
        wait_for("the saved count", || rig.saved().get(KEY).is_some());
        rig.file_calls();
        rig.system.set(|world| {
            world.file_runs = Some(Err(io::ErrorKind::NotFound.into()));
            world.disk_away = true;
        });
        assert_eq!(rig.open_file(FILE), Err(OpenError::FileFailed));
        assert_eq!(rig.reveal(FILE), Err(OpenError::FileFailed));
        assert_eq!(rig.file_calls(), [FileCall::Look, FileCall::Look]);
        rig.settle();
        assert_eq!(rig.count(KEY), 1);
        assert!(rig.saved().get(KEY).is_some());
    }

    #[test]
    fn a_file_is_shown_on_request_and_that_is_no_use() {
        let rig = Rig::ready("launcher-file-reveal");
        for runs in [false, true] {
            rig.system.set(|world| world.file_runs = Some(Ok(runs)));
            assert_eq!(rig.reveal(FILE), Ok(()));
            assert_eq!(rig.file_calls(), [FileCall::Look, FileCall::Reveal]);
        }
        rig.system.set(|world| world.file_refusal = Some("no"));
        assert_eq!(rig.reveal(FILE), Err(OpenError::FileFailed));
        rig.settle();
        assert_eq!(rig.count(KEY), 0);
    }

    #[test]
    fn no_error_and_no_log_line_tells_a_file_s_name_path_or_the_system_s_reason() {
        capture_logs();
        let rig = Rig::ready("launcher-file-private");
        let path = "/Hushfolder/Hushname.pdf";
        let mut texts = Vec::new();
        for kind in [
            None,
            Some(io::ErrorKind::PermissionDenied),
            Some(io::ErrorKind::NotFound),
        ] {
            rig.system.set(|world| {
                world.file_runs = kind.map(|kind| Err(io::Error::new(kind, "Hushreason")));
                world.file_refusal = Some("Hushreason");
            });
            for error in [
                rig.open_file(path).unwrap_err(),
                rig.reveal(path).unwrap_err(),
            ] {
                texts.push(format!("{error} {error:?}"));
            }
        }
        let lines = logged();
        for expected in [
            "the system could not open a file",
            "the system could not show a file in its folder",
            "cannot tell whether a file runs: permission denied",
        ] {
            assert!(lines.iter().any(|line| line == expected), "{expected}");
        }
        for text in texts.iter().chain(&lines) {
            assert!(!text.contains("Hush"), "{text}");
        }
    }

    #[test]
    fn the_settings_of_the_folder_access_open_while_the_caller_goes_on() {
        let system = FakeSystem::new(&[]);
        system.set(|world| world.folder_access_held = true);
        let launcher = Arc::new(Launcher::new(Box::new(system.clone())));
        // On a thread of its own, so that a call that waits fails the test and does not hang it.
        let caller = thread::spawn(move || launcher.open_folder_access());
        wait_for("the call returns", || caller.is_finished());
        wait_for("the system is asked", || {
            system.get(|world| world.folder_access_opened) == 1
        });
        system.set(|world| world.folder_access_held = false);
    }

    #[test]
    fn an_app_opens_while_a_file_opening_hangs() {
        for call in [FileCall::Look, FileCall::Open, FileCall::Reveal] {
            let rig = Rig::ready("launcher-file-hangs");
            rig.system.set(|world| {
                world.file_held = Some(call);
                world.file_runs = Some(Ok(call == FileCall::Reveal));
            });
            let mut hanging = rig.launcher.open_file(Path::new(FILE));
            rig.wait_file_call(call);
            rig.open("org.a.mail").unwrap();
            assert_eq!(rig.count("org.a.mail"), 1);
            assert_eq!(hanging.try_recv(), Ok(None), "still hanging");
        }
    }

    #[test]
    fn a_file_opening_that_outlives_its_run_changes_nothing_in_the_next() {
        for (call, result) in [
            (FileCall::Look, Err(OpenError::NotRunning)),
            (FileCall::Open, Ok(FileOpened::Opened)),
        ] {
            let rig = Rig::ready("launcher-file-restart");
            rig.system.set(|world| world.file_held = Some(call));
            let late = rig.launcher.open_file(Path::new(FILE));
            rig.wait_file_call(call);
            rig.launcher.stop();
            rig.launcher.start(rig.file()).unwrap();
            rig.wait_loaded();
            rig.system.set(|world| world.file_held = None);
            assert_eq!(futures::executor::block_on(late).unwrap(), result);
            assert_eq!(rig.file_calls().last(), Some(&call), "nothing opened late");
            rig.settle();
            assert_eq!(rig.count(KEY), 0);
            assert_eq!(rig.saved().get(KEY), None);
            rig.open_file(FILE).unwrap();
            wait_for("the count", || rig.count(KEY) == 1);
        }
    }

    #[test]
    fn a_late_answer_that_a_file_is_gone_forgets_nothing_in_the_next_run() {
        let rig = Rig::ready("launcher-file-gone-late");
        rig.open_file(FILE).unwrap();
        wait_for("the saved count", || rig.saved().get(KEY).is_some());
        rig.file_calls();
        rig.system.set(|world| {
            world.file_runs = Some(Err(io::ErrorKind::NotFound.into()));
            world.file_held = Some(FileCall::Look);
        });
        let late = rig.launcher.open_file(Path::new(FILE));
        rig.wait_file_call(FileCall::Look);
        rig.launcher.stop();
        rig.launcher.start(rig.file()).unwrap();
        rig.wait_loaded();
        rig.system.set(|world| world.file_held = None);
        let gone = Err(OpenError::FileGone);
        assert_eq!(futures::executor::block_on(late).unwrap(), gone);
        rig.settle();
        assert_eq!(rig.count(KEY), 1);
    }

    #[test]
    fn while_off_no_file_is_touched() {
        let rig = Rig::ready("launcher-file-off");
        rig.launcher.stop();
        assert_eq!(rig.open_file(FILE), Err(OpenError::NotRunning));
        assert_eq!(rig.reveal(FILE), Err(OpenError::NotRunning));
        assert!(rig.file_calls().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_path_that_is_not_unicode_opens_and_is_not_counted() {
        use std::os::unix::ffi::OsStrExt;
        let rig = Rig::ready("launcher-file-odd");
        let path = Path::new(std::ffi::OsStr::from_bytes(b"/docs/\xff.pdf"));
        assert_eq!(rig.open_file(path), Ok(FileOpened::Opened));
        let (call, opened) = rig.system.get(|world| world.file_calls[1].clone());
        assert_eq!((call, opened.as_path()), (FileCall::Open, path));
        rig.settle();
        assert_eq!(rig.launcher.snapshot().usage.files().count(), 0);
    }

    #[test]
    fn the_files_of_a_removed_folder_leave_the_saved_usage() {
        let rig = Rig::ready("launcher-file-forget");
        for file in ["/a/do/x", "/a/doc/y"] {
            rig.open_file(file).unwrap();
        }
        wait_for("the saved counts", || rig.saved().files().count() == 2);
        rig.launcher.forget_files_outside(vec!["/a".into()]);
        rig.settle();
        assert_eq!(rig.saved().files().count(), 2, "/a is still chosen");
        rig.launcher
            .forget_files_outside(vec!["/b".into(), "/a/doc".into()]);
        rig.settle();
        let saved = rig.saved();
        assert_eq!(saved.files().collect::<Vec<_>>(), [Path::new("/a/doc/y")]);
        assert_eq!(saved, rig.launcher.snapshot().usage);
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
