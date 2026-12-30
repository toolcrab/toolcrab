//! Finds the files for what the user types and those to go on with, on one thread, and keeps the
//! last answer of each kind for the UI.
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
use super::super::usage::{Usage, Used};
use super::find::{Between, Hit, MassKey, Only, Spans, find, has_word, time_of};
use super::kind::FileKind;
use super::recent::{Reason, Recent, recent};
use super::service::Files;
use super::{Entry, FileIndex, RootFiles};

/// A file that matches or is to go on with, with all that is needed to show and to open it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRow {
    /// The exact path, for [`Launcher::open_file`], [`Launcher::reveal`] and
    /// [`FileSearch::forget`].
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
        let mass =
            (hit.mass).and_then(|count| MassKey::of(&hit.entry).map(|key| Mass { key, count }));
        Self {
            span: hit.span,
            score: hit.score,
            mass,
            ..Self::unmatched(&hit.entry, used)
        }
    }

    /// The row of a file that no text was matched with.
    fn unmatched(entry: &Entry, used: &HashMap<&Path, Used>) -> Self {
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
            span: 0,
            size: entry.size(),
            score: Score::NONE,
            used: used.get(path.as_path()).copied(),
            mass: None,
            path,
        }
    }
}

/// The answer to one [`FileSearch::ask_phrase`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileResults {
    /// What [`FileSearch::ask_phrase`] returned for it.
    pub generation: u64,
    /// Whether no file was found for what was asked, and these are the files for the whole phrase
    /// instead: `text` is that phrase, and `only`, `kind` and `between` are `None`.
    pub is_whole: bool,
    /// The text asked for, as given.
    pub text: String,
    /// The spans asked for.
    pub spans: Spans,
    /// Which files were asked for; it leaves out rows, but no count.
    pub only: Option<Only>,
    /// The kind asked for, `None` for every one; files of another are in no row and no count.
    pub kind: Option<FileKind>,
    /// The stretch of time asked for, `None` for any time; files outside it are in no row and no
    /// count.
    pub between: Option<Between>,
    /// The best first: by score, then by the weight of its uses as in
    /// [`rank`](crate::service::rank), then in the order of [`find`]; for a text without a word the
    /// newest first, whatever was used. At most [`MAX_HITS`](super::find::MAX_HITS), and beside
    /// them all matching files that were opened before.
    pub rows: Vec<FileRow>,
    /// For each of `spans` the number of all files in it that match, also of those without a row.
    /// Empty when nothing was asked yet.
    pub counts: Vec<usize>,
}

impl FileResults {
    /// Whether a file matches that was asked for, also one without a row.
    fn has_files(&self) -> bool {
        match self.only {
            Some(Only::Span(span)) => self.counts.get(span).is_some_and(|count| *count > 0),
            Some(Only::Mass(_)) | None => self.counts.iter().any(|count| *count > 0),
        }
    }

    /// Takes out the rows of the files that are `gone`, and those files out of the counts. The row
    /// of a mass stays, for the files that are left in it.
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

/// The answer to one [`FileSearch::ask_recent`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecentFiles {
    /// What [`FileSearch::ask_recent`] returned for it; 0 when nothing was asked yet.
    pub generation: u64,
    /// In the order of [`recent`], at most [`MAX_RECENT`](super::recent::MAX_RECENT).
    pub files: Vec<RecentFile>,
}

/// A file to go on with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentFile {
    /// Its [`FileRow::score`] and [`FileRow::span`] mean nothing: no text was matched.
    pub row: Arc<FileRow>,
    /// The latest thing that happened to it.
    pub reason: Reason,
    /// When that was, in Unix seconds.
    pub moment: i64,
}

type OnChange = Arc<dyn Fn() + Send + Sync>;

struct Request {
    generation: u64,
    text: String,
    spans: Spans,
    only: Option<Only>,
    kind: Option<FileKind>,
    between: Option<Between>,
    whole: Option<String>,
}

