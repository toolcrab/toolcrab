//! Keeps the index of the chosen folders fresh: looks at them, reads them one after another and
//! publishes a new [`FileIndex`] after each. No log line holds a name or a path.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use super::asking::{self, FirstListings};
use super::roots::{self, FolderState, Look, Plan, Root};
use super::walk::{self, BeforeListing, Outcome, SILENCE, Walk, WalkControl};
use super::{FileIndex, MAX_ENTRIES, RootFiles};

/// [`Files::refresh`] reads a folder again when the last time was longer ago than this.
pub const FRESH: Duration = Duration::from_secs(5 * 60);

/// [`Files::refresh`] always reads a folder again that took less than this.
pub const QUICK: Duration = Duration::from_millis(300);

/// [`Files::look_again`] reads a folder again when the last time was longer ago than this.
pub const JUST_READ: Duration = Duration::from_secs(10);

/// The least time between two signals about the progress of one reading.
const PROGRESS: Duration = Duration::from_millis(250);

/// How often the worker looks whether an earlier walk of the next folder has ended.
const LOOK_AROUND: Duration = Duration::from_millis(20);

/// The clock and the disk. Only threads of [`Files`] call what may block.
pub trait Disk: Send + Sync {
    fn now(&self) -> SystemTime;
    /// [`roots::look`]; may block for ever.
    fn look(&self, chosen: &Path) -> Look;
    /// [`roots::plan`] with the user's home folder; may block for ever.
    fn plan(&self, chosen: &[(PathBuf, Look)]) -> Plan;
    /// Whether `file` is not there while the folder `root` is, on the disk `device`
    /// ([`roots::device`]); may block for ever. False when the disk does not tell.
    fn is_gone(&self, file: &Path, root: &Path, device: Option<u64>) -> bool;
    /// The folders for which the system asks the user before it lets the app read them. Reads
    /// nothing.
    fn guarded(&self) -> Vec<PathBuf>;
    /// Whether the privacy rules of the system still refuse the listing of `folder`; may block for
    /// ever. Only for a folder that a walk was refused: macOS has the user's answer for it and
    /// shows no dialog.
    fn is_refused(&self, folder: &Path) -> bool;
    /// [`Disk::is_refused`], or by the rights of the folder; under the same conditions.
    fn is_closed(&self, folder: &Path) -> bool {
        let is_without_rights = |error| FolderState::of_error(&error) == FolderState::NoRights;
        self.is_refused(folder) || std::fs::read_dir(folder).is_err_and(is_without_rights)
    }
    /// Lists the guarded `folder` for the first time, or one inside it. On macOS this is the call
    /// that shows the dialog, and it returns once the user answered.
    fn list_guarded(&self, folder: &Path) {
        let _ = std::fs::read_dir(folder).map(|mut list| list.next());
    }
    /// [`Walk::start`] with [`Disk::guarded`]; must not block.
    fn walk(&self, root: &Root, room: usize, before_listing: BeforeListing) -> io::Result<Walk>;
}

pub struct RealDisk;

impl Disk for RealDisk {
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }

    fn look(&self, chosen: &Path) -> Look {
        roots::look(chosen)
    }

    fn plan(&self, chosen: &[(PathBuf, Look)]) -> Plan {
        roots::plan(chosen, std::env::home_dir().as_deref())
    }

    fn is_gone(&self, file: &Path, root: &Path, device: Option<u64>) -> bool {
        // The item itself: a link whose target is away is there.
        std::fs::symlink_metadata(file).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
            && std::fs::metadata(root)
                .is_ok_and(|root| root.is_dir() && roots::device(&root) == device)
    }

    fn guarded(&self) -> Vec<PathBuf> {
        if !cfg!(target_os = "macos") {
            return Vec::new();
        }
        let folders = toolcrab_platform::user_folders();
        folders.all().into_iter().map(Path::to_path_buf).collect()
    }

    fn is_refused(&self, folder: &Path) -> bool {
        std::fs::read_dir(folder)
            .and_then(|mut list| list.next().transpose())
            .is_err_and(|error| FolderState::of_error(&error) == FolderState::PrivacyRefused)
    }

    fn walk(&self, root: &Root, room: usize, before_listing: BeforeListing) -> io::Result<Walk> {
        Walk::start(root, room, self.guarded(), before_listing)
    }
}

/// What the user is told about one chosen folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderStatus {
    pub chosen: PathBuf,
    /// `Waiting` and `Reading` only for a reading the user waits for: the first one, also when the
    /// path leads elsewhere now or other rules apply, one after a failure, one of
    /// [`Files::refresh_now`]. A refresh of a `Ready` folder does not show.
    pub state: FolderState,
    /// While `Reading` the entries found so far, else those in the index. A folder that failed
    /// can still have entries, from the last time it was read. 0 for `SameAs` and `Inside`.
    pub entries: usize,
    /// Files are missing because all folders together have more than `MAX_ENTRIES`.
    pub cut: bool,
    /// Another number each time the folder is chosen anew, without the files of an earlier time.
    pub added: u64,
    /// The index holds what a reading of it found, which may be nothing.
    pub is_in_index: bool,
    /// `Waiting` or `Reading` again after the system refused its listing, and no look has found
    /// since that it can be listed.
    pub is_still_refused: bool,
    /// The guarded folders below this one that the privacy rules of the system did not let the
    /// last ended reading list, spelled as the files of the index are. A reading that fails keeps
    /// them, as it keeps the files. Empty for a folder that is itself `PrivacyRefused`, `SameAs`
    /// or `Inside`, and always on Linux and Windows.
    pub refused: Vec<PathBuf>,
}

