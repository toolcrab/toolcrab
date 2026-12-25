//! The walk through one chosen folder: reads the listings on threads of its own and hands the
//! result over as one part of the index. No file is opened, and no log line holds a name.

use std::fs::Metadata;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ignore::{DirEntry, WalkBuilder, WalkState};

use super::roots::{self, FolderState, Root};
use super::skip::{Facts, SkipRule, SkipRules};
use super::{Found, RootFiles, RootFilesBuilder};

/// After this time without a sign of life a folder counts as not answering.
pub const SILENCE: Duration = Duration::from_secs(10);

/// The most threads that read listings at the same time; more are slower on Windows.
const THREADS: usize = 4;

/// The entries sent together.
const BATCH: usize = 1024;

/// The batches that may wait for [`Walk::wait`]; the threads pause when there are more.
const WAITING_BATCHES: usize = 8;

/// How often [`Walk::wait`] looks at the clock and for a cancel while nothing arrives.
const LOOK_AROUND: Duration = Duration::from_millis(50);

/// How a walk ended.
#[derive(Debug)]
pub enum Outcome {
    /// The folder was read, up to the room limit if `files.is_cut()`.
    Done {
        files: RootFiles,
        /// How many folders and items in it could not be read and are left out or empty.
        unreadable: usize,
        /// How many more of them are missing because the connection to the disk broke: an older
        /// part may be the better one.
        lost: usize,
        /// Those of the guarded folders below the root that the privacy rules of the system did not
        /// let the walk read, in the order given to [`Walk::start`]. Spelled as the paths in
        /// `files`; when that is cut, only those the walk came to.
        refused: Vec<PathBuf>,
        /// [`roots::device`] of the folder: the same at the start and, if `files` is not cut, at
        /// the end.
        device: Option<u64>,
        /// From the start, with the time the user took to answer a privacy dialog.
        took: Duration,
    },
    Cancelled,
    /// The chosen folder itself could not be read, or does not answer: an older part of it stays
    /// good.
    Failed(FolderState),
}

/// Called on a thread of the walk with the root and with each guarded folder below it, right before
/// it is listed; may block for ever.
pub type BeforeListing = Arc<dyn Fn(&Path) + Send + Sync>;

/// A running walk. Dropping it cancels it.
///
/// Its threads are never joined, because a dead network share can hold them for ever. Whatever
/// ends the walk, they stop at the next answer of the disk and free what they hold.
#[derive(Debug)]
pub struct Walk {
    root: PathBuf,
    room: usize,
    messages: Receiver<Message>,
    control: WalkControl,
}

/// Follows and cancels a walk from any thread, also after the [`Walk`] is gone.
#[derive(Debug, Clone)]
pub struct WalkControl {
    shared: Arc<Shared>,
    thread: Arc<JoinHandle<()>>,
}

impl WalkControl {
    /// Makes [`Walk::wait`] return [`Outcome::Cancelled`] soon, even if the disk does not answer.
    pub fn cancel(&self) {
        self.shared.stop();
    }

    /// How many entries were found so far; a few more than the room when the walk is cut.
    pub fn entries(&self) -> usize {
        self.shared.entries.load(Ordering::Relaxed)
    }

    /// Whether all threads of the walk are gone. After a cancel or [`FolderState::NotAnswering`]
    /// start no other walk of this folder before that.
    pub fn has_ended(&self) -> bool {
        self.thread.is_finished()
    }
}

#[derive(Debug)]
struct Shared {
    started: Instant,
    stopped: AtomicBool,
    entries: AtomicUsize,
    unreadable: AtomicUsize,
    lost: AtomicUsize,
    /// The guarded folders below the root as the walk spells them, and whether each was refused.
    guarded: OnceLock<Vec<(PathBuf, AtomicBool)>>,
    /// Of the root, once the walk has looked at it.
    device: OnceLock<u64>,
    /// Milliseconds from `started` to the last sign of life plus one; 0 before the first.
    last_sign: AtomicU64,
}

impl Shared {
    fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
    }

    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }

    fn sign_of_life(&self) {
        let millis = self.started.elapsed().as_millis() as u64;
        self.last_sign.store(millis + 1, Ordering::Relaxed);
    }

    fn refused(&self) -> Vec<PathBuf> {
        let guarded = self.guarded.get().into_iter().flatten();
        guarded
            .filter(|(_, is_refused)| is_refused.load(Ordering::Relaxed))
            .map(|(folder, _)| folder.clone())
            .collect()
    }

    fn last_sign(&self) -> Option<Duration> {
        let millis = self.last_sign.load(Ordering::Relaxed).checked_sub(1)?;
        Some(Duration::from_millis(millis))
    }
}

#[derive(Debug)]
enum Message {
    Batch(Vec<Found>),
    /// The last message. A walk that ends without it broke off.
    End {
        /// Why the chosen folder itself could not be read.
        root_error: Option<FolderState>,
        /// Why the first of the unreadable items could not be read.
        first_error: Option<FolderState>,
    },
}

impl Walk {
    /// Starts to read `root` and takes at most `room` entries, from `FileIndex::room_for`. Call
    /// [`Walk::wait`] soon: the walk pauses when a few thousand entries wait. `guarded` are the
    /// folders for which the system asks the user, wherever they are. An error means that the
    /// system gave no thread.
    pub fn start(
        root: &Root,
        room: usize,
        guarded: Vec<PathBuf>,
        before_listing: BeforeListing,
    ) -> io::Result<Self> {
        let skip = root.skip.clone();
        Self::start_with(root.path.clone(), room, move |finder| {
            let _ = finder.before_listing.set(before_listing);
            read_folders(finder, skip, Stat::REAL, &guarded);
        })
    }