/// What the search thread does next.
enum Job {
    Search(Request),
    /// Pick the files to go on with, for the request of this generation.
    Pick(u64),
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
    /// The last generation given out by [`FileSearch::ask_recent`], counted apart from
    /// [`FileSearch::newest`]: no such request may stop a search. Never goes back, not even at a
    /// stop.
    newest_recent: u64,
    /// The newest request for the files to go on with, until its pick starts.
    waiting_recent: Option<u64>,
    recent: Arc<RecentFiles>,
    /// The files known to be gone, each with the part of the index that may still hold it. It is
    /// left out for as long as that part is in the index.
    gone: HashMap<PathBuf, Weak<RootFiles>>,
}

/// The search for files by a typed text, and the pick of the files to go on with. Every public
/// method may be called on any thread and returns at once.
///
/// Only the newest request of each kind counts: it takes the place of one that waits and stops the
/// work for one before. A typed text comes first: it stops a pick, which starts anew after the
/// search, and no pick stops a search. Only [`FileSearch::ask_phrase`] starts a search and only
/// [`FileSearch::ask_recent`] a pick; new files in the index do neither.
pub struct FileSearch {
    launcher: Arc<Launcher>,
    files: Arc<Files>,
    /// May be held while the index is taken from `files`, never the other way round.
    inner: Mutex<Inner>,
    /// Goes with `inner`: a request waits or the run is over.
    changed: Condvar,
    /// The last generation given out by [`FileSearch::ask`]. Changes only under `inner`; a search
    /// reads it without.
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

    /// [`FileSearch::ask_kind`] for files of every kind and time.
    pub fn ask(self: &Arc<Self>, text: &str, spans: &Spans, only: Option<Only>) -> u64 {
        self.ask_kind(text, spans, only, None, None)
    }

    /// [`FileSearch::ask_phrase`] without a phrase to fall back on.
    pub fn ask_kind(
        self: &Arc<Self>,
        text: &str,
        spans: &Spans,
        only: Option<Only>,
        kind: Option<FileKind>,
        between: Option<Between>,
    ) -> u64 {
        self.ask_phrase(text, spans, only, kind, between, None)
    }

    /// Asks for the files that match `text`, counted by `spans`, with rows for those that `only`
    /// allows, and returns the generation of this request, larger than any before. A `kind` leaves
    /// out the files of every other one, a `between` those whose [`time_of`] it does not hold. The
    /// answer is published once, as [`FileSearch::results`], unless a newer request or a stop comes
    /// first. A text without a word ([`has_word`]) matches every file, also when none of `only`,
    /// `kind` and `between` is given. While the feature is off there is no answer.
    ///
    /// `whole` is the phrase that all of these were read from. When no file is found for them (with
    /// a span as `only`, none in that span), the answer is that for `whole` as a name, of every
    /// kind and time ([`FileResults::is_whole`]), unless that finds no file either.
    pub fn ask_phrase(
        self: &Arc<Self>,
        text: &str,
        spans: &Spans,
        only: Option<Only>,
        kind: Option<FileKind>,
        between: Option<Between>,
        whole: Option<&str>,
    ) -> u64 {
        let mut inner = lock(&self.inner);
        let generation = self.next_generation();
        if !inner.running {
            return generation;
        }
        inner.waiting = Some(Request {
            generation,
            text: text.to_string(),
            spans: spans.clone(),
            only,
            kind,
            between,
            whole: whole.map(str::to_string),
        });
        self.wake(&mut inner);
        generation
    }

    /// The last published answer; cheap (a shared pointer). It can be that of an earlier request
    /// than the newest. Empty before the first one and while the feature is off.
    pub fn results(&self) -> Arc<FileResults> {
        lock(&self.inner).results.clone()
    }

    /// Asks for the files to go on with ([`recent`]) and returns the generation of this request,
    /// larger than that of any `ask_recent` before. Its answer is published once, as
    /// [`FileSearch::recent`], also when there is no such file. It is never published when a newer
    /// `ask_recent` or a stop comes first. A search that is asked for while the files are picked
    /// goes first, and they are picked anew after it. While the feature is off there is no answer.
    pub fn ask_recent(self: &Arc<Self>) -> u64 {
        let mut inner = lock(&self.inner);
        inner.newest_recent += 1;
        let generation = inner.newest_recent;
        if inner.running {
            inner.waiting_recent = Some(generation);
            self.wake(&mut inner);
        }
        generation
    }

