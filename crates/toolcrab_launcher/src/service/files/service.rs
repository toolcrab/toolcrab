//! Keeps the index of the chosen folders fresh: looks at them, reads them one after another and
//! publishes a new [`FileIndex`] after each. No log line holds a name or a path.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use super::FileIndex;
use super::roots::{self, FolderState, Look, Plan, Root};
use super::walk::{self, Outcome, SILENCE, Walk, WalkControl};

/// [`Files::refresh`] reads a folder again when the last time was longer ago than this.
pub const FRESH: Duration = Duration::from_secs(5 * 60);

/// [`Files::refresh`] always reads a folder again that took less than this.
pub const QUICK: Duration = Duration::from_millis(300);

/// The least time between two signals about the progress of one reading.
const PROGRESS: Duration = Duration::from_millis(250);

/// How often the worker looks whether an earlier walk of the next folder has ended.
const LOOK_AROUND: Duration = Duration::from_millis(20);

/// The clock and the disk. Only threads of [`Files`] call what may block.
pub trait Disk: Send + Sync {
    fn now(&self) -> SystemTime;
    /// [`roots::look`]; may block for ever.
    fn look(&self, chosen: &Path) -> Look;
    /// The number of the disk the folder is on, `None` where the system tells none; may block
    /// for ever.
    fn device(&self, folder: &Path) -> Option<u64>;
    /// [`roots::plan`] with the user's home folder; may block.
    fn plan(&self, chosen: &[(PathBuf, Look)]) -> Plan;
    /// The folders for which the system asks the user before it lets the app read them. Reads
    /// nothing.
    fn guarded(&self) -> Vec<PathBuf>;
    /// [`Walk::start`]; must not block.
    fn walk(&self, root: &Root, room: usize) -> io::Result<Walk>;
}

pub struct RealDisk;

impl Disk for RealDisk {
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }

    fn look(&self, chosen: &Path) -> Look {
        roots::look(chosen)
    }

    fn device(&self, folder: &Path) -> Option<u64> {
        #[cfg(unix)]
        return std::fs::metadata(folder)
            .ok()
            .map(|metadata| std::os::unix::fs::MetadataExt::dev(&metadata));

        #[cfg(not(unix))]
        {
            let _ = folder;
            None
        }
    }

    fn plan(&self, chosen: &[(PathBuf, Look)]) -> Plan {
        roots::plan(chosen, std::env::home_dir().as_deref())
    }

    fn guarded(&self) -> Vec<PathBuf> {
        if !cfg!(target_os = "macos") {
            return Vec::new();
        }
        let folders = toolcrab_platform::user_folders();
        folders.all().into_iter().map(Path::to_path_buf).collect()
    }

    fn walk(&self, root: &Root, room: usize) -> io::Result<Walk> {
        Walk::start(root, room)
    }
}

/// What the user is told about one chosen folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderStatus {
    pub chosen: PathBuf,
    /// `Waiting` and `Reading` only for a reading the user waits for: the first one, one after a
    /// failure, one of [`Files::refresh_now`]. A refresh of a `Ready` folder does not show.
    pub state: FolderState,
    /// While `Reading` the entries found so far, else those in the index. A folder that failed
    /// can still have entries, from the last time it was read. 0 for `SameAs` and `Inside`.
    pub entries: usize,
    /// Files are missing because all folders together have more than `MAX_ENTRIES`.
    pub cut: bool,
}

type OnChange = Arc<dyn Fn() + Send + Sync>;

/// One chosen folder.
struct Folder {
    chosen: PathBuf,
    state: FolderState,
    /// What is walked for it, and whose part of the index it owns. It stays while the folder
    /// cannot be used.
    root: Option<Root>,
    /// `Look::Folder::real` of `root`.
    real: PathBuf,
    /// The last walk of `root` that was read to its end.
    walked: Option<Walked>,
    /// The disk its part was read from.
    device: Option<u64>,
}

#[derive(Clone, Copy)]
struct Walked {
    at: SystemTime,
    /// `None` for the first walk: its time can hold that of a privacy dialog.
    took: Option<Duration>,
}

impl Folder {
    fn new(chosen: PathBuf) -> Self {
        Self {
            chosen,
            state: FolderState::Waiting,
            root: None,
            real: PathBuf::new(),
            walked: None,
            device: None,
        }
    }