    /// [`Walk::start`] that runs `hold` on the walk's thread before it reads anything. The walk
    /// then tells the device and at least the number of lost items that `hold` gave, and fails for
    /// the paths it gave as macOS refuses a folder.
    #[cfg(test)]
    pub(super) fn start_held(
        root: &Root,
        room: usize,
        guarded: Vec<PathBuf>,
        before_listing: BeforeListing,
        hold: impl FnOnce() -> (u64, usize, Vec<PathBuf>) + Send + 'static,
    ) -> io::Result<Self> {
        let skip = root.skip.clone();
        Self::start_with(root.path.clone(), room, move |finder| {
            let _ = finder.before_listing.set(before_listing);
            let (device, lost, refused) = hold();
            let _ = finder.shared.device.set(device);
            finder.shared.lost.store(lost, Ordering::Relaxed);
            read_folders(finder, skip, Stat::REAL, &guarded);
            for path in refused {
                finder.failed(tests::refused_at(&path), tests::MAC);
            }
        })
    }

    /// [`Walk::start`] with `read` in the place of the walk through the disk.
    fn start_with(
        root: PathBuf,
        room: usize,
        read: impl FnOnce(&Arc<Finder>) + Send + 'static,
    ) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            started: Instant::now(),
            stopped: AtomicBool::new(false),
            entries: AtomicUsize::new(0),
            unreadable: AtomicUsize::new(0),
            lost: AtomicUsize::new(0),
            guarded: OnceLock::new(),
            device: OnceLock::new(),
            last_sign: AtomicU64::new(0),
        });
        let (sender, messages) = sync_channel(WAITING_BATCHES);
        let finder = Arc::new(Finder {
            shared: shared.clone(),
            root: root.clone(),
            batch: Mutex::default(),
            sender,
            before_listing: OnceLock::new(),
            root_error: OnceLock::new(),
            first_error: OnceLock::new(),
        });
        let thread = std::thread::Builder::new()
            .name("file-walk".into())
            .spawn(move || {
                forbid_downloads();
                read(&finder);
                finder.end();
            })?;
        Ok(Self {
            root,
            room,
            messages,
            control: WalkControl {
                shared,
                thread: Arc::new(thread),
            },
        })
    }

    pub fn control(&self) -> WalkControl {
        self.control.clone()
    }

    /// Blocks until the walk ends, is cancelled or gives no sign of life for `silence`, normally
    /// [`SILENCE`]; the last is `Failed(NotAnswering)`. `first_sign` is the same limit for the
    /// first listing: `None` where macOS may ask the user for access, which can take any time.
    ///
    /// The listing of one folder is one sign of life, however long it is.
    pub fn wait(self, first_sign: Option<Duration>, silence: Duration) -> Outcome {
        self.wait_with(first_sign, silence, || {})
    }

    /// [`Walk::wait`] that calls `tick` on this thread again and again, at least every 50 ms or
    /// so. It must return soon.
    pub fn wait_with(
        self,
        first_sign: Option<Duration>,
        silence: Duration,
        mut tick: impl FnMut(),
    ) -> Outcome {
        let shared = &self.control.shared;
        let mut builder = RootFilesBuilder::new(self.root.clone(), self.room);
        loop {
            let message = self.messages.recv_timeout(LOOK_AROUND);
            if shared.is_stopped() {
                return Outcome::Cancelled;
            }
            tick();
            match message {
                Ok(Message::Batch(batch)) => {
                    if builder.add(batch) {
                        continue;
                    }
                }
                Ok(Message::End {
                    root_error,
                    first_error,
                }) => {
                    // A folder of which only the names can be listed must not look like an empty one.
                    let error = root_error.or(first_error.filter(|_| builder.is_empty()));
                    if let Some(state) = error {
                        return Outcome::Failed(state);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    let limit = match shared.last_sign() {
                        Some(last) => Some(last.saturating_add(silence)),
                        None => first_sign,
                    };
                    if limit.is_some_and(|limit| shared.started.elapsed() >= limit) {
                        return Outcome::Failed(FolderState::NotAnswering);
                    }
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => {
                    log::error!("the walk of a chosen folder broke off");
                    return Outcome::Failed(FolderState::NotAnswering);
                }
            }
            return Outcome::Done {
                files: builder.finish(),
                unreadable: shared.unreadable.load(Ordering::Relaxed),
                lost: shared.lost.load(Ordering::Relaxed),
                refused: shared.refused(),
                device: shared.device.get().copied(),
                took: shared.started.elapsed(),
            };
        }
    }
}

impl Drop for Walk {
    fn drop(&mut self) {
        self.control.shared.stop();
    }
}

/// What the walk takes from metadata and the mount table. A test gives answers that no folder of its own can give.
#[derive(Clone, Copy)]
struct Stat {
    item: for<'a> fn(&'a Path, &Metadata) -> Facts<'a>,
    root: fn(&Path) -> io::Result<RootStat>,
    /// The real paths of the mount points not to touch below the root.
    mounts: fn() -> Vec<PathBuf>,
    /// Whether the privacy rules of the system refused what failed with this error.
    is_refused: fn(&io::Error) -> bool,
}

struct RootStat {
    cloud_only: bool,
    device: Option<u64>,
}

impl Stat {
    const REAL: Self = Self {
        item: |path, metadata| Facts::listed(path, metadata),
        root: |root| {
            let metadata = std::fs::metadata(root)?;
            Ok(RootStat {
                cloud_only: toolcrab_platform::is_cloud_only_by_path(&metadata),
                device: roots::device(&metadata),
            })
        },
        mounts: toolcrab_platform::mounts_that_can_go_away,
        is_refused: |error| FolderState::of_error(error) == FolderState::PrivacyRefused,
    };
}