type OnChange = Arc<dyn Fn() + Send + Sync>;
type OnPlaces = Box<dyn Fn(Vec<PathBuf>) + Send + Sync>;
type OnRemoved = Box<dyn Fn(Vec<PathBuf>, Vec<PathBuf>) + Send + Sync>;

/// One chosen folder.
struct Folder {
    chosen: PathBuf,
    /// [`FolderStatus::added`].
    added: u64,
    state: FolderState,
    /// The user stopped its first reading and did not ask for another, whatever `state` shows.
    is_stopped: bool,
    /// The user stopped a reading of it after the last [`Files::look_again`], which reads it no
    /// more.
    is_held_back: bool,
    /// The last look or reading was refused, and no look has found since that it can be listed.
    is_refused: bool,
    /// What is walked for it, and whose part of the index it owns. It stays while the folder
    /// cannot be used, and while it is `SameAs` or `Inside` one that has no part yet.
    root: Option<Root>,
    /// `Look::Folder::real` of `root`.
    real: PathBuf,
    /// The last walk of `root` that was read to its end; one that fails or is cancelled leaves it.
    walked: Option<Walked>,
    /// The disk its part was read from.
    device: Option<u64>,
}

struct Walked {
    at: SystemTime,
    /// With the time of a privacy dialog, which can only make a quick folder count as slow.
    took: Duration,
    /// [`FolderStatus::refused`].
    refused: Vec<PathBuf>,
    /// A look found that one of `refused` can be read now.
    has_grant: bool,
}

impl Folder {
    fn new(chosen: PathBuf, added: u64) -> Self {
        Self {
            chosen,
            added,
            state: FolderState::Waiting,
            is_stopped: false,
            is_held_back: false,
            is_refused: false,
            root: None,
            real: PathBuf::new(),
            walked: None,
            device: None,
        }
    }

    fn part<'a>(&self, index: &'a FileIndex) -> Option<&'a Arc<RootFiles>> {
        index.part(&self.root.as_ref()?.path)
    }

    /// The chosen folder it is read together with.
    fn read_with(&self) -> Option<&PathBuf> {
        match &self.state {
            FolderState::SameAs(other) | FolderState::Inside(other) => Some(other),
            _ => None,
        }
    }

    /// Its state when it is to be read by itself and nothing went wrong yet.
    fn state_alone(&self, index: &FileIndex) -> FolderState {
        if self.part(index).is_some() {
            FolderState::Ready
        } else if self.is_stopped {
            FolderState::Stopped
        } else {
            FolderState::Waiting
        }
    }

    /// Gives its part up.
    fn forget_files(&mut self) {
        self.root = None;
        self.real = PathBuf::new();
        self.walked = None;
        self.device = None;
    }

    /// Whether to read it now that it can be used. One that is `Ready` is when it was read longer
    /// than `fresh` ago or that took less than `quick`.
    fn is_due(
        &self,
        index: &FileIndex,
        room: usize,
        now: SystemTime,
        fresh: Duration,
        quick: Duration,
    ) -> bool {
        match self.state {
            FolderState::Stopped => return false,
            FolderState::Ready => {}
            _ => return true,
        }
        let (Some(root), Some(walked)) = (&self.root, &self.walked) else {
            return true;
        };
        let has_new_room = index
            .part(&root.path)
            .is_some_and(|part| part.is_cut() && room > part.len());
        // From the future: the clock was moved back, so the age is unknown.
        let is_old = now
            .duration_since(walked.at)
            .map_or(true, |age| age > fresh);
        has_new_room || is_old || walked.took < quick || walked.has_grant
    }
}

/// What a look at the folders is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ask {
    /// [`Files::refresh`], and what else is not for `Again` alone.
    Refresh,
    /// [`Files::look_again`]: that a folder is quick to read is no reason to read it.
    Again,
}

/// What a section of the launcher follows, all of one moment.
pub struct Seen {
    /// [`Files::folders`].
    pub folders: Vec<FolderStatus>,
    /// [`Files::index`] for the UI thread, which must not come to hold the last `Arc`: freeing a
    /// large index takes long.
    pub index: Weak<FileIndex>,
    /// Whether what [`Files::look_again`] asked for has not ended.
    pub is_looking_again: bool,
}

/// A folder whose turn to be read comes.
struct Queued {
    chosen: PathBuf,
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
    answer: Option<Look>,
}

struct Planning {
    started: Instant,
    thread: JoinHandle<()>,
    answer: Option<Plan>,
}

impl Planning {
    fn is_under_way(&self) -> bool {
        self.answer.is_none() && !self.thread.is_finished()
    }
}

