//! Finds the files for what the user types, on one thread, and keeps the last answer for the UI.
//! No log line holds a name, a path or the typed text.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;

use super::super::file_key;
use super::super::launcher::Launcher;
use super::super::rank::weight;
use super::super::score::Score;
use super::super::usage::Used;
use super::find::{Hit, MassKey, Only, Spans, find, time_of};
use super::kind::FileKind;
use super::service::Files;
use super::{Entry, FileIndex, RootFiles};

/// A file that matches, with all that is needed to show and to open it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRow {
    /// The exact path, for `Launcher::open_file`, `Launcher::reveal` and [`FileSearch::forget`].
    pub path: PathBuf,
    /// To show; not exact when the name is not valid Unicode.
    pub name: String,
    /// The path of the folder it is in, to show; as inexact as `name`.
    pub folder: String,
    pub kind: FileKind,
    /// False for a package and for a link to a folder.
    pub is_folder: bool,
    /// Whether it is a macOS package: a folder that is shown and opened like one file.
    pub is_package: bool,
    /// Whether its content is still in the cloud: reading it would download it.
    pub is_cloud_only: bool,
    /// In seconds since 1970, negative before; `None` when the system does not tell it.
    pub modified: Option<i64>,
    /// As `modified`.
    pub created: Option<i64>,
    /// The later of `modified` and `created`.
    pub time: Option<i64>,
    /// The number of the span of [`FileResults::spans`] that holds `time`.
    pub span: usize,
    /// In bytes; `None` for a folder and a package.
    pub size: Option<u64>,
    /// Compares with that of an app for the same text.
    pub score: Score,
    /// `None` when it was never opened from Toolcrab.
    pub used: Option<Used>,
    /// Set when the row stands for a mass of files and shows its best one.
    pub mass: Option<Mass>,
}

/// Many matching files of one folder and minute, in one [`FileRow`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mass {
    /// For [`Only::Mass`], which gives them a row each.
    pub key: MassKey,
    /// How many they are, with the one shown. Those opened before are not among them: each has a
    /// row of its own.
    pub count: usize,
}

impl FileRow {
    fn new(hit: &Hit, used: &HashMap<&Path, Used>) -> Self {
        let entry = &hit.entry;
        let path = entry.path();
        Self {
            name: entry.text().into(),
            folder: entry.folder().to_string_lossy().into_owned(),
            kind: entry.kind(),
            is_folder: entry.is_folder(),
            is_package: entry.is_package(),
            is_cloud_only: entry.is_cloud_only(),
            modified: entry.modified(),
            created: entry.created(),
            time: time_of(entry),
            span: hit.span,
            size: entry.size(),
            score: hit.score,
            used: used.get(path.as_path()).copied(),
            mass: (hit.mass).and_then(|count| MassKey::of(entry).map(|key| Mass { key, count })),
            path,
        }
    }
}

/// The answer to one [`FileSearch::ask`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileResults {
    /// What `ask` returned for it.
    pub generation: u64,
    /// The text asked for, as given.
    pub text: String,
    /// The spans asked for.
    pub spans: Spans,
    /// Which files were asked for; it leaves out rows, but no count.
    pub only: Option<Only>,
    /// The best first: by score, then by the weight of its uses as in `rank`, then in the order of
    /// [`find`]. At most `MAX_HITS`, and beside them all matching files that were opened before.
    pub rows: Vec<FileRow>,
    /// For each of `spans` the number of all files in it that match, also of those without a row.
    /// Empty when nothing was asked yet.
    pub counts: Vec<usize>,
}

impl FileResults {
    /// Takes out the rows of the files that are `gone`, and those files out of the counts. The row of
    /// a mass stays, for the files that are left in it.
    fn leave_out(&mut self, gone: impl Fn(&Path) -> bool) {
        let counts = &mut self.counts;
        self.rows.retain_mut(|row| {
            if !gone(&row.path) {
                return true;
            }
            counts[row.span] -= 1;
            if let Some(mass) = &mut row.mass {
                mass.count -= 1;
            }
            row.mass.is_some()
        });
    }
}

type OnChange = Arc<dyn Fn() + Send + Sync>;

struct Request {
    generation: u64,
    text: String,
    spans: Spans,
    only: Option<Only>,
}

#[derive(Default)]
struct Inner {
    /// The feature is on.
    running: bool,
    /// Raised by every start and stop: the thread of an earlier run ends.
    run: u64,
    /// The thread of this run exists.
    working: bool,
    /// The newest request, until its search starts.
    waiting: Option<Request>,
    results: Arc<FileResults>,
    /// The files known to be gone, each with the part of the index that may still hold it. It is
    /// left out for as long as that part is in the index.
    gone: HashMap<PathBuf, Weak<RootFiles>>,
}