/// The side of the walk that reads the disk, shared by its threads.
struct Finder {
    shared: Arc<Shared>,
    root: PathBuf,
    batch: Mutex<Vec<Found>>,
    sender: SyncSender<Message>,
    /// None in tests of the walk alone.
    before_listing: OnceLock<BeforeListing>,
    root_error: OnceLock<FolderState>,
    first_error: OnceLock<FolderState>,
}

impl Finder {
    /// Takes an item from the listing of its folder. True for a folder to enter. An item at one of
    /// `mounts` is left out without a look at it.
    fn item(&self, item: &DirEntry, skip: &SkipRules, stat: Stat, mounts: &[PathBuf]) -> bool {
        if self.shared.is_stopped() {
            return false;
        }
        self.shared.sign_of_life();
        // Before `metadata`, which a disk that does not answer would block for ever.
        if mounts.iter().any(|mount| mount == item.path()) {
            return false;
        }
        let metadata = match item.metadata() {
            Ok(metadata) => metadata,
            Err(error) => {
                self.failed(error, stat);
                return false;
            }
        };
        let rule = skip.rule(&(stat.item)(item.path(), &metadata));
        if rule.is_none_or(SkipRule::keeps_entry) {
            self.found(Found::new(item.path().to_path_buf(), &metadata, rule));
        }
        let enters = rule.is_none() && metadata.is_dir();
        // Here and not at the listing by the crate: between the two the folder waits in a queue,
        // for as long as other folders are read.
        if enters && self.is_guarded(item.path()) {
            self.before_listing(item.path());
        }
        enters
    }

    fn before_listing(&self, folder: &Path) {
        if let Some(before_listing) = self.before_listing.get() {
            before_listing(folder);
        }
    }

    fn is_guarded(&self, folder: &Path) -> bool {
        let mut guarded = self.shared.guarded.get().into_iter().flatten();
        guarded.any(|(guarded, _)| guarded == folder)
    }

    fn found(&self, found: Found) {
        self.shared.entries.fetch_add(1, Ordering::Relaxed);
        let full = {
            let mut batch = self.batch.lock().unwrap_or_else(PoisonError::into_inner);
            batch.push(found);
            if batch.len() < BATCH {
                return;
            }
            std::mem::replace(&mut *batch, Vec::with_capacity(BATCH))
        };
        self.send(Message::Batch(full));
    }

    fn send(&self, message: Message) {
        // Nobody receives any more: the walk was dropped, or `wait` has returned.
        if self.sender.send(message).is_err() {
            self.shared.stop();
        }
    }

    fn failed(&self, error: ignore::Error, stat: Stat) {
        let path = path_of(&error);
        let is_root = path == Some(&self.root);
        let mut guarded = self.shared.guarded.get().into_iter().flatten();
        let guarded = guarded.find(|(folder, _)| path == Some(folder));
        let error = error
            .into_io_error()
            .unwrap_or_else(|| io::ErrorKind::Other.into());
        if is_root {
            self.root_failed(FolderState::of_error(&error));
            return;
        }
        if let Some((_, is_refused)) = guarded
            && (stat.is_refused)(&error)
        {
            is_refused.store(true, Ordering::Relaxed);
        }
        // First, because Windows has codes for a lost share that are `NotFound` too.
        if roots::is_connection_lost(&error) {
            self.shared.lost.fetch_add(1, Ordering::Relaxed);
        } else if error.kind() != io::ErrorKind::NotFound {
            self.shared.unreadable.fetch_add(1, Ordering::Relaxed);
        } else {
            return;
        }
        self.first_error
            .get_or_init(|| FolderState::of_error(&error));
    }

    /// The first call counts.
    fn root_failed(&self, state: FolderState) {
        self.root_error.get_or_init(|| state);
    }

    fn end(&self) {
        let rest = std::mem::take(&mut *self.batch.lock().unwrap_or_else(PoisonError::into_inner));
        self.send(Message::Batch(rest));
        self.send(Message::End {
            root_error: self.root_error.get().cloned(),
            first_error: self.first_error.get().cloned(),
        });
    }
}

/// The path an error is about. For a listing that breaks off it is the listed folder.
fn path_of(error: &ignore::Error) -> Option<&Path> {
    match error {
        ignore::Error::WithPath { path, .. } => Some(path),
        ignore::Error::WithDepth { err, .. } => path_of(err),
        _ => None,
    }
}