#[derive(Default)]
struct Inner {
    /// The feature is on.
    running: bool,
    /// What [`Files::set_folders`] was given last, also while the feature is off. The list stays
    /// over [`Files::set_folders_unknown`].
    wanted: (bool, Vec<PathBuf>),
    /// Gone from `wanted`, but [`Files::with_on_removed`] was not told yet: the feature is off.
    removed: Vec<PathBuf>,
    /// `Look::Folder::path` of the last look that found the folder, by chosen path. It stays while
    /// the folder is in `wanted` or `removed`, also when the search is off.
    places: HashMap<PathBuf, PathBuf>,
    /// Raised by every start, stop and change of the folders: a plan made before is void.
    version: u64,
    folders: Vec<Folder>,
    index: Arc<FileIndex>,
    /// The folders are to be looked at.
    asked: Option<Ask>,
    /// From [`Files::look_again`] until the worker has nothing left to do; never without a worker.
    is_looking_again: bool,
    queue: VecDeque<Queued>,
    /// Taken away by whoever cancels the walk, so its result changes nothing.
    current: Option<Current>,
    last_walk: u64,
    /// The worker thread exists.
    working: bool,
    /// By chosen path; those without an answer stay here over a stop.
    looks: HashMap<PathBuf, Looking>,
    /// The last plan asked for; one without an answer stays here over a stop.
    planning: Option<Planning>,
    /// The walks whose threads may still run, by `Root::path`; they stay here over a stop.
    walks: HashMap<PathBuf, WalkControl>,
}

impl Inner {
    fn folder(&mut self, chosen: &Path) -> Option<&mut Folder> {
        self.folders
            .iter_mut()
            .find(|folder| folder.chosen == chosen)
    }

    /// Compares with the list given before and not with `folders`, which is empty also when the
    /// search or the feature is off.
    fn replace_wanted(&mut self, folders: Vec<PathBuf>) {
        let before = std::mem::replace(&mut self.wanted.1, folders);
        self.removed.extend(before);
        let wanted = &self.wanted.1;
        self.removed.retain(|folder| !wanted.contains(folder));
    }

    /// `folders`, and the known places of those that have another one. No relative path: files are
    /// never listed under one, and the empty path would stand for every file.
    fn with_places(&self, folders: &[PathBuf]) -> Vec<PathBuf> {
        let mut paths = folders.to_vec();
        for place in folders.iter().filter_map(|folder| self.places.get(folder)) {
            if !paths.contains(place) {
                paths.push(place.clone());
            }
        }
        paths.retain(|path| path.is_absolute());
        paths
    }