    fn part<'a>(&self, index: &'a FileIndex) -> Option<&'a Arc<super::RootFiles>> {
        index.part(&self.root.as_ref()?.path)
    }

    /// Whether to read it now that it can be used.
    fn is_due(&self, index: &FileIndex, now: SystemTime, quick: Duration) -> bool {
        match self.state {
            FolderState::Stopped => return false,
            FolderState::Ready => {}
            _ => return true,
        }
        let (Some(root), Some(walked)) = (&self.root, self.walked) else {
            return true;
        };
        let has_new_room = index
            .part(&root.path)
            .is_some_and(|part| part.is_cut() && index.room_for(&root.path) > part.len());
        // From the future: the clock was moved back, so the age is unknown.
        let is_old = now
            .duration_since(walked.at)
            .map_or(true, |age| age > FRESH);
        has_new_room || is_old || walked.took.is_some_and(|took| took < quick)
    }
}

/// A folder whose turn to be read comes.
struct Queued {
    chosen: PathBuf,
    device: Option<u64>,
    /// The system may ask the user when it is read for the first time.
    may_ask: bool,
}

/// The walk under way whose result is wanted.
struct Current {
    number: u64,
    chosen: PathBuf,
    control: WalkControl,
}

struct Looking {
    started: Instant,
    answer: Option<(Look, Option<u64>)>,
}

#[derive(Default)]
struct Inner {
    /// The feature is on.
    running: bool,
    /// Raised by every start, stop and change of the folders: a plan made before is void.
    version: u64,
    folders: Vec<Folder>,
    index: Arc<FileIndex>,
    /// The folders are to be looked at.
    asked: bool,
    queue: VecDeque<Queued>,
    /// Taken away by whoever cancels the walk, so its result changes nothing.
    current: Option<Current>,
    last_walk: u64,
    /// The worker thread exists.
    working: bool,
    /// By chosen path; those without an answer stay here over a stop.
    looks: HashMap<PathBuf, Looking>,
    /// The walks whose threads may still run, by `Root::path`; they stay here over a stop.
    walks: HashMap<PathBuf, WalkControl>,
}

impl Inner {
    fn folder(&mut self, chosen: &Path) -> Option<&mut Folder> {
        self.folders
            .iter_mut()
            .find(|folder| folder.chosen == chosen)
    }

    /// Removes the parts that no folder owns.
    fn drop_parts(&mut self) {
        let owned: HashSet<&Path> = self
            .folders
            .iter()
            .filter_map(|folder| Some(folder.root.as_ref()?.path.as_path()))
            .collect();
        let index = &self.index;
        if index
            .parts()
            .iter()
            .any(|part| !owned.contains(part.root()))
        {
            self.index = Arc::new(index.retain(|root| owned.contains(root)));
        }
    }

    fn cancel_current(&mut self) {
        if let Some(current) = self.current.take() {
            current.control.cancel();
        }
    }
}

/// A walk for the worker to wait for.
struct Reading {
    walk: Walk,
    number: u64,
    version: u64,
    root: Root,
    queued: Queued,
    is_first: bool,
}