/// Walks through the root of `finder` until everything is read or the walk is stopped.
///
/// What protects from a download is the cloud flag, looked at here for the root and in the filter
/// for each folder below, before it is read. The policy of [`forbid_downloads`] is only a second guard: a thread of the crate can set
/// it no earlier than after its first listing.
fn read_folders(finder: &Arc<Finder>, skip: SkipRules, stat: Stat, guarded: &[PathBuf]) {
    let device = match (stat.root)(&finder.root) {
        Ok(root) if root.cloud_only => return finder.root_failed(FolderState::NotDownloaded),
        Ok(root) => root.device,
        Err(error) => return finder.root_failed(FolderState::of_error(&error)),
    };
    if let Some(device) = device {
        let _ = finder.shared.device.set(device);
    }
    let real = std::fs::canonicalize(&finder.root).unwrap_or_else(|_| finder.root.clone());
    let mounts = roots::mounts_below(&(stat.mounts)(), &real, &finder.root);
    let guarded = guarded_in(&finder.root, &real, guarded).into_iter();
    let guarded = guarded.map(|folder| (folder, AtomicBool::new(false)));
    let _ = finder.shared.guarded.set(guarded.collect());
    let filter = {
        let finder = finder.clone();
        move |item: &DirEntry| finder.item(item, &skip, stat, &mounts)
    };
    finder.before_listing(&finder.root);
    WalkBuilder::new(&finder.root)
        // Hidden items are left to `SkipRules`: the crate would log their paths.
        .standard_filters(false)
        .follow_links(false)
        .threads(THREADS)
        // Unused, but without it the crate looks up and logs the current folder.
        .current_dir(&finder.root)
        .filter_entry(filter)
        .build_parallel()
        .run(|| {
            let mut is_first = true;
            // Called for each folder after its listing, and for errors; files end in the filter.
            Box::new(move |folder| {
                if std::mem::take(&mut is_first) {
                    forbid_downloads();
                }
                finder.shared.sign_of_life();
                if let Err(error) = folder {
                    finder.failed(error, stat);
                }
                if finder.shared.is_stopped() || finder.root_error.get().is_some() {
                    WalkState::Quit
                } else {
                    WalkState::Continue
                }
            })
        });
    if finder.shared.is_stopped() {
        return;
    }
    // After an unmount every item below is just not found, and the empty mount point is left.
    if (stat.root)(&finder.root).is_ok_and(|root| root.device != device) {
        finder.root_failed(FolderState::NotConnected);
    }
    // The crate gives no error for a root that went away after its listing or is a file.
    if let Err(error) = std::fs::read_dir(&finder.root).and_then(|mut list| list.next().transpose())
    {
        finder.root_failed(FolderState::of_error(&error));
    }
}

/// Those of `guarded` strictly below `root`, whose real path is `real`, spelled as the walk spells
/// them. They may come with links in them, as a home folder that is a link gives them.
fn guarded_in(root: &Path, real: &Path, guarded: &[PathBuf]) -> Vec<PathBuf> {
    let below = |folder| {
        [real, root]
            .into_iter()
            .find_map(|from| roots::mounts_below(std::slice::from_ref(folder), from, root).pop())
    };
    guarded.iter().filter_map(below).collect()
}

/// For the calling thread. Only macOS has this policy, and the walk is safe without it.
pub(super) fn forbid_downloads() {
    let _ = toolcrab_platform::forbid_downloads_on_this_thread();
}

#[cfg(test)]
mod tests {
    use std::fs::{create_dir_all, write};
    use std::sync::mpsc::channel;

    use toolcrab_core::testing::TempDir;

    use super::super::kind::FileKind;
    use super::super::skip::Os;
    use super::*;

    /// For walks that answer: a slow machine must not turn into a silent one.
    const LONG: Duration = Duration::from_secs(600);

    /// A tree of empty files; a path that ends in `/` is a folder.
    fn tree(name: &str, paths: &[&str]) -> TempDir {
        let dir = TempDir::new(name);
        for path in paths {
            let full = dir.join(path);
            if path.ends_with('/') {
                create_dir_all(full).unwrap();
            } else {
                create_dir_all(full.parent().unwrap()).unwrap();
                write(full, "").unwrap();
            }
        }
        dir
    }

    /// With the rules of macOS, which has the most, on every system.
    fn start(path: &Path, room: usize) -> Walk {
        let root = Root {
            chosen: path.into(),
            path: path.into(),
            network: false,
            skip: SkipRules::new(Os::Mac, None),
        };
        Walk::start(&root, room, Vec::new(), Arc::new(|_| {})).unwrap()
    }

    fn walk(path: &Path, room: usize) -> Outcome {
        start(path, room).wait(Some(LONG), LONG)
    }

    /// The part and the number of unreadable items.
    #[track_caller]
    fn done(outcome: Outcome) -> (RootFiles, usize) {
        match outcome {
            Outcome::Done {
                files, unreadable, ..
            } => (files, unreadable),
            other => panic!("{other:?}"),
        }
    }

    #[track_caller]
    fn state(outcome: Outcome) -> FolderState {
        match outcome {
            Outcome::Failed(state) => state,
            other => panic!("{other:?}"),
        }
    }

    /// The sorted paths below the root, with `/` between the names.
    fn below(files: &RootFiles) -> Vec<String> {
        let mut paths: Vec<_> = files
            .entries()
            .map(|entry| {
                let path = entry.path();
                let below = path.strip_prefix(files.root()).unwrap();
                below.to_str().unwrap().replace('\\', "/")
            })
            .collect();
        paths.sort();
        paths
    }