    /// Removes the parts that no folder owns, and those of folders whose files are in the part of
    /// another one now.
    fn drop_parts(&mut self) {
        let with_part: Vec<PathBuf> = (self.folders.iter())
            .filter(|folder| folder.part(&self.index).is_some())
            .map(|folder| folder.chosen.clone())
            .collect();
        for folder in &mut self.folders {
            if (folder.read_with()).is_some_and(|other| with_part.contains(other)) {
                folder.forget_files();
            }
        }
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
    root: Root,
    queued: Queued,
    is_first: bool,
}

/// Lives as long as the worker thread. When that panics, as in the callback of
/// [`Files::on_change`], another one can take its place.
struct Worker(Arc<Files>);

impl Drop for Worker {
    fn drop(&mut self) {
        if !thread::panicking() {
            return;
        }
        let mut inner = lock(&self.0.inner);
        inner.working = false;
        if let Some(current) = inner.current.take() {
            current.control.cancel();
            // Not read again at once: a callback that always panics would never let it end.
            if let Some(folder) = inner.folder(&current.chosen)
                && folder.state == FolderState::Reading
            {
                folder.state = FolderState::NotAnswering;
            }
        }
        let was_looking_again = inner.is_looking_again;
        self.0.wake(&mut inner);
        let has_looked = was_looking_again && !inner.is_looking_again;
        drop(inner);
        if has_looked {
            // The callback may panic again, and a panic that leaves `drop` now ends the app.
            let _ = panic::catch_unwind(AssertUnwindSafe(|| self.0.notify()));
        }
    }
}

/// The files of the chosen folders. Every public method may be called on any thread and returns
/// at once.
///
/// One worker thread looks at the folders and reads them; it exists only while there is something
/// to do. Nothing touches the disk before [`Files::set_folders`].
pub struct Files {
    disk: Box<dyn Disk>,
    /// Outside `inner`: it stays over a stop, as the system's question does.
    first_listings: FirstListings,
    inner: Mutex<Inner>,
    /// Goes with `inner`: a look or a plan was answered or the folders changed.
    changed: Condvar,
    on_change: Mutex<Option<OnChange>>,
    /// [`Files::with_on_places`].
    on_places: Option<OnPlaces>,
    /// [`Files::with_on_removed`].
    on_removed: Option<OnRemoved>,
    /// How long a look, a plan and a walk may give no sign of life.
    silence: Duration,
    quick: Duration,
    /// [`PROGRESS`].
    progress: Duration,
    /// The most entries of all folders together.
    cap: usize,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Files {
    pub fn new(disk: Box<dyn Disk>) -> Self {
        Self {
            disk,
            first_listings: FirstListings::default(),
            inner: Mutex::default(),
            changed: Condvar::new(),
            on_change: Mutex::default(),
            on_places: None,
            on_removed: None,
            silence: SILENCE,
            quick: QUICK,
            progress: PROGRESS,
            cap: MAX_ENTRIES,
        }
    }

    /// With a hook that gets the path under which the files of each chosen folder are listed, for a
    /// link its target: after each plan in which every folder could be looked at, and at once
    /// when no folder is chosen while the search is on. Not while one of them has an unknown place,
    /// as on a disk that is not connected. Runs under the lock of this service: it must return at
    /// once and call nothing of it.
    pub(crate) fn with_on_places(
        mut self,
        hook: impl Fn(Vec<PathBuf>) + Send + Sync + 'static,
    ) -> Self {
        self.on_places = Some(Box::new(hook));
        self
    }

    /// With a hook that gets the folders gone from the list of [`Files::set_folders`], and those
    /// still in it: at once, whatever the state of the others and also when the search is off, or
    /// at the next start when the feature is off. Each folder comes as it was chosen, and also as
    /// the path under which its files are listed, for a link its target, when a look has found it
    /// since the app started.
    ///
    /// Without that look a removed link does not name its target, so the files there stay until
    /// the hook of [`Files::with_on_places`] runs next; and a link still in the list does not protect
    /// its target from the removal of a folder around it. Runs under the lock of this service, as
    /// that one does.
    pub(crate) fn with_on_removed(
        mut self,
        hook: impl Fn(Vec<PathBuf>, Vec<PathBuf>) + Send + Sync + 'static,
    ) -> Self {
        self.on_removed = Some(Box::new(hook));
        self
    }

    /// The known files; cheap (a shared pointer). It does not change: a new one is another `Arc`.
    pub fn index(&self) -> Arc<FileIndex> {
        lock(&self.inner).index.clone()
    }

    /// The part of the index that holds the files at and under `path`, weak as in
    /// [`Seen::index`]; one without a part when no folder that was read is around it.
    pub(crate) fn part_around(&self, path: &Path) -> Weak<RootFiles> {
        let inner = lock(&self.inner);
        // A chosen folder inside another one has a part of its own only when the walk of the
        // outer one does not enter it.
        let parts = inner.index.parts().iter();
        let part = parts
            .filter(|part| path.starts_with(part.root()))
            .max_by_key(|part| part.root().components().count());
        part.map(Arc::downgrade).unwrap_or_default()
    }

    /// One for each chosen folder, in the given order; none while the search for files is off.
    pub fn folders(&self) -> Vec<FolderStatus> {
        Self::statuses(&lock(&self.inner))
    }

    /// The folders, the index and whether a second look runs, taken under one lock.
    pub fn seen(&self) -> Seen {
        let inner = lock(&self.inner);
        Seen {
            folders: Self::statuses(&inner),
            index: Arc::downgrade(&inner.index),
            is_looking_again: inner.is_looking_again,
        }
    }

    fn statuses(inner: &Inner) -> Vec<FolderStatus> {
        let status = |folder: &Folder| {
            let part = match folder.read_with() {
                Some(_) => None,
                None => folder.part(&inner.index),
            };
            let current = inner.current.as_ref().filter(|current| {
                folder.state == FolderState::Reading && current.chosen == folder.chosen
            });
            let is_told_elsewhere =
                folder.state == FolderState::PrivacyRefused || folder.read_with().is_some();
            let walked = folder.walked.as_ref().filter(|_| !is_told_elsewhere);
            FolderStatus {
                chosen: folder.chosen.clone(),
                state: folder.state.clone(),
                entries: match current {
                    Some(current) => current.control.entries(),
                    None => part.map_or(0, |part| part.len()),
                },
                cut: part.is_some_and(|part| part.is_cut()),
                added: folder.added,
                is_in_index: part.is_some(),
                is_still_refused: folder.is_refused
                    && matches!(folder.state, FolderState::Waiting | FolderState::Reading),
                refused: walked.map_or_else(Vec::new, |walked| walked.refused.clone()),
            }
        };
        inner.folders.iter().map(status).collect()
    }

    /// Whether `file`, which was not found, is known to be deleted: each chosen folder that holds it
    /// is there and on the same disk as at its last reading. False when that is not known, as for
    /// a disk that is not connected. Unlike the other methods it waits for the disk, up to the
    /// time after which a folder counts as not answering.
    pub(crate) fn is_deleted(self: &Arc<Self>, file: &Path) -> bool {
        let holders: Option<Vec<_>> = (lock(&self.inner).folders.iter())
            // The files of one read with another are in the part of the other.
            .filter(|folder| folder.read_with().is_none())
            .filter(|folder| {
                let root = folder.root.as_ref().map(|root| &root.path);
                file.starts_with(&folder.chosen) || root.is_some_and(|root| file.starts_with(root))
            })
            .map(|folder| {
                folder.walked.as_ref()?;
                Some((folder.root.as_ref()?.path.clone(), folder.device))
            })
            .collect();
        let Some(holders) = holders.filter(|holders| !holders.is_empty()) else {
            return false;
        };
        let (files, file) = (self.clone(), file.to_path_buf());
        let (answer, answered) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("file-gone".into())
            .spawn(move || {
                walk::forbid_downloads();
                let is_gone =
                    (holders.iter()).all(|(root, device)| files.disk.is_gone(&file, root, *device));
                let _ = answer.send(is_gone);
            });
        if let Err(error) = thread {
            log::error!("no thread to look for a file: {error}");
        }
        answered.recv_timeout(self.silence).unwrap_or(false)
    }

    /// Sets the one callback that runs when a part of [`Files::seen`] changed, on the worker thread or
    /// on that of the caller who changed it. While a folder shows as `Reading`, at most four times a
    /// second for its count.
    pub fn on_change(&self, callback: impl Fn() + Send + Sync + 'static) {
        *lock(&self.on_change) = Some(Arc::new(callback));
    }

    /// [`Disk::guarded`].
    pub fn guarded(&self) -> Vec<PathBuf> {
        self.disk.guarded()
    }

    /// Whether the system may be asking the user about a guarded folder now: its first listing in
    /// this run is under way, and not for longer than a question may take. Cheap; true from before
    /// the question shows.
    pub fn may_be_asking(&self) -> bool {
        self.first_listings.is_under_way(Instant::now())
    }

    /// Whether [`Files::may_be_asking`] became false last without an answer: the first listing
    /// took longer than a question may. Cheap.
    pub fn question_ended_by_age(&self) -> bool {
        self.first_listings.ended_by_age(Instant::now())
    }

    /// For a walk that is about to list `folder`: when it is guarded and was not listed in this
    /// run, lists it here, where [`Files::may_be_asking`] sees it.
    fn list_first(&self, folder: &Path) {
        if let Some(guarded) = asking::guard_of(folder, &self.disk.guarded()) {
            self.first_listings
                .first(guarded, || self.disk.list_guarded(folder));
        }
    }

    /// The chosen folders, and whether files are searched at all. Reads the new ones, so macOS
    /// may ask the user for access. The files of a folder that is gone from the list are
    /// forgotten at once; when off, all are and nothing is read. A path given twice counts once.
    /// While the feature is off they are only kept: each start reads the last ones given.
    pub fn set_folders(self: &Arc<Self>, on: bool, folders: Vec<PathBuf>) {
        self.change(on, Some(folders));
    }

    /// For when the list of the folders cannot be read: the search is off, but no folder counts as
    /// removed. The next list is compared with the last known one.
    pub(crate) fn set_folders_unknown(self: &Arc<Self>) {
        self.change(false, None);
    }

    /// [`Files::set_folders`]; without `folders` the last ones stay.
    fn change(self: &Arc<Self>, on: bool, folders: Option<Vec<PathBuf>>) {
        let mut chosen: Vec<PathBuf> = Vec::new();
        {
            let mut inner = lock(&self.inner);
            inner.wanted.0 = on;
            if let Some(folders) = folders {
                inner.replace_wanted(folders);
            }
            if !inner.running {
                return;
            }
            self.tell_removed(&mut inner);
            for folder in inner.wanted.1.iter().filter(|_| on) {
                if !chosen.contains(folder) {
                    chosen.push(folder.clone());
                }
            }
            if on && chosen.is_empty() {
                self.tell_places(Vec::new());
            }
            if inner.folders.iter().map(|old| &old.chosen).eq(&chosen) {
                return;
            }
            inner.version += 1;
            inner.queue.clear();
            let version = inner.version;
            let index = inner.index.clone();
            let mut old = std::mem::take(&mut inner.folders);
            for path in &chosen {
                let known = old.iter().position(|folder| folder.chosen == *path);
                let mut folder = known.map_or_else(
                    || Folder::new(path.clone(), version),
                    |place| old.remove(place),
                );
                if (folder.read_with()).is_some_and(|other| !chosen.contains(other)) {
                    folder.state = folder.state_alone(&index);
                }
                inner.folders.push(folder);
            }
            inner.drop_parts();
            if (inner.current.as_ref()).is_some_and(|current| !chosen.contains(&current.chosen)) {
                inner.cancel_current();
            }
            inner.asked = (!chosen.is_empty()).then_some(Ask::Refresh);
            self.wake(&mut inner);
        }
        self.notify();
    }

    /// For when the launcher was opened: reads again the folders that are old, quick to read or
    /// failed the last time, and those with a folder below that the user has allowed since. One
    /// whose reading the user stopped stays as it is.
    pub fn refresh(self: &Arc<Self>) {
        let mut inner = lock(&self.inner);
        inner.asked = (!inner.folders.is_empty()).then_some(Ask::Refresh);
        self.wake(&mut inner);
    }

    /// For when a search found nothing: as [`Files::refresh`], but a `Ready` folder is read when its
    /// last reading is older than [`JUST_READ`], whatever that took. False when there is nothing to
    /// look at; else [`Seen::is_looking_again`] holds until all is read, also when nothing was due.
    pub fn look_again(self: &Arc<Self>) -> bool {
        let mut inner = lock(&self.inner);
        if inner.folders.is_empty() {
            return false;
        }
        for folder in &mut inner.folders {
            folder.is_held_back = false;
        }
        inner.asked.get_or_insert(Ask::Again);
        inner.is_looking_again = true;
        self.wake(&mut inner);
        inner.is_looking_again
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
                folder.is_stopped = false;
                folder.state = match &folder.state {
                    state @ (FolderState::SameAs(_) | FolderState::Inside(_)) => state.clone(),
                    _ if current == Some(&folder.chosen) => FolderState::Reading,
                    _ => FolderState::Waiting,
                };
            }
            inner.asked = Some(Ask::Refresh);
            self.wake(inner);
        }
        self.notify();
    }