    /// The last published answer to [`FileSearch::ask_recent`]; cheap (a shared pointer). It can be
    /// that of an earlier request than the newest. Without files before the first one and while the
    /// feature is off.
    pub fn recent(&self) -> Arc<RecentFiles> {
        lock(&self.inner).recent.clone()
    }

    /// Sets the one callback that runs after [`FileSearch::results`] or [`FileSearch::recent`]
    /// changed: on the search thread, or on that of the caller for [`FileSearch::forget`] and at a
    /// stop.
    pub fn on_change(&self, callback: impl Fn() + Send + Sync + 'static) {
        *lock(&self.on_change) = Some(Arc::new(callback));
    }

    /// For a file that turned out to be gone
    /// ([`OpenError::FileGone`](crate::service::launcher::OpenError::FileGone)): takes its row out
    /// of the published answer and the file out of its count; the answer keeps its generation and
    /// text because it still answers the same request. A row that stands for a mass stays and
    /// counts one file less. A file without a row there stays counted in it. Takes the file out of
    /// the files to go on with, too. Later answers leave the file out until its chosen folder has
    /// been read again. Looks at no disk.
    pub fn forget(&self, path: &Path) {
        {
            let mut inner = lock(&self.inner);
            if !inner.running {
                return;
            }
            let part = self.files.part_around(path);
            let known = inner.gone.insert(path.to_path_buf(), part);
            // The row of a mass may still show a file that is known to be gone.
            let has_row = known.is_none() && inner.results.rows.iter().any(|row| row.path == path);
            let is_recent = inner.recent.files.iter().any(|file| file.row.path == path);
            if has_row {
                Arc::make_mut(&mut inner.results).leave_out(|other| other == path);
            }
            if is_recent {
                let recent = Arc::make_mut(&mut inner.recent);
                recent.files.retain(|file| file.row.path != path);
            }
            if !has_row && !is_recent {
                return;
            }
        }
        self.notify();
    }

    pub(crate) fn start(self: &Arc<Self>) {
        let mut inner = lock(&self.inner);
        inner.running = true;
        inner.run += 1;
        self.spawn(&mut inner);
    }