/// The files of the chosen folders. Every public method may be called on any thread and returns
/// at once.
///
/// One worker thread looks at the folders and reads them; it exists only while there is something
/// to do. Nothing touches the disk before [`Files::set_folders`].
pub struct Files {
    disk: Box<dyn Disk>,
    inner: Mutex<Inner>,
    /// Goes with `inner`: a look was answered or the folders changed.
    changed: Condvar,
    on_change: Mutex<Option<OnChange>>,
    /// How long a look and a walk may give no sign of life.
    silence: Duration,
    quick: Duration,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Files {
    pub fn new(disk: Box<dyn Disk>) -> Self {
        Self {
            disk,
            inner: Mutex::default(),
            changed: Condvar::new(),
            on_change: Mutex::default(),
            silence: SILENCE,
            quick: QUICK,
        }
    }

    /// The known files; cheap (a shared pointer). It does not change: a new one is another `Arc`.
    pub fn index(&self) -> Arc<FileIndex> {
        lock(&self.inner).index.clone()
    }

    /// One for each chosen folder, in the given order; none while the search for files is off.
    pub fn folders(&self) -> Vec<FolderStatus> {
        let inner = lock(&self.inner);
        let status = |folder: &Folder| {
            let part = folder.part(&inner.index);
            let current = inner.current.as_ref().filter(|current| {
                folder.state == FolderState::Reading && current.chosen == folder.chosen
            });
            FolderStatus {
                chosen: folder.chosen.clone(),
                state: folder.state.clone(),
                entries: match current {
                    Some(current) => current.control.entries(),
                    None => part.map_or(0, |part| part.len()),
                },
                cut: part.is_some_and(|part| part.is_cut()),
            }
        };
        inner.folders.iter().map(status).collect()
    }

    /// Sets the one callback that runs when [`Files::index`] or [`Files::folders`] changed, on the
    /// worker thread or on that of the caller who changed it. While a folder shows as `Reading`,
    /// at most four times a second for its count.
    pub fn on_change(&self, callback: impl Fn() + Send + Sync + 'static) {
        *lock(&self.on_change) = Some(Arc::new(callback));
    }

    /// The chosen folders, and whether files are searched at all. Reads the new ones, so macOS
    /// may ask the user for access. The files of a folder that is gone from the list are
    /// forgotten at once; when off, all are and nothing is read. A path given twice counts once.
    /// Does nothing when nothing changed or the feature is off: call it after each start.
    pub fn set_folders(self: &Arc<Self>, on: bool, folders: Vec<PathBuf>) {
        let mut chosen: Vec<PathBuf> = Vec::new();
        for folder in folders.into_iter().filter(|_| on) {
            if !chosen.contains(&folder) {
                chosen.push(folder);
            }
        }
        {
            let mut inner = lock(&self.inner);
            if !inner.running || inner.folders.iter().map(|old| &old.chosen).eq(&chosen) {
                return;
            }
            inner.version += 1;
            inner.queue.clear();
            let mut old = std::mem::take(&mut inner.folders);
            for path in &chosen {
                let known = old.iter().position(|folder| folder.chosen == *path);
                let mut folder =
                    known.map_or_else(|| Folder::new(path.clone()), |place| old.remove(place));
                if let FolderState::SameAs(other) | FolderState::Inside(other) = &folder.state
                    && !chosen.contains(other)
                {
                    folder.state = FolderState::Waiting;
                }
                inner.folders.push(folder);
            }
            inner.drop_parts();
            if (inner.current.as_ref()).is_some_and(|current| !chosen.contains(&current.chosen)) {
                inner.cancel_current();
            }
            inner.asked = !chosen.is_empty();
            self.wake(&mut inner);
        }
        self.notify();
    }

    /// For when the launcher was opened: reads again the folders that are old, quick to read or
    /// failed the last time. One whose reading the user stopped stays as it is.
    pub fn refresh(self: &Arc<Self>) {
        let mut inner = lock(&self.inner);
        inner.asked = !inner.folders.is_empty();
        self.wake(&mut inner);
    }

    /// Reads all folders again, whatever their age. One that is being read is not read twice.
    pub fn refresh_now(self: &Arc<Self>) {
        {
            let mut inner = lock(&self.inner);
            let inner = &mut *inner;
            if inner.folders.is_empty() {
                return;
            }
            let current = inner.current.as_ref().map(|current| &current.chosen);
            for folder in &mut inner.folders {
                folder.state = match &folder.state {
                    state @ (FolderState::SameAs(_) | FolderState::Inside(_)) => state.clone(),
                    _ if current == Some(&folder.chosen) => FolderState::Reading,
                    _ => FolderState::Waiting,
                };
            }
            inner.asked = true;
            self.wake(inner);
        }
        self.notify();
    }

    /// Stops the reading of this chosen folder, if it is `Waiting` or `Reading`. What was found so
    /// far is dropped. With files from an earlier time it is `Ready` again, else `Stopped`, and
    /// then only [`Files::refresh_now`] reads it.
    pub fn stop_reading(&self, chosen: &Path) {
        {
            let mut inner = lock(&self.inner);
            let index = inner.index.clone();
            let Some(folder) = inner.folder(chosen) else {
                return;
            };
            if !matches!(folder.state, FolderState::Waiting | FolderState::Reading) {
                return;
            }
            folder.state = match folder.part(&index) {
                Some(_) => FolderState::Ready,
                None => FolderState::Stopped,
            };
            inner.queue.retain(|queued| queued.chosen != chosen);
            if (inner.current.as_ref()).is_some_and(|current| current.chosen == chosen) {
                inner.cancel_current();
            }
        }
        self.notify();
    }

    /// Allows [`Files::set_folders`]. Touches no disk.
    pub(crate) fn start(&self) {
        let mut inner = lock(&self.inner);
        inner.running = true;
        inner.version += 1;
    }

    /// Forgets the folders and the files without waiting for a look or a walk under way: what
    /// they still do changes nothing here.
    pub(crate) fn stop(&self) {
        {
            let mut inner = lock(&self.inner);
            inner.running = false;
            inner.version += 1;
            inner.folders.clear();
            inner.drop_parts();
            inner.asked = false;
            inner.queue.clear();
            inner.cancel_current();
            self.changed.notify_all();
        }
        self.notify();
    }

    fn notify(&self) {
        let on_change = lock(&self.on_change).clone();
        if let Some(on_change) = on_change {
            on_change();
        }
    }

    /// Makes sure that the worker sees what was asked.
    fn wake(self: &Arc<Self>, inner: &mut Inner) {
        self.changed.notify_all();
        if inner.working || !inner.asked {
            return;
        }
        let files = self.clone();
        let worker = thread::Builder::new()
            .name("toolcrab-files".into())
            .spawn(move || files.work());
        inner.working = worker.is_ok();
        if let Err(error) = worker {
            log::error!("no thread to read the chosen folders: {error}");
        }
    }

    fn work(self: &Arc<Self>) {
        // Since when only folders are left whose earlier walk has not ended.
        let mut held_up: Option<Instant> = None;
        loop {
            let mut inner = lock(&self.inner);
            if inner.asked {
                inner.asked = false;
                held_up = None;
                let version = inner.version;
                let folders = inner.folders.iter();
                let chosen = folders.map(|folder| folder.chosen.clone()).collect();
                drop(inner);
                self.look_and_plan(version, chosen);
                continue;
            }
            if inner.queue.is_empty() {
                inner.working = false;
                return;
            }
            if let Some(queued) = next_free(&mut inner) {
                held_up = None;
                let reading = self.begin(&mut inner, queued);
                drop(inner);
                self.notify();
                if let Some(reading) = reading {
                    self.read(reading);
                }
            } else if held_up.get_or_insert_with(Instant::now).elapsed() < self.silence {
                let waited = self.changed.wait_timeout(inner, LOOK_AROUND);
                drop(waited.unwrap_or_else(PoisonError::into_inner));
            } else {
                for queued in std::mem::take(&mut inner.queue) {
                    if let Some(folder) = inner.folder(&queued.chosen) {
                        folder.state = FolderState::NotAnswering;
                    }
                }
                drop(inner);
                self.notify();
            }
        }
    }

    fn look_and_plan(self: &Arc<Self>, version: u64, chosen: Vec<PathBuf>) {
        let Some(answers) = self.look_at(version, &chosen) else {
            return;
        };
        let (looks, devices): (Vec<_>, Vec<_>) = answers.into_iter().unzip();
        let looks: Vec<_> = chosen.into_iter().zip(looks).collect();
        let plan = self.disk.plan(&looks);
        let guarded = self.disk.guarded();
        let now = self.disk.now();
        {
            let mut inner = lock(&self.inner);
            if inner.version != version {
                return;
            }
            self.apply(&mut inner, &looks, &devices, plan, &guarded, now);
        }
        self.notify();
    }

    /// Looks at all these folders at the same time, each on a thread of its own, with the number
    /// of the disk. One that does not answer in time is `NotAnswering`, and until its thread ends
    /// it gets no second one. `None` when `version` is over.
    fn look_at(
        self: &Arc<Self>,
        version: u64,
        chosen: &[PathBuf],
    ) -> Option<Vec<(Look, Option<u64>)>> {
        let mut inner = lock(&self.inner);
        // Answers nobody took are of an earlier time.
        inner.looks.retain(|_, look| look.answer.is_none());
        for path in chosen {
            if inner.looks.contains_key(path) {
                continue;
            }
            let (files, looked_at) = (self.clone(), path.clone());
            let thread = thread::Builder::new()
                .name("file-look".into())
                .spawn(move || files.look(looked_at));
            match thread {
                Ok(_) => {
                    let started = Instant::now();
                    let answer = None;
                    inner
                        .looks
                        .insert(path.clone(), Looking { started, answer });
                }
                Err(error) => log::error!("no thread to look at a chosen folder: {error}"),
            }
        }
        loop {
            if inner.version != version {
                return None;
            }
            let left = chosen
                .iter()
                .filter_map(|path| inner.looks.get(path))
                .filter(|look| look.answer.is_none())
                .map(|look| self.silence.saturating_sub(look.started.elapsed()))
                .max()
                .unwrap_or_default();
            if left.is_zero() {
                break;
            }
            let waited = self.changed.wait_timeout(inner, left);
            inner = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
        let silent = (Look::Unusable(FolderState::NotAnswering), None);
        let answers = chosen.iter().map(|path| {
            let answer = inner.looks.get_mut(path)?.answer.take();
            if answer.is_some() {
                inner.looks.remove(path);
            }
            answer
        });
        Some(
            answers
                .map(|answer| answer.unwrap_or_else(|| silent.clone()))
                .collect(),
        )
    }

    fn look(&self, chosen: PathBuf) {
        walk::forbid_downloads();
        let look = self.disk.look(&chosen);
        let device = match &look {
            Look::Folder { path, .. } => self.disk.device(path),
            Look::Unusable(_) => None,
        };
        if let Some(looking) = lock(&self.inner).looks.get_mut(&chosen) {
            looking.answer = Some((look, device));
        }
        self.changed.notify_all();
    }

    /// Takes over a plan for exactly `inner.folders` and queues what is to be read.
    fn apply(
        &self,
        inner: &mut Inner,
        looks: &[(PathBuf, Look)],
        devices: &[Option<u64>],
        plan: Plan,
        guarded: &[PathBuf],
        now: SystemTime,
    ) {
        let real_of = |chosen: &Path| {
            let (_, look) = looks.iter().find(|(path, _)| path == chosen)?;
            match look {
                Look::Folder { real, .. } => Some(real),
                Look::Unusable(_) => None,
            }
        };
        // Those that keep their part although they cannot be used now.
        let kept: Vec<PathBuf> = inner
            .folders
            .iter()
            .filter(|folder| folder.root.is_some() && real_of(&folder.chosen).is_none())
            .map(|folder| folder.chosen.clone())
            .collect();

        for (folder, state) in inner.folders.iter_mut().zip(plan.states) {
            let Some(real) = real_of(&folder.chosen) else {
                // Now read under another chosen path: its files would be there twice.
                if (plan.roots.iter()).any(|root| real_of(&root.chosen) == Some(&folder.real)) {
                    folder.root = None;
                }
                folder.state = state;
                continue;
            };
            let root = plan.roots.iter().find(|root| root.chosen == folder.chosen);
            let Some(root) = root else {
                *folder = Folder {
                    state,
                    ..Folder::new(std::mem::take(&mut folder.chosen))
                };
                continue;
            };
            // Its files are still in the part of the outer folder.
            if matches!(&folder.state, FolderState::Inside(outer) if kept.contains(outer)) {
                continue;
            }
            folder.real.clone_from(real);
            if folder.root.as_ref() != Some(root) {
                folder.root = Some(root.clone());
                folder.walked = None;
            }
        }
        inner.drop_parts();

        inner.queue.clear();
        inner.walks.retain(|_, walk| !walk.has_ended());
        for root in plan.roots {
            let place =
                (inner.folders.iter()).position(|folder| folder.root.as_ref() == Some(&root));
            let Some(place) = place else { continue };
            let folder = &mut inner.folders[place];
            let is_silent =
                folder.state == FolderState::NotAnswering && inner.walks.contains_key(&root.path);
            if is_silent || !folder.is_due(&inner.index, now, self.quick) {
                continue;
            }
            if folder.state != FolderState::Ready {
                folder.state = FolderState::Waiting;
            }
            let may_ask = guarded.iter().any(|guarded| {
                [&root.path, &folder.real]
                    .iter()
                    .any(|path| path.starts_with(guarded) || guarded.starts_with(path))
            });
            inner.queue.push_back(Queued {
                chosen: root.chosen,
                device: devices[place],
                may_ask,
            });
        }
    }

    fn begin(&self, inner: &mut Inner, queued: Queued) -> Option<Reading> {
        let index = inner.index.clone();
        let folder = inner.folder(&queued.chosen)?;
        let root = folder.root.clone()?;
        let is_first = folder.walked.is_none();
        let walk = match self.disk.walk(&root, index.room_for(&root.path)) {
            Ok(walk) => walk,
            Err(error) => {
                log::error!("no thread to read a chosen folder: {error}");
                folder.state = FolderState::NotAnswering;
                return None;
            }
        };
        if folder.state == FolderState::Waiting {
            folder.state = FolderState::Reading;
        }
        inner.last_walk += 1;
        inner.current = Some(Current {
            number: inner.last_walk,
            chosen: queued.chosen.clone(),
            control: walk.control(),
        });
        Some(Reading {
            walk,
            number: inner.last_walk,
            version: inner.version,
            root,
            queued,
            is_first,
        })
    }

    /// Waits for the walk and takes its result over.
    fn read(self: &Arc<Self>, reading: Reading) {
        let Reading {
            walk,
            number,
            version,
            root,
            queued,
            is_first,
        } = reading;
        // The dialog can come for a folder deep below the root, after many signs of life.
        let (first_sign, silence) = match is_first && queued.may_ask {
            true => (None, Duration::MAX),
            false => (Some(self.silence), self.silence),
        };
        let control = walk.control();
        let (mut told, mut told_at) = (0, Instant::now());
        let outcome = walk.wait_with(first_sign, silence, || {
            if told_at.elapsed() < PROGRESS || control.entries() == told {
                return;
            }
            (told, told_at) = (control.entries(), Instant::now());
            let shows = (lock(&self.inner).folders.iter()).any(|folder| {
                folder.chosen == queued.chosen && folder.state == FolderState::Reading
            });
            if shows {
                self.notify();
            }
        });
        let outcome = self.without_false_empty(outcome, version, &root, &queued);
        let now = self.disk.now();
        {
            let mut inner = lock(&self.inner);
            inner.walks.insert(root.path, control);
            let is_wanted = |current: &Current| current.number == number;
            if !inner.current.as_ref().is_some_and(is_wanted) {
                return;
            }
            inner.current = None;
            let index = inner.index.clone();
            let Some(folder) = inner.folder(&queued.chosen) else {
                return;
            };
            match outcome {
                Outcome::Done {
                    files,
                    unreadable,
                    took,
                } => {
                    log::debug!(
                        "read a chosen folder: {} entries, {unreadable} unreadable, {} ms",
                        files.len(),
                        took.as_millis()
                    );
                    folder.state = FolderState::Ready;
                    folder.device = queued.device;
                    folder.walked = Some(Walked {
                        at: now,
                        took: (!is_first).then_some(took),
                    });
                    inner.index = Arc::new(index.with_part(Arc::new(files)));
                }
                Outcome::Failed(state) => {
                    // `state` is one of a walk, and those hold no path.
                    log::warn!("a chosen folder could not be read: {state:?}");
                    folder.state = state;
                }
                // Whoever cancels takes `current` away.
                Outcome::Cancelled => {}
            }
        }
        self.notify();
    }

    /// `outcome`, but a failure when it is an empty folder in the place of one that had files and
    /// this may be only the look of it: items were unreadable, or the folder is on another disk
    /// now, as the mount point of a disk that is not connected.
    fn without_false_empty(
        self: &Arc<Self>,
        outcome: Outcome,
        version: u64,
        root: &Root,
        queued: &Queued,
    ) -> Outcome {
        let Outcome::Done {
            files, unreadable, ..
        } = &outcome
        else {
            return outcome;
        };
        let device = {
            let mut inner = lock(&self.inner);
            let had_files = (inner.index.part(&root.path)).is_some_and(|part| !part.is_empty());
            if !files.is_empty() || !had_files {
                return outcome;
            }
            inner
                .folder(&queued.chosen)
                .and_then(|folder| folder.device)
        };
        if *unreadable > 0 {
            return Outcome::Failed(FolderState::NoRights);
        }
        // Again, because the disk may have gone after the look before the walk.
        let answers = self.look_at(version, std::slice::from_ref(&queued.chosen));
        match answers.and_then(|mut answers| answers.pop()) {
            Some((Look::Unusable(state), _)) => Outcome::Failed(state),
            Some((Look::Folder { .. }, now_on))
                if device.is_none() || now_on.is_none() || device == now_on =>
            {
                outcome
            }
            _ => Outcome::Failed(FolderState::NotConnected),
        }
    }
}

/// Takes the first folder from the queue that has no earlier walk still running.
fn next_free(inner: &mut Inner) -> Option<Queued> {
    inner.walks.retain(|_, walk| !walk.has_ended());
    let place = inner.queue.iter().position(|queued| {
        let mut folders = inner.folders.iter();
        let folder = folders.find(|folder| folder.chosen == queued.chosen);
        let root = folder.and_then(|folder| folder.root.as_ref());
        !root.is_some_and(|root| inner.walks.contains_key(&root.path))
    })?;
    inner.queue.remove(place)
}

#[cfg(test)]
pub(crate) mod tests;