    /// Stops the reading of this chosen folder, if it is `Waiting` or `Reading`. What was found so
    /// far is dropped. With files from an earlier time it is `Ready` again, else `Stopped`, and
    /// then only [`Files::refresh_now`] reads it. A [`Files::look_again`] from before does not read
    /// it either.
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
            folder.is_stopped = folder.part(&index).is_none();
            folder.is_held_back = true;
            folder.state = folder.state_alone(&index);
            inner.queue.retain(|queued| queued.chosen != chosen);
            if (inner.current.as_ref()).is_some_and(|current| current.chosen == chosen) {
                inner.cancel_current();
            }
        }
        self.notify();
    }

    /// Reads the folders last given to [`Files::set_folders`], if any.
    pub fn start(self: &Arc<Self>) {
        let on = {
            let mut inner = lock(&self.inner);
            inner.running = true;
            inner.version += 1;
            inner.wanted.0
        };
        self.change(on, None);
    }

    /// Forgets the files and, until the next start, the folders, without waiting for a look or a
    /// walk under way: what they still do changes nothing here.
    pub fn stop(&self) {
        {
            let mut inner = lock(&self.inner);
            inner.running = false;
            inner.version += 1;
            inner.folders.clear();
            inner.drop_parts();
            inner.asked = None;
            inner.is_looking_again = false;
            inner.queue.clear();
            inner.cancel_current();
            self.changed.notify_all();
        }
        self.notify();
    }

    /// [`FileIndex::room_for`] with the limit of this service.
    fn room_for(&self, index: &FileIndex, root: &Path) -> usize {
        let room = index.room_for(root);
        room.saturating_sub(MAX_ENTRIES - self.cap)
    }

    fn notify(&self) {
        let on_change = lock(&self.on_change).clone();
        if let Some(on_change) = on_change {
            on_change();
        }
    }

    fn tell_places(&self, places: Vec<PathBuf>) {
        if let Some(on_places) = &self.on_places {
            on_places(places);
        }
    }

    fn tell_removed(&self, inner: &mut Inner) {
        let removed = std::mem::take(&mut inner.removed);
        if removed.is_empty() {
            return;
        }
        if let Some(on_removed) = &self.on_removed {
            on_removed(
                inner.with_places(&removed),
                inner.with_places(&inner.wanted.1),
            );
        }
        let wanted = &inner.wanted.1;
        inner.places.retain(|chosen, _| wanted.contains(chosen));
    }

    /// Makes sure that the worker sees what was asked.
    fn wake(self: &Arc<Self>, inner: &mut Inner) {
        self.changed.notify_all();
        if inner.working {
            return;
        }
        if inner.asked.is_none() && inner.queue.is_empty() {
            inner.is_looking_again = false;
            return;
        }
        let files = self.clone();
        let worker = thread::Builder::new()
            .name("toolcrab-files".into())
            .spawn(move || files.work());
        inner.working = worker.is_ok();
        if let Err(error) = worker {
            inner.is_looking_again = false;
            log::error!("no thread to read the chosen folders: {error}");
        }
    }

    fn work(self: &Arc<Self>) {
        let _worker = Worker(self.clone());
        // Since when only folders are left whose earlier walk has not ended.
        let mut held_up: Option<Instant> = None;
        loop {
            let mut inner = lock(&self.inner);
            if let Some(ask) = inner.asked.take() {
                held_up = None;
                let version = inner.version;
                let folders = inner.folders.iter();
                let chosen = folders.map(|folder| folder.chosen.clone()).collect();
                drop(inner);
                self.look_and_plan(version, chosen, ask);
                continue;
            }
            if inner.queue.is_empty() {
                if std::mem::take(&mut inner.is_looking_again) {
                    drop(inner);
                    self.notify();
                    continue;
                }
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

    fn look_and_plan(self: &Arc<Self>, version: u64, chosen: Vec<PathBuf>, ask: Ask) {
        let Some(looks) = self.look_at(version, &chosen) else {
            return;
        };
        let looks: Arc<[_]> = chosen.into_iter().zip(looks).collect();
        let plan = self.plan(version, &looks);
        let guarded = self.disk.guarded();
        let now = self.disk.now();
        {
            let mut inner = lock(&self.inner);
            if inner.version != version {
                return;
            }
            for (chosen, look) in looks.iter() {
                if let Look::Folder { path, .. } = look {
                    inner.places.insert(chosen.clone(), path.clone());
                }
            }
            match plan {
                Some(plan) => {
                    self.apply(&mut inner, &looks, plan, &guarded, now, ask);
                    let places = looks.iter().map(|(_, look)| match look {
                        Look::Folder { path, .. } => Some(path.clone()),
                        Look::Unusable(_) => None,
                    });
                    if let Some(places) = places.collect() {
                        self.tell_places(places);
                    }
                }
                None => {
                    inner.queue.clear();
                    for folder in &mut inner.folders {
                        // One read with another keeps its state: that is how it is known that its
                        // files are in the part of the other.
                        if folder.state != FolderState::Ready && folder.read_with().is_none() {
                            folder.state = FolderState::NotAnswering;
                        }
                    }
                }
            }
        }
        self.notify();
    }

    /// [`Disk::plan`] on a thread of its own. `None` when it does not answer in time, and until
    /// that thread ends there is no second one; also when `version` is over.
    fn plan(self: &Arc<Self>, version: u64, looks: &Arc<[(PathBuf, Look)]>) -> Option<Plan> {
        let since = Instant::now();
        // The answer of an earlier one is to other looks.
        let mut inner = self.wait_for_plan(lock(&self.inner), version, since);
        let is_held_up = inner.planning.as_ref().is_some_and(Planning::is_under_way);
        if is_held_up || inner.version != version {
            return None;
        }
        let (files, looks) = (self.clone(), looks.clone());
        let thread = thread::Builder::new()
            .name("file-plan".into())
            .spawn(move || {
                walk::forbid_downloads();
                let plan = files.disk.plan(&looks);
                if let Some(planning) = &mut lock(&files.inner).planning {
                    planning.answer = Some(plan);
                }
                files.changed.notify_all();
            });
        match thread {
            Ok(thread) => {
                inner.planning = Some(Planning {
                    started: Instant::now(),
                    thread,
                    answer: None,
                });
            }
            Err(error) => {
                log::error!("no thread to plan the reading of the chosen folders: {error}");
                return None;
            }
        }
        inner = self.wait_for_plan(inner, version, since);
        // As a whole: its thread may need a moment more to end.
        inner
            .planning
            .take_if(|planning| !planning.is_under_way())?
            .answer
    }

    /// Waits until no plan is under way, one is for too long, `since` is too long ago or `version`
    /// is over.
    fn wait_for_plan<'a>(
        &self,
        mut inner: MutexGuard<'a, Inner>,
        version: u64,
        since: Instant,
    ) -> MutexGuard<'a, Inner> {
        while inner.version == version
            && let Some(planning) = &inner.planning
            && planning.is_under_way()
        {
            let waited = since.elapsed().max(planning.started.elapsed());
            let left = self.silence.saturating_sub(waited);
            if left.is_zero() {
                break;
            }
            let waited = self.changed.wait_timeout(inner, left);
            inner = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
        inner
    }

    /// Looks at all these folders at the same time, each on a thread of its own. One that does not
    /// answer in time is `NotAnswering`, and until its thread ends it gets no second one. `None`
    /// when `version` is over.
    fn look_at(self: &Arc<Self>, version: u64, chosen: &[PathBuf]) -> Option<Vec<Look>> {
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
        let answers = chosen.iter().map(|path| {
            let answer = inner.looks.get_mut(path)?.answer.take();
            if answer.is_some() {
                inner.looks.remove(path);
            }
            answer
        });
        Some(
            answers
                .map(|answer| answer.unwrap_or(Look::Unusable(FolderState::NotAnswering)))
                .collect(),
        )
    }

    /// Also asks for the folders below that its last reading was refused.
    fn look(&self, chosen: PathBuf) {
        walk::forbid_downloads();
        let look = self.disk.look(&chosen);
        let (mut was_refused, mut below) = (false, Vec::new());
        if matches!(look, Look::Folder { .. })
            && let Some(folder) = lock(&self.inner).folder(&chosen)
        {
            was_refused = folder.is_refused;
            below = (folder.walked.as_ref()).map_or_else(Vec::new, |walked| walked.refused.clone());
        }
        let is_allowed = was_refused && !self.disk.is_closed(&chosen);
        let has_grant = below.iter().any(|folder| !self.disk.is_refused(folder));
        {
            let mut inner = lock(&self.inner);
            if is_allowed && let Some(folder) = inner.folder(&chosen) {
                folder.is_refused = false;
            }
            if has_grant
                && let Some(walked) = inner
                    .folder(&chosen)
                    .and_then(|folder| folder.walked.as_mut())
            {
                walked.has_grant = true;
            }
            if let Some(looking) = inner.looks.get_mut(&chosen) {
                looking.answer = Some(look);
            }
        }
        self.changed.notify_all();
    }

    /// Takes over a plan for exactly `inner.folders` and queues what is to be read.
    fn apply(
        &self,
        inner: &mut Inner,
        looks: &[(PathBuf, Look)],
        plan: Plan,
        guarded: &[PathBuf],
        now: SystemTime,
        ask: Ask,
    ) {
        let real_of = |chosen: &Path| {
            let (_, look) = looks.iter().find(|(path, _)| path == chosen)?;
            match look {
                Look::Folder { real, .. } => Some(real),
                Look::Unusable(_) => None,
            }
        };
        let index = inner.index.clone();
        // Those that keep their part although they cannot be used now.
        let kept: Vec<PathBuf> = inner
            .folders
            .iter()
            .filter(|folder| folder.part(&index).is_some() && real_of(&folder.chosen).is_none())
            .map(|folder| folder.chosen.clone())
            .collect();

        for (folder, state) in inner.folders.iter_mut().zip(plan.states) {
            let Some(real) = real_of(&folder.chosen) else {
                // Now read under another chosen path: its files would be there twice.
                if (plan.roots.iter()).any(|root| real_of(&root.chosen) == Some(&folder.real)) {
                    folder.root = None;
                    folder.walked = None;
                }
                folder.is_refused = state.is_refusal();
                folder.state = state;
                continue;
            };
            let root = plan.roots.iter().find(|root| root.chosen == folder.chosen);
            let Some(root) = root else {
                // It leads elsewhere now, so its part is not in the other folder.
                if folder.real != *real {
                    folder.forget_files();
                }
                folder.state = state;
                continue;
            };
            // Its files are still in the part of the outer folder.
            if matches!(&folder.state, FolderState::Inside(outer) if kept.contains(outer)) {
                continue;
            }
            folder.real.clone_from(real);
            let is_new = folder.root.as_ref() != Some(root);
            if is_new {
                folder.root = Some(root.clone());
                folder.walked = None;
            }
            if folder.is_stopped || folder.read_with().is_some() {
                folder.state = folder.state_alone(&index);
            }
            if is_new && folder.state == FolderState::Ready {
                folder.state = FolderState::Waiting;
            }
        }
        inner.drop_parts();

        let fresh = match inner.is_looking_again {
            true => JUST_READ,
            false => FRESH,
        };
        let quick = match ask {
            Ask::Refresh => self.quick,
            Ask::Again => Duration::ZERO,
        };
        let queued = std::mem::take(&mut inner.queue);
        inner.walks.retain(|_, walk| !walk.has_ended());
        for root in plan.roots {
            let place =
                (inner.folders.iter()).position(|folder| folder.root.as_ref() == Some(&root));
            let Some(place) = place else { continue };
            let folder = &mut inner.folders[place];
            let is_silent =
                folder.state == FolderState::NotAnswering && inner.walks.contains_key(&root.path);
            let room = self.room_for(&inner.index, &root.path);
            // Due by an earlier look, whatever that was for.
            let is_queued = folder.state == FolderState::Ready
                && queued.iter().any(|queued| queued.chosen == root.chosen);
            let is_due = is_queued || folder.is_due(&inner.index, room, now, fresh, quick);
            let is_held_back =
                ask == Ask::Again && folder.is_held_back && folder.state == FolderState::Ready;
            if is_silent || is_held_back || !is_due {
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
                may_ask,
            });
        }
    }

    fn begin(self: &Arc<Self>, inner: &mut Inner, queued: Queued) -> Option<Reading> {
        let index = inner.index.clone();
        let folder = inner.folder(&queued.chosen)?;
        let root = folder.root.clone()?;
        let is_first = folder.walked.is_none();
        // The parts that go when this one comes leave their room to it.
        let given_up: Vec<&Path> = (inner.folders.iter())
            .filter(|folder| folder.read_with() == Some(&queued.chosen))
            .filter_map(|folder| Some(folder.root.as_ref()?.path.as_path()))
            .collect();
        let others = index.retain(|part| !given_up.contains(&part));
        let files = self.clone();
        let before_listing = Arc::new(move |folder: &Path| files.list_first(folder));
        let room = self.room_for(&others, &root.path);
        let walk = self.disk.walk(&root, room, before_listing);
        let folder = inner.folder(&queued.chosen)?;
        let walk = match walk {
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
        inner.walks.insert(root.path.clone(), walk.control());
        inner.last_walk += 1;
        inner.current = Some(Current {
            number: inner.last_walk,
            chosen: queued.chosen.clone(),
            control: walk.control(),
        });
        Some(Reading {
            walk,
            number: inner.last_walk,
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
            if told_at.elapsed() < self.progress || control.entries() == told {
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
        let now = self.disk.now();
        {
            let mut inner = lock(&self.inner);
            let is_wanted = |current: &Current| current.number == number;
            if !inner.current.as_ref().is_some_and(is_wanted) {
                return;
            }
            inner.current = None;
            let index = inner.index.clone();
            let Some(folder) = inner.folder(&queued.chosen) else {
                return;
            };
            if let Outcome::Done {
                files,
                unreadable,
                lost,
                took,
                ..
            } = &outcome
            {
                log::debug!(
                    "read a chosen folder: {} entries, {unreadable} unreadable, {lost} lost, {} ms",
                    files.len(),
                    took.as_millis()
                );
            }
            let old = index.part(&root.path).map(Arc::as_ref);
            match unless_worse(outcome, old, folder.device) {
                Outcome::Done {
                    files,
                    device,
                    took,
                    refused,
                    ..
                } => {
                    folder.state = FolderState::Ready;
                    folder.is_refused = false;
                    folder.device = device;
                    folder.walked = Some(Walked {
                        at: now,
                        took,
                        refused,
                        has_grant: false,
                    });
                    inner.index = Arc::new(index.with_part(Arc::new(files)));
                    inner.drop_parts();
                }
                Outcome::Failed(state) => {
                    // `state` is one of a walk, and those hold no path.
                    log::warn!("a chosen folder could not be read: {state:?}");
                    folder.is_refused = state.is_refusal();
                    folder.state = state;
                }
                // Whoever cancels takes `current` away.
                Outcome::Cancelled => {}
            }
        }
        self.notify();
    }
}

/// `outcome`, but a failure when the `old` part of the folder is the better one: the connection
/// broke during the walk, or the folder looks empty and this may be only the look of it, because
/// items were unreadable or it is on another disk now, as the mount point of a disk that is not
/// connected.
fn unless_worse(outcome: Outcome, old: Option<&RootFiles>, old_device: Option<u64>) -> Outcome {
    let (
        Some(old),
        Outcome::Done {
            files,
            unreadable,
            lost,
            device,
            ..
        },
    ) = (old, &outcome)
    else {
        return outcome;
    };
    let is_emptied = files.is_empty() && !old.is_empty();
    let is_elsewhere = old_device.is_some() && device.is_some() && old_device != *device;
    if *lost > 0 {
        Outcome::Failed(FolderState::NotConnected)
    } else if is_emptied && *unreadable > 0 {
        Outcome::Failed(FolderState::NoRights)
    } else if is_emptied && is_elsewhere {
        Outcome::Failed(FolderState::NotConnected)
    } else {
        outcome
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