    /// Empties both answers and ends the thread without waiting for the work under way, which
    /// publishes nothing any more.
    pub(crate) fn stop(&self) {
        {
            let mut inner = lock(&self.inner);
            let newest_recent = inner.newest_recent + 1;
            *inner = Inner {
                run: inner.run + 1,
                newest_recent,
                recent: Arc::new(RecentFiles {
                    generation: newest_recent,
                    files: Vec::new(),
                }),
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

    /// The next job of `run`, a search before a pick; `None` when the run is over.
    fn next(&self, run: u64) -> Option<Job> {
        let inner = lock(&self.inner);
        let idle = |inner: &mut Inner| {
            inner.run == run && inner.waiting.is_none() && inner.waiting_recent.is_none()
        };
        let waited = self.changed.wait_while(inner, idle);
        let mut inner = waited.unwrap_or_else(PoisonError::into_inner);
        if inner.run != run {
            return None;
        }
        let search = inner.waiting.take().map(Job::Search);
        search.or_else(|| inner.waiting_recent.take().map(Job::Pick))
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
            results.leave_out(|path| inner.gone.contains_key(path));
            inner.results = Arc::new(results);
        }
        self.notify();
    }

    /// `None` when `request` is not the newest any more.
    fn search(&self, mut request: Request) -> Option<FileResults> {
        let whole = request.whole.take().map(|text| Request {
            generation: request.generation,
            text,
            spans: request.spans.clone(),
            only: None,
            kind: None,
            between: None,
            whole: None,
        });
        let found = self.search_one(request)?;
        let Some(whole) = whole.filter(|_| !found.has_files()) else {
            return Some(found);
        };
        let of_whole = self.search_one(whole)?;
        Some(match of_whole.has_files() {
            true => FileResults {
                is_whole: true,
                ..of_whole
            },
            false => found,
        })
    }

    /// [`Self::search`] without the phrase to fall back on.
    fn search_one(&self, request: Request) -> Option<FileResults> {
        let Request {
            generation,
            text,
            spans,
            only,
            kind,
            between,
            whole: _,
        } = request;
        let (index, gone) = self.index_and_gone();
        let snapshot = self.launcher.snapshot();
        let used = used_files(&snapshot.usage);
        let opened: HashSet<PathBuf> = used.keys().map(|path| path.to_path_buf()).collect();
        let is_there = is_there(&gone);
        let keep = |entry: &Entry| {
            kind.is_none_or(|kind| entry.kind() == kind)
                && between.is_none_or(|between| between.holds(time_of(entry)))
                && is_there(entry)
        };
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
        if has_word(&text) {
            let now = self.launcher.unix_now();
            // Stable, so files of equal weight stay in the order of `find`.
            rows.sort_by_key(|row| {
                let used = row.used;
                let weight = used.map_or(0, |used| weight(used.count, used.last_used, now));
                Reverse((row.score, weight))
            });
        }
        Some(FileResults {
            generation,
            is_whole: false,
            text,
            rows,
            counts: matches.counts,
            spans,
            only,
            kind,
            between,
        })
    }

    fn answer_recent(&self, generation: u64) {
        let Some(mut files) = self.pick(generation) else {
            let mut inner = lock(&self.inner);
            // Stopped by a text: one section may type while another waits for these files.
            if inner.newest_recent == generation {
                inner.waiting_recent = Some(generation);
            }
            return;
        };
        #[cfg(test)]
        self.probe.reach(tests::Stage::Picked, generation);
        {
            let mut inner = lock(&self.inner);
            if inner.newest_recent != generation {
                return;
            }
            files.retain(|file| !inner.gone.contains_key(&file.row.path));
            inner.recent = Arc::new(RecentFiles { generation, files });
        }
        self.notify();
    }

    /// `None` when a text waits, or when `generation` is not the newest any more, as after a stop.
    fn pick(&self, generation: u64) -> Option<Vec<RecentFile>> {
        let (index, gone) = self.index_and_gone();
        let snapshot = self.launcher.snapshot();
        let used = used_files(&snapshot.usage);
        let opened = used.iter().map(|(path, used)| (*path, used.last_used));
        let wanted = || {
            #[cfg(test)]
            self.probe.reach(tests::Stage::Picking, generation);
            let inner = lock(&self.inner);
            inner.waiting.is_none() && inner.newest_recent == generation
        };
        let now = self.launcher.unix_now();
        let files = recent(&index, &opened.collect(), now, &is_there(&gone), &wanted)?;
        let file = |file: &Recent| RecentFile {
            row: Arc::new(FileRow::unmatched(&file.entry, &used)),
            reason: file.reason,
            moment: file.moment,
        };
        Some(files.iter().map(file).collect())
    }

    /// The index of now, and the files known to be gone that it may still hold.
    fn index_and_gone(&self) -> (Arc<FileIndex>, HashSet<PathBuf>) {
        let mut inner = lock(&self.inner);
        // Taken under the lock: an older index than that of a `forget` would drop its path.
        let index = self.files.index();
        inner.gone.retain(|_, part| holds(&index, part));
        let gone = inner.gone.keys().cloned().collect();
        (index, gone)
    }
}

/// The files that were opened from Toolcrab.
fn used_files(usage: &Usage) -> HashMap<&Path, Used> {
    let files = usage.files();
    files
        .filter_map(|path| Some((path, usage.get(&file_key(path)?)?)))
        .collect()
}

fn is_there(gone: &HashSet<PathBuf>) -> impl Fn(&Entry) -> bool {
    // Asked for very many entries, so a path is put together only for a name that is gone.
    let names: HashSet<&OsStr> = gone.iter().filter_map(|path| path.file_name()).collect();
    move |entry| !(names.contains(entry.name()) && gone.contains(&entry.path()))
}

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
        while let Some(job) = self.search.next(self.run) {
            #[cfg(test)]
            let end = match &job {
                Job::Search(request) => (tests::Stage::Ended, request.generation),
                Job::Pick(generation) => (tests::Stage::PickEnded, *generation),
            };
            match job {
                Job::Search(request) => self.search.answer(request),
                Job::Pick(generation) => self.search.answer_recent(generation),
            }
            #[cfg(test)]
            self.search.probe.reach(end.0, end.1);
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
pub(crate) mod tests;