    #[track_caller]
    fn until(what: &str, holds: impl Fn() -> bool) {
        let started = Instant::now();
        while !holds() {
            assert!(started.elapsed() < Duration::from_secs(60), "never: {what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[track_caller]
    fn ends(control: &WalkControl) {
        until("the threads end", || control.has_ended());
    }

    fn found(path: PathBuf) -> Found {
        Found {
            path,
            modified: None,
            created: None,
            size: 0,
            kind: FileKind::Folder,
            is_package: false,
            cloud_only: false,
        }
    }

    fn error_at(path: &Path, depth: usize, error: impl Into<io::Error>) -> ignore::Error {
        ignore::Error::WithDepth {
            depth,
            err: Box::new(ignore::Error::WithPath {
                path: path.into(),
                err: Box::new(ignore::Error::Io(error.into())),
            }),
        }
    }

    /// Reads errors as macOS gives them, on every system.
    pub(super) const MAC: Stat = Stat {
        is_refused: |error| FolderState::of_error_on(Os::Mac, error) == FolderState::PrivacyRefused,
        ..Stat::REAL
    };

    /// The error of a listing that the privacy settings of macOS refuse.
    pub(super) fn refused_at(path: &Path) -> ignore::Error {
        const EPERM: i32 = 1;
        error_at(path, 1, io::Error::from_raw_os_error(EPERM))
    }

    /// Walks through `root` and then fails for the folders `refused` as macOS refuses them.
    fn walk_refused(root: &Path, guarded: Vec<PathBuf>, refused: Vec<PathBuf>) -> Outcome {
        let walk = Walk::start_with(root.into(), 100, move |finder| {
            read_folders(finder, SkipRules::new(Os::Mac, None), MAC, &guarded);
            for path in refused {
                finder.failed(refused_at(&path), MAC);
            }
        });
        walk.unwrap().wait(Some(LONG), LONG)
    }

    #[track_caller]
    fn refused(outcome: Outcome) -> Vec<PathBuf> {
        match outcome {
            Outcome::Done { refused, .. } => refused,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_refused_guarded_folder_is_told_and_the_others_are_read() {
        let dir = tree("walk-guarded", &["Desktop/", "other/a.txt"]);
        let desktop = dir.join("Desktop");
        // As the system names it, and through a link or in another spelling.
        for guarded in [&desktop, &std::fs::canonicalize(&desktop).unwrap()] {
            let run = || walk_refused(&dir, vec![guarded.clone()], vec![desktop.clone()]);
            assert_eq!(refused(run()), std::slice::from_ref(&desktop));
            let (files, unreadable) = done(run());
            assert_eq!(below(&files), ["Desktop", "other", "other/a.txt"]);
            assert_eq!(unreadable, 1);
        }
        let allowed = walk_refused(&dir, vec![desktop], vec![]);
        assert!(refused(allowed).is_empty());
    }

    #[test]
    fn a_refused_folder_that_is_not_guarded_is_only_counted() {
        let dir = tree("walk-unguarded", &["Desktop/in/", "other/"]);
        let guarded = vec![dir.join("Desktop"), dir.path().into()];
        let fails = vec![dir.join("other"), dir.join("Desktop/in")];
        let run = || walk_refused(&dir, guarded.clone(), fails.clone());
        assert_eq!(done(run()).1, 2);
        assert!(refused(run()).is_empty());
    }

    #[test]
    fn refused_folders_come_in_the_guarded_order_and_once() {
        let dir = tree("walk-guarded-order", &["a/", "b/", "c/"]);
        let [a, b, c] = ["a", "b", "c"].map(|name| dir.join(name));
        let guarded = vec![c.clone(), b, a.clone()];
        let outcome = walk_refused(&dir, guarded, vec![a.clone(), c.clone(), a.clone()]);
        assert_eq!(refused(outcome), [c, a]);
    }

    #[cfg(unix)]
    #[test]
    fn a_listing_that_fails_is_told_with_the_path_of_its_folder() {
        use toolcrab_core::testing::set_mode;

        let dir = tree("walk-guarded-real", &["Desktop/x", "other/a.txt"]);
        let desktop = dir.join("Desktop");
        // A test cannot make a folder that the privacy settings refuse.
        let stat = Stat {
            is_refused: |error| error.kind() == io::ErrorKind::PermissionDenied,
            ..Stat::REAL
        };
        let guarded = vec![std::fs::canonicalize(&desktop).unwrap()];
        set_mode(&desktop, 0o000);
        let is_root_user = std::fs::read_dir(&desktop).is_ok();
        let walk = Walk::start_with(dir.path().into(), 100, move |finder| {
            read_folders(finder, SkipRules::new(Os::Mac, None), stat, &guarded);
        });
        let outcome = walk.unwrap().wait(Some(LONG), LONG);
        set_mode(&desktop, 0o755);
        if !is_root_user {
            assert_eq!(refused(outcome), [desktop]);
        }
    }

    #[test]
    fn lists_nested_folders_with_exact_paths() {
        let dir = tree("walk-nested", &["a.txt", "b/c/Счёт.pdf", "b/d.txt", "e/"]);
        write(dir.join("a.txt"), "12345").unwrap();
        let (files, unreadable) = done(walk(&dir, 100));
        assert_eq!(
            below(&files),
            ["a.txt", "b", "b/c", "b/c/Счёт.pdf", "b/d.txt", "e"]
        );
        assert_eq!(files.root(), dir.path());
        assert!(!files.is_cut());
        assert_eq!(unreadable, 0);
        let entry = |name| files.entries().find(|entry| entry.text() == name).unwrap();
        assert_eq!(entry("a.txt").size(), Some(5));
        assert!(entry("a.txt").modified().is_some());
        assert!(entry("b").is_folder());
    }

    #[test]
    fn the_rules_hold_and_no_ignore_file_does() {
        let dir = tree(
            "walk-rules",
            &[
                ".git/config",
                ".hidden",
                "node_modules/x.js",
                "rust/Cargo.toml",
                "rust/target/debug.txt",
                "other/target/kept.txt",
                "Some.app/Contents/Info.plist",
                "ignored.txt",
            ],
        );
        for name in [".gitignore", ".ignore"] {
            write(dir.join(name), "ignored.txt").unwrap();
        }
        let (files, _) = done(walk(&dir, 100));
        assert_eq!(
            below(&files),
            [
                "Some.app",
                "ignored.txt",
                "other",
                "other/target",
                "other/target/kept.txt",
                "rust",
                "rust/Cargo.toml",
            ]
        );
        let app = files.entries().find(|entry| entry.is_package()).unwrap();
        assert_eq!(app.text(), "Some.app");
    }

    #[cfg(unix)]
    #[test]
    fn links_are_rows_and_are_not_followed() {
        use toolcrab_core::testing::symlink;

        let outside = tree("walk-links-outside", &["secret.txt"]);
        let dir = tree("walk-links", &["a/file.txt"]);
        symlink(outside.path(), dir.join("folder-link"));
        symlink(outside.join("secret.txt"), dir.join("file-link"));
        symlink(dir.path(), dir.join("a/cycle"));
        let (files, unreadable) = done(walk(&dir, 100));
        assert_eq!(
            below(&files),
            ["a", "a/cycle", "a/file.txt", "file-link", "folder-link"]
        );
        assert_eq!(files.entries().filter(|entry| entry.is_folder()).count(), 1);
        assert_eq!(unreadable, 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_refused_folder_is_never_listed() {
        use toolcrab_core::testing::set_mode;

        // No folder of a test can be cloud-only or carry the mark on every system.
        let stat = Stat {
            item: |path, metadata| Facts {
                cloud_only: path.ends_with("cloud"),
                marked_hidden: path.ends_with("marked"),
                ..Facts::listed(path, metadata)
            },
            ..Stat::REAL
        };
        let everywhere = [".git", "node_modules", "target", "cloud", "marked"];
        for (os, own, entries) in [
            (
                Os::Mac,
                &["Some.app", "All.photoslibrary", "Library"][..],
                &["All.photoslibrary", "Cargo.toml", "Some.app", "cloud"][..],
            ),
            (Os::Linux, &["snap"], &["Cargo.toml", "cloud"]),
        ] {
            let dir = tree("walk-refused", &["Cargo.toml", "plain/"]);
            let refused: Vec<_> = (everywhere.iter().chain(own))
                .map(|name| dir.join(name))
                .collect();
            for folder in &refused {
                create_dir_all(folder).unwrap();
            }
            let set_all = |mode| refused.iter().for_each(|folder| set_mode(folder, mode));
            let walk = || {
                let skip = SkipRules::new(os, Some(dir.path().into()));
                start_stat(&dir, skip, stat).wait(Some(LONG), LONG)
            };
            set_all(0o000);
            let without_plain = walk();
            set_mode(&dir.join("plain"), 0o000);
            let with_plain = walk();
            set_all(0o755);
            set_mode(&dir.join("plain"), 0o755);

            assert_eq!(done(without_plain).1, 0, "{os:?}");
            // Listing a folder without rights does show.
            let (files, unreadable) = done(with_plain);
            assert_eq!(unreadable, 1, "{os:?}");
            assert_eq!(below(&files), [entries, &["plain"]].concat(), "{os:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_root_without_rights_fails() {
        use toolcrab_core::testing::set_mode;

        let dir = tree("walk-no-rights", &["root/a.txt"]);
        let root = dir.join("root");
        // Without the right to list, and with only that one.
        for mode in [0o000, 0o444] {
            set_mode(&root, mode);
            let outcome = walk(&root, 100);
            set_mode(&root, 0o755);
            assert_eq!(state(outcome), FolderState::NoRights, "{mode:o}");
        }
    }

    #[test]
    fn a_missing_root_and_a_file_fail_and_an_empty_root_does_not() {
        let dir = tree("walk-roots", &["file.txt", "empty/"]);
        assert_eq!(
            state(walk(&dir.join("missing"), 100)),
            FolderState::NotConnected
        );
        assert_eq!(
            state(walk(&dir.join("file.txt"), 100)),
            FolderState::NotAFolder
        );
        let walk = start(&dir.join("empty"), 100);
        let control = walk.control();
        let (files, unreadable) = done(walk.wait(Some(LONG), LONG));
        assert!(files.is_empty() && !files.is_cut());
        assert_eq!(unreadable, 0);
        assert!(control.shared.last_sign().is_some());
    }

    #[test]
    fn a_root_that_goes_away_during_the_walk_fails() {
        let dir = tree("walk-gone", &["root/a.txt"]);
        let root = dir.join("root");
        let walk = Walk::start_with(root.clone(), 100, |finder| {
            finder.found(found(finder.root.join("a.txt")));
            std::fs::remove_dir_all(&finder.root).unwrap();
            read_folders(finder, SkipRules::new(Os::Mac, None), Stat::REAL, &[]);
        });
        let outcome = walk.unwrap().wait(Some(LONG), LONG);
        assert_eq!(state(outcome), FolderState::NotConnected);
    }

    #[test]
    fn errors_are_told_apart_by_the_folder_they_are_about() {
        let run = |entries: usize, path: &'static str, kind| {
            let walk = Walk::start_with("/r".into(), 100, move |finder| {
                for number in 0..entries {
                    finder.found(found(finder.root.join(number.to_string())));
                }
                // The crate gives the listing of the root that breaks off the depth 1.
                finder.failed(error_at(Path::new(path), 1, kind), Stat::REAL);
            });
            walk.unwrap().wait(Some(LONG), LONG)
        };
        use io::ErrorKind::{NotFound, PermissionDenied};
        assert_eq!(state(run(3, "/r", PermissionDenied)), FolderState::NoRights);
        assert_eq!(done(run(3, "/r/a", PermissionDenied)).1, 1);
        assert_eq!(
            state(run(0, "/r/a", PermissionDenied)),
            FolderState::NoRights
        );
        // Deleted between the listing and the look at it. That the whole disk went away shows in
        // its number.
        assert_eq!(done(run(0, "/r/a", NotFound)).1, 0);
    }

    #[test]
    fn a_lost_connection_below_the_root_is_counted_apart() {
        use io::ErrorKind::{InvalidFilename, InvalidInput, StaleNetworkFileHandle, TimedOut};

        for (kind, expected) in [
            (TimedOut, (1, 0)),
            (StaleNetworkFileHandle, (1, 0)),
            (InvalidInput, (0, 1)),
            (InvalidFilename, (0, 1)),
        ] {
            let run = |entries: usize| {
                let walk = Walk::start_with("/r".into(), 100, move |finder| {
                    for number in 0..entries {
                        finder.found(found(finder.root.join(number.to_string())));
                    }
                    finder.failed(error_at(Path::new("/r/a/b"), 2, kind), Stat::REAL);
                });
                walk.unwrap().wait(Some(LONG), LONG)
            };
            match run(3) {
                Outcome::Done {
                    files,
                    lost,
                    unreadable,
                    ..
                } => {
                    assert_eq!(files.len(), 3);
                    assert_eq!((lost, unreadable), expected, "{kind:?}");
                }
                other => panic!("{other:?}"),
            }
            assert_eq!(state(run(0)), FolderState::NotConnected, "{kind:?}");
        }
    }

    /// Walks through `root` with other answers about the metadata.
    fn start_stat(root: &Path, skip: SkipRules, stat: Stat) -> Walk {
        Walk::start_with(root.into(), 100, move |finder| {
            read_folders(finder, skip, stat, &[]);
        })
        .unwrap()
    }

    /// The mount points and the items looked at of all tests together. No folder of a test is
    /// below that of another, so they do not disturb each other.
    static MOUNTS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    static LOOKED_AT: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    /// Walks through `root` with `mount` in the mount table. Gives the paths found and those looked
    /// at, both below `root` and sorted.
    #[track_caller]
    fn walk_with_mount(root: &Path, mount: &Path) -> (Vec<String>, Vec<String>) {
        let real = std::fs::canonicalize(mount).unwrap();
        MOUNTS.lock().unwrap().push(real);
        let stat = Stat {
            item: |path, metadata| {
                LOOKED_AT.lock().unwrap().push(path.into());
                Facts::listed(path, metadata)
            },
            mounts: || MOUNTS.lock().unwrap().clone(),
            ..Stat::REAL
        };
        let walk = start_stat(root, SkipRules::new(Os::Mac, None), stat);
        let (files, lost) = match walk.wait(Some(LONG), LONG) {
            Outcome::Done {
                files,
                unreadable: 0,
                lost,
                ..
            } => (files, lost),
            other => panic!("{other:?}"),
        };
        assert_eq!(lost, 0);
        let mut looked_at: Vec<_> = (LOOKED_AT.lock().unwrap().iter())
            .filter_map(|path| path.strip_prefix(root).ok())
            .map(|path| path.to_str().unwrap().replace('\\', "/"))
            .collect();
        looked_at.sort();
        (below(&files), looked_at)
    }

    #[test]
    fn a_mount_that_can_go_away_is_never_looked_at() {
        let dir = tree("walk-mount", &["a/b.txt", "in/remote/x/y.txt", "in/z.txt"]);
        let (files, looked_at) = walk_with_mount(&dir, &dir.join("in/remote"));
        assert_eq!(looked_at, ["a", "a/b.txt", "in", "in/z.txt"]);
        assert_eq!(files, looked_at);
    }

    #[cfg(unix)]
    #[test]
    fn a_mount_is_known_below_a_root_chosen_through_a_link() {
        let dir = tree("walk-mount-link", &["real/root/remote/x", "real/root/z"]);
        toolcrab_core::testing::symlink(dir.join("real"), dir.join("link"));
        let root = dir.join("link/root");
        let (files, looked_at) = walk_with_mount(&root, &root.join("remote"));
        assert_eq!(looked_at, ["z"]);
        assert_eq!(files, looked_at);
    }

    #[test]
    fn a_root_that_is_a_mount_itself_is_read() {
        let dir = tree("walk-mount-root", &["a/b.txt"]);
        let (files, _) = walk_with_mount(&dir, &dir);
        assert_eq!(files, ["a", "a/b.txt"]);
    }

    #[test]
    fn a_root_that_is_on_another_disk_at_the_end_fails() {
        let dir = tree("walk-unmounted", &["a.txt"]);
        let run = |root| {
            let stat = Stat { root, ..Stat::REAL };
            start_stat(&dir, SkipRules::new(Os::Mac, None), stat).wait(Some(LONG), LONG)
        };
        static LOOKS: AtomicU64 = AtomicU64::new(0);
        let changing = run(|_| {
            Ok(RootStat {
                cloud_only: false,
                device: Some(LOOKS.fetch_add(1, Ordering::Relaxed)),
            })
        });
        assert_eq!(state(changing), FolderState::NotConnected);
        let same = run(|_| {
            Ok(RootStat {
                cloud_only: false,
                device: Some(7),
            })
        });
        assert!(matches!(
            same,
            Outcome::Done {
                device: Some(7),
                ..
            }
        ));
    }

    #[test]
    fn a_root_in_the_cloud_is_not_listed() {
        let dir = tree("walk-cloud-root", &["a.txt"]);
        let stat = Stat {
            root: |_| {
                Ok(RootStat {
                    cloud_only: true,
                    device: None,
                })
            },
            ..Stat::REAL
        };
        let walk = start_stat(&dir, SkipRules::new(Os::Mac, None), stat);
        let control = walk.control();
        let outcome = walk.wait(Some(LONG), LONG);
        ends(&control);
        assert_eq!(control.entries(), 0);
        assert_eq!(control.shared.last_sign(), None);
        assert_eq!(state(outcome), FolderState::NotDownloaded);
    }

    #[test]
    fn the_room_limit_cuts_only_what_does_not_fit() {
        let dir = tree("walk-room", &["a", "b", "c/d", "c/e"]);
        for (room, len, cut) in [(4, 4, true), (5, 5, false), (6, 5, false)] {
            let walk = start(&dir, room);
            let control = walk.control();
            let (files, _) = done(walk.wait(Some(LONG), LONG));
            assert_eq!((files.len(), files.is_cut()), (len, cut), "room {room}");
            ends(&control);
        }
    }

    #[test]
    fn a_cut_stops_a_walk_that_has_more() {
        let walk = endless();
        let control = walk.control();
        let (files, _) = done(walk.wait(Some(LONG), LONG));
        assert!(files.is_cut());
        assert_eq!(files.len(), 3 * BATCH);
        ends(&control);
    }

    /// Finds entries until it is stopped; there is room for three batches.
    fn endless() -> Walk {
        Walk::start_with("/r".into(), 3 * BATCH, |finder| {
            while !finder.shared.is_stopped() {
                finder.found(found("/r/a".into()));
            }
        })
        .unwrap()
    }

    #[test]
    fn a_tree_larger_than_the_channel_is_read_cancelled_and_dropped() {
        const FOLDERS: usize = 8;
        const FILES: usize = 1800;
        // What can be on the way when nobody receives.
        const { assert!(FOLDERS * FILES > (WAITING_BATCHES + THREADS + 1) * BATCH) };
        let dir = TempDir::new("walk-large");
        for folder in 0..FOLDERS {
            let folder = dir.join(folder.to_string());
            create_dir_all(&folder).unwrap();
            for file in 0..FILES {
                write(folder.join(file.to_string()), "").unwrap();
            }
        }
        let stuck_on_the_channel = || {
            let walk = start(&dir, usize::MAX);
            let control = walk.control();
            until("the channel is full", || {
                control.entries() > WAITING_BATCHES * BATCH
            });
            assert!(!control.has_ended());
            (walk, control)
        };

        let (walk, control) = stuck_on_the_channel();
        let (files, _) = done(walk.wait(Some(LONG), LONG));
        assert_eq!(files.len(), FOLDERS * (FILES + 1));
        assert_eq!(control.entries(), files.len());
        let mut paths = below(&files);
        paths.dedup();
        assert_eq!(paths.len(), files.len());
        ends(&control);

        let (walk, control) = stuck_on_the_channel();
        control.cancel();
        assert!(matches!(walk.wait(Some(LONG), LONG), Outcome::Cancelled));
        ends(&control);

        let (walk, control) = stuck_on_the_channel();
        drop(walk);
        ends(&control);
    }

    #[test]
    fn a_silent_root_does_not_hold_up_the_next_one() {
        for signs_first in [false, true] {
            let (gate, closed) = channel::<()>();
            let silent = Walk::start_with("/r".into(), 100, move |finder| {
                if signs_first {
                    finder.shared.sign_of_life();
                }
                let _ = closed.recv();
            })
            .unwrap();
            let control = silent.control();
            let first_sign = (!signs_first).then_some(Duration::ZERO);
            let outcome = silent.wait(first_sign.or(Some(LONG)), Duration::ZERO);
            assert_eq!(state(outcome), FolderState::NotAnswering);
            assert!(!control.has_ended());

            let dir = tree("walk-next", &["a.txt"]);
            assert_eq!(done(walk(&dir, 100)).0.len(), 1);

            assert!(!control.has_ended());
            drop(gate);
            ends(&control);
        }
    }

    /// Gives signs of life for `signs`, then nothing until the gate is dropped.
    fn start_signs(signs: Duration) -> (Walk, std::sync::mpsc::Sender<()>) {
        let (gate, closed) = channel::<()>();
        let walk = Walk::start_with("/r".into(), 100, move |finder| {
            let started = Instant::now();
            while started.elapsed() < signs {
                finder.shared.sign_of_life();
                std::thread::sleep(Duration::from_millis(20));
            }
            // An end of its own, so that a walk that is never given up fails the test.
            let _ = closed.recv_timeout(Duration::from_secs(60));
        });
        (walk.unwrap(), gate)
    }

    /// A hundred times the pause between two signs.
    const PATIENCE: Duration = Duration::from_secs(2);

    #[test]
    fn a_walk_may_take_longer_than_the_silence_it_is_allowed() {
        let (walk, gate) = start_signs(2 * PATIENCE);
        drop(gate);
        assert!(done(walk.wait(Some(LONG), PATIENCE)).0.is_empty());
    }

    #[test]
    fn the_silence_counts_from_the_last_sign() {
        let signs = PATIENCE / 2;
        let started = Instant::now();
        let (walk, _gate) = start_signs(signs);
        let outcome = walk.wait(Some(LONG), PATIENCE);
        assert_eq!(state(outcome), FolderState::NotAnswering);
        assert!(started.elapsed() >= signs + PATIENCE - Duration::from_millis(500));
    }

    #[test]
    fn without_a_first_limit_the_first_sign_may_take_any_time() {
        let walk = Walk::start_with("/r".into(), 100, |finder| {
            std::thread::sleep(3 * LOOK_AROUND);
            finder.found(found("/r/a".into()));
        });
        assert_eq!(done(walk.unwrap().wait(None, Duration::ZERO)).0.len(), 1);
    }

    #[test]
    fn a_cancel_does_not_wait_for_the_disk() {
        let (gate, closed) = channel::<()>();
        let walk = Walk::start_with("/r".into(), 100, move |_| {
            let _ = closed.recv();
        })
        .unwrap();
        let control = walk.control();
        let waiting = std::thread::spawn(move || walk.wait(None, LONG));
        control.cancel();
        assert!(matches!(waiting.join().unwrap(), Outcome::Cancelled));
        assert!(!control.has_ended());
        drop(gate);
        ends(&control);
    }

    #[test]
    fn a_walk_that_breaks_off_is_no_result() {
        let walk = Walk::start_with("/r".into(), 100, |finder| {
            finder.found(found("/r/a".into()));
            // A panic without its message in the test output.
            std::panic::resume_unwind(Box::new(()));
        });
        let outcome = walk.unwrap().wait(Some(LONG), LONG);
        assert_eq!(state(outcome), FolderState::NotAnswering);
    }
}
