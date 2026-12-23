//! The walk through one chosen folder: reads the listings on threads of its own and hands the
//! result over as one part of the index. No file is opened, and no log line holds a name.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ignore::{DirEntry, WalkBuilder, WalkState};

use super::roots::{FolderState, Root};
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
        /// From the start, with the time the user took to answer a privacy dialog.
        took: Duration,
    },
    Cancelled,
    /// The chosen folder itself could not be read, or does not answer: an older part of it stays
    /// good.
    Failed(FolderState),
}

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
    /// [`Walk::wait`] soon: the walk pauses when a few thousand entries wait. An error means that
    /// the system gave no thread.
    pub fn start(root: &Root, room: usize) -> io::Result<Self> {
        let skip = root.skip.clone();
        Self::start_with(root.path.clone(), room, |finder| {
            read_folders(finder, skip);
        })
    }

    /// [`Walk::start`] that runs `hold` on the walk's thread before it reads anything.
    #[cfg(test)]
    pub(super) fn start_held(
        root: &Root,
        room: usize,
        hold: impl FnOnce() + Send + 'static,
    ) -> io::Result<Self> {
        let skip = root.skip.clone();
        Self::start_with(root.path.clone(), room, |finder| {
            hold();
            read_folders(finder, skip);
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
            last_sign: AtomicU64::new(0),
        });
        let (sender, messages) = sync_channel(WAITING_BATCHES);
        let finder = Arc::new(Finder {
            shared: shared.clone(),
            root: root.clone(),
            batch: Mutex::default(),
            sender,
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

/// The side of the walk that reads the disk, shared by its threads.
struct Finder {
    shared: Arc<Shared>,
    root: PathBuf,
    batch: Mutex<Vec<Found>>,
    sender: SyncSender<Message>,
    root_error: OnceLock<FolderState>,
    first_error: OnceLock<FolderState>,
}

impl Finder {
    /// Takes an item from the listing of its folder. True for a folder to enter.
    fn item(&self, item: &DirEntry, skip: &SkipRules) -> bool {
        if self.shared.is_stopped() {
            return false;
        }
        self.shared.sign_of_life();
        let metadata = match item.metadata() {
            Ok(metadata) => metadata,
            Err(error) => {
                self.failed(error);
                return false;
            }
        };
        let rule = skip.rule(&Facts::listed(item.path(), &metadata));
        if rule.is_none_or(SkipRule::keeps_entry) {
            self.found(Found::new(item.path().to_path_buf(), &metadata, rule));
        }
        rule.is_none() && metadata.is_dir()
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

    fn failed(&self, error: ignore::Error) {
        let is_root = path_of(&error) == Some(&self.root);
        let error = error
            .into_io_error()
            .unwrap_or_else(|| io::ErrorKind::Other.into());
        if is_root {
            self.root_failed(&error);
        } else if error.kind() != io::ErrorKind::NotFound {
            self.shared.unreadable.fetch_add(1, Ordering::Relaxed);
            self.first_error
                .get_or_init(|| FolderState::of_error(&error));
        }
    }

    fn root_failed(&self, error: &io::Error) {
        self.root_error.get_or_init(|| FolderState::of_error(error));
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
/// What protects from a download is the cloud flag, looked at in the filter before a folder is
/// read. The policy of [`forbid_downloads`] is only a second guard: a thread of the crate can set
/// it no earlier than after its first listing.
fn read_folders(finder: &Arc<Finder>, skip: SkipRules) {
    let filter = {
        let finder = finder.clone();
        move |item: &DirEntry| finder.item(item, &skip)
    };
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
                    finder.failed(error);
                }
                if finder.shared.is_stopped() || finder.root_error.get().is_some() {
                    WalkState::Quit
                } else {
                    WalkState::Continue
                }
            })
        });
    // The crate gives no error for a root that went away after its listing or is a file.
    if !finder.shared.is_stopped()
        && let Err(error) =
            std::fs::read_dir(&finder.root).and_then(|mut list| list.next().transpose())
    {
        finder.root_failed(&error);
    }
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
        Walk::start(&root, room).unwrap()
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

    fn error_at(path: &Path, depth: usize, kind: io::ErrorKind) -> ignore::Error {
        ignore::Error::WithDepth {
            depth,
            err: Box::new(ignore::Error::WithPath {
                path: path.into(),
                err: Box::new(ignore::Error::Io(kind.into())),
            }),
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

        const REFUSED: [&str; 4] = [".git", "node_modules", "target", "Some.app"];
        let dir = tree(
            "walk-refused",
            &[
                ".git/",
                "node_modules/",
                "target/",
                "Cargo.toml",
                "Some.app/",
                "plain/",
            ],
        );
        let set_all = |mode| REFUSED.map(|name| set_mode(&dir.join(name), mode));
        set_all(0o000);
        let refused = walk(&dir, 100);
        set_mode(&dir.join("plain"), 0o000);
        let with_plain = walk(&dir, 100);
        set_all(0o755);
        set_mode(&dir.join("plain"), 0o755);

        assert_eq!(done(refused).1, 0);
        // Listing a folder without rights does show.
        let (files, unreadable) = done(with_plain);
        assert_eq!(unreadable, 1);
        assert_eq!(below(&files), ["Cargo.toml", "Some.app", "plain"]);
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
            read_folders(finder, SkipRules::new(Os::Mac, None));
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
                finder.failed(error_at(Path::new(path), 1, kind));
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
        // Deleted between the listing and the look at it.
        assert_eq!(done(run(0, "/r/a", NotFound)).1, 0);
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