/// The search for files by a typed text. Every public method may be called on any thread and
/// returns at once.
///
/// Only the newest request counts: it takes the place of one that waits and stops the search of
/// one before. Only [`FileSearch::ask`] starts a search; new files in the index do not.
pub struct FileSearch {
    launcher: Arc<Launcher>,
    files: Arc<Files>,
    /// May be held while the index is taken from `files`, never the other way round.
    inner: Mutex<Inner>,
    /// Goes with `inner`: a request waits or the run is over.
    changed: Condvar,
    /// The last generation given out. Changes only under `inner`; a search reads it without.
    newest: AtomicU64,
    on_change: Mutex<Option<OnChange>>,
    #[cfg(test)]
    probe: tests::Probe,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl FileSearch {
    /// Searches the index of `files` and takes the uses from `launcher`.
    pub fn new(launcher: Arc<Launcher>, files: Arc<Files>) -> Self {
        Self {
            launcher,
            files,
            inner: Mutex::default(),
            changed: Condvar::new(),
            newest: AtomicU64::new(0),
            on_change: Mutex::default(),
            #[cfg(test)]
            probe: tests::Probe::default(),
        }
    }

    /// Asks for the files that match `text`, counted by `spans`, with rows for those that `only`
    /// allows, and returns the generation of this request, larger than any before. Its answer is
    /// published once, as [`FileSearch::results`], unless a newer request or a stop comes first.
    /// That of a blank text is empty and is there on return. While the feature is off there is no
    /// answer.
    pub fn ask(self: &Arc<Self>, text: &str, spans: &Spans, only: Option<Only>) -> u64 {
        let mut inner = lock(&self.inner);
        let generation = self.next_generation();
        if !inner.running {
            return generation;
        }
        let (text, spans) = (text.to_string(), spans.clone());
        if text.trim().is_empty() {
            inner.waiting = None;
            inner.results = Arc::new(FileResults {
                generation,
                text,
                counts: vec![0; spans.count()],
                spans,
                only,
                rows: Vec::new(),
            });
            drop(inner);
            self.notify();
            return generation;
        }
        inner.waiting = Some(Request {
            generation,
            text,
            spans,
            only,
        });
        self.wake(&mut inner);
        generation
    }

    /// The last published answer; cheap (a shared pointer). It can be that of an earlier request
    /// than the newest. Empty before the first one and while the feature is off.
    pub fn results(&self) -> Arc<FileResults> {
        lock(&self.inner).results.clone()
    }

    /// Sets the one callback that runs after [`FileSearch::results`] changed: on the search
    /// thread, or on that of the caller for a blank text, for [`FileSearch::forget`] and at a stop.
    pub fn on_change(&self, callback: impl Fn() + Send + Sync + 'static) {
        *lock(&self.on_change) = Some(Arc::new(callback));
    }

    /// For a file that turned out to be gone (`OpenError::FileGone`): takes its row out of the
    /// published answer and the file out of its count; the answer keeps its generation and text
    /// because it still answers the same request. A row that stands for a mass stays and counts one
    /// file less. A file without a row there stays counted in it. Later searches leave the file out
    /// until its chosen folder has been read again. Looks at no disk.
    pub fn forget(&self, path: &Path) {
        {
            let mut inner = lock(&self.inner);
            if !inner.running {
                return;
            }
            let index = self.files.index();
            // A chosen folder inside another one has a part of its own only when the walk of the
            // outer one does not enter it.
            let part = index
                .parts()
                .iter()
                .filter(|part| path.starts_with(part.root()))
                .max_by_key(|part| part.root().components().count());
            let part = part.map(Arc::downgrade).unwrap_or_default();
            let known = inner.gone.insert(path.to_path_buf(), part);
            // The row of a mass may still show it.
            if known.is_some() || !inner.results.rows.iter().any(|row| row.path == path) {
                return;
            }
            let results = Arc::make_mut(&mut inner.results);
            results.leave_out(|other| other == path);
        }
        self.notify();
    }

    /// Starts the search thread.
    pub(crate) fn start(self: &Arc<Self>) {
        let mut inner = lock(&self.inner);
        inner.running = true;
        inner.run += 1;
        self.spawn(&mut inner);
    }

    /// Empties the results and ends the thread without waiting for a search under way, which
    /// publishes nothing any more.
    pub(crate) fn stop(&self) {
        {
            let mut inner = lock(&self.inner);
            *inner = Inner {
                run: inner.run + 1,
                results: Arc::new(FileResults {
                    generation: self.next_generation(),
                    ..FileResults::default()
                }),
                ..Inner::default()
            };
            self.changed.notify_all();
        }
        self.notify();
    }

    /// To be called only under the lock of `inner`.
    fn next_generation(&self) -> u64 {
        self.newest.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn is_newest(&self, generation: u64) -> bool {
        self.newest.load(Ordering::Relaxed) == generation
    }

    fn notify(&self) {
        let on_change = lock(&self.on_change).clone();
        if let Some(on_change) = on_change {
            on_change();
        }
    }

    /// Makes sure that a thread sees the request.
    fn wake(self: &Arc<Self>, inner: &mut Inner) {
        self.changed.notify_all();
        if !inner.working {
            self.spawn(inner);
        }
    }

    fn spawn(self: &Arc<Self>, inner: &mut Inner) {
        let (search, run) = (self.clone(), inner.run);
        let thread = thread::Builder::new()
            .name("toolcrab-launcher-match".into())
            .spawn(move || Worker { search, run }.work());
        inner.working = thread.is_ok();
        if let Err(error) = thread {
            log::error!("no thread to search the files: {error}");
        }
    }

    /// The next request of `run`; `None` when that is over.
    fn next(&self, run: u64) -> Option<Request> {
        let inner = lock(&self.inner);
        let idle = |inner: &mut Inner| inner.run == run && inner.waiting.is_none();
        let waited = self.changed.wait_while(inner, idle);
        let mut inner = waited.unwrap_or_else(PoisonError::into_inner);
        if inner.run != run {
            return None;
        }
        inner.waiting.take()
    }

    fn answer(&self, request: Request) {
        let generation = request.generation;
        let Some(mut results) = self.search(request) else {
            return;
        };
        #[cfg(test)]
        self.probe.reach(tests::Stage::Found, generation);
        {
            let mut inner = lock(&self.inner);
            if !self.is_newest(generation) {
                return;
            }
            // What was forgotten during the search.
            results.leave_out(|path| inner.gone.contains_key(path));
            inner.results = Arc::new(results);
        }
        self.notify();
    }

    /// `None` when `request` is not the newest any more.
    fn search(&self, request: Request) -> Option<FileResults> {
        let Request {
            generation,
            text,
            spans,
            only,
        } = request;
        let (index, gone) = {
            let mut inner = lock(&self.inner);
            // Taken under the lock: an older index than that of a `forget` would drop its path.
            let index = self.files.index();
            inner.gone.retain(|_, part| holds(&index, part));
            let gone: HashSet<PathBuf> = inner.gone.keys().cloned().collect();
            (index, gone)
        };
        let snapshot = self.launcher.snapshot();
        let usage = &snapshot.usage;
        let used: HashMap<&Path, Used> = usage
            .files()
            .filter_map(|path| Some((path, usage.get(&file_key(path)?)?)))
            .collect();
        let opened: HashSet<PathBuf> = used.keys().map(|path| path.to_path_buf()).collect();
        // Asked for every match, so a path is put together only for a name that is gone.
        let gone_names: HashSet<&OsStr> = gone.iter().filter_map(|path| path.file_name()).collect();
        let keep =
            |entry: &Entry| !(gone_names.contains(entry.name()) && gone.contains(&entry.path()));
        let wanted = || {
            #[cfg(test)]
            self.probe.reach(tests::Stage::Searching, generation);
            self.is_newest(generation)
        };
        let matches = find(
            &index,
            &text,
            &spans,
            only.as_ref(),
            &opened,
            &keep,
            &wanted,
        )?;

        let hits = matches.hits.iter();
        let mut rows: Vec<_> = hits.map(|hit| FileRow::new(hit, &used)).collect();
        let now = self.launcher.unix_now();
        // Stable, so files of equal weight stay in the order of `find`.
        rows.sort_by_key(|row| {
            let used = row.used;
            let weight = used.map_or(0, |used| weight(used.count, used.last_used, now));
            Reverse((row.score, weight))
        });
        Some(FileResults {
            generation,
            text,
            rows,
            counts: matches.counts,
            spans,
            only,
        })
    }
}

/// Whether `part` is one of the parts of `index`.
fn holds(index: &FileIndex, part: &Weak<RootFiles>) -> bool {
    let mut parts = index.parts().iter();
    parts.any(|other| std::ptr::eq(Arc::as_ptr(other), part.as_ptr()))
}

/// Lives as long as the search thread. When that panics, as in the callback of
/// [`FileSearch::on_change`], another one takes its place.
struct Worker {
    search: Arc<FileSearch>,
    run: u64,
}

impl Worker {
    fn work(self) {
        while let Some(request) = self.search.next(self.run) {
            #[cfg(test)]
            let generation = request.generation;
            self.search.answer(request);
            #[cfg(test)]
            self.search.probe.reach(tests::Stage::Ended, generation);
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if !thread::panicking() {
            return;
        }
        let mut inner = lock(&self.search.inner);
        if inner.run == self.run {
            self.search.spawn(&mut inner);
        }
    }
}

#[cfg(test)]
mod tests;
