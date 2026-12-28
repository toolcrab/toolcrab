use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::UNIX_EPOCH;

use toolcrab_core::testing::{TempDir, capture_logs, logged};

use super::*;
use crate::service::launcher::tests::wait_for;

/// For tests in which every disk answers: a slow machine must not turn into a silent one.
const LONG: Duration = Duration::from_secs(600);
/// For tests in which one does not. The other folders of the test must answer within it too, on a
/// busy computer as well, and each folder that does not answer costs the test this long.
const SHORT: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(crate) struct World {
    /// Seconds since some start.
    pub clock: u64,
    /// The looks begun.
    pub looks: usize,
    /// The walks begun, by the name of the folder.
    pub walks: Vec<String>,
    /// While here, a look at the folder with this name that began does not end.
    pub stuck_looks: Vec<&'static str>,
    /// As `stuck_looks`, for walks: they stop before they read anything.
    pub stuck_walks: Vec<&'static str>,
    /// While here, the first listing of the guarded folder with this name does not end.
    pub stuck_listings: Vec<&'static str>,
    /// While here, a walk does not go on after the first listing of the folder with this name.
    pub stuck_after_listing: Vec<&'static str>,
    /// The first listings begun of guarded folders, by the name of the folder.
    pub listings: Vec<String>,
    /// The folders that a walk was about to list and that are done with it, by name.
    pub passed: Vec<String>,
    /// The walks that stand still now, by the name of the folder.
    pub standing: Vec<String>,
    pub unusable: Vec<(&'static str, FolderState)>,
    /// Of every folder.
    pub device: u64,
    /// The items that every walk loses because the connection breaks.
    pub lost: usize,
    /// While set, a plan that began does not end.
    pub stuck_plan: bool,
    /// The plans begun.
    pub plans: usize,
    /// While set, whoever asks for the time waits.
    pub stuck_clock: bool,
    /// How often the time was asked for.
    pub clock_reads: usize,
    pub home: Option<PathBuf>,
    pub guarded: Vec<PathBuf>,
    /// The folders whose listing the system refuses now.
    pub refused: Vec<PathBuf>,
}

/// The real disk with a clock, stuck folders and disk numbers of the test's own.
#[derive(Clone, Default)]
pub(crate) struct FakeDisk(Arc<(Mutex<World>, Condvar)>);

fn name(path: &Path) -> String {
    path.file_name().unwrap().to_str().unwrap().into()
}

impl FakeDisk {
    pub(crate) fn set(&self, change: impl FnOnce(&mut World)) {
        change(&mut self.0.0.lock().unwrap());
        self.0.1.notify_all();
    }

    pub(crate) fn get<R>(&self, read: impl FnOnce(&World) -> R) -> R {
        read(&self.0.0.lock().unwrap())
    }

    fn wait_while(&self, holds: impl Fn(&World) -> bool) {
        let world = self.0.0.lock().unwrap();
        drop(self.0.1.wait_while(world, |world| holds(world)).unwrap());
    }

    fn release(&self) {
        self.set(|world| {
            world.stuck_looks.clear();
            world.stuck_walks.clear();
            world.stuck_listings.clear();
            world.stuck_after_listing.clear();
            world.stuck_plan = false;
            world.stuck_clock = false;
        });
    }
}

impl Disk for FakeDisk {
    fn now(&self) -> SystemTime {
        self.set(|world| world.clock_reads += 1);
        self.wait_while(|world| world.stuck_clock);
        UNIX_EPOCH + Duration::from_secs(1_800_000_000 + self.get(|world| world.clock))
    }

    fn look(&self, chosen: &Path) -> Look {
        let name = name(chosen);
        self.set(|world| world.looks += 1);
        self.wait_while(|world| world.stuck_looks.contains(&name.as_str()));
        let unusable = self.get(|world| {
            let mut all = world.unusable.iter();
            all.find(|(folder, _)| *folder == name).cloned()
        });
        match unusable {
            Some((_, state)) => Look::Unusable(state),
            None => roots::look(chosen),
        }
    }

    fn plan(&self, chosen: &[(PathBuf, Look)]) -> Plan {
        self.set(|world| world.plans += 1);
        self.wait_while(|world| world.stuck_plan);
        roots::plan(chosen, self.get(|world| world.home.clone()).as_deref())
    }

    fn is_gone(&self, file: &Path, root: &Path, device: Option<u64>) -> bool {
        let name = name(root);
        self.wait_while(|world| world.stuck_looks.contains(&name.as_str()));
        let (is_unusable, now) = self.get(|world| {
            let mut all = world.unusable.iter();
            (all.any(|(folder, _)| *folder == name), world.device)
        });
        // The real disk is asked with its own number: that of the test stands for it.
        let real = std::fs::metadata(root)
            .ok()
            .and_then(|root| roots::device(&root));
        !is_unusable && device == Some(now) && RealDisk.is_gone(file, root, real)
    }

    fn guarded(&self) -> Vec<PathBuf> {
        self.get(|world| world.guarded.clone())
    }

    fn is_refused(&self, folder: &Path) -> bool {
        let name = name(folder);
        self.wait_while(|world| world.stuck_looks.contains(&name.as_str()));
        self.get(|world| world.refused.iter().any(|refused| refused == folder))
    }

    fn list_guarded(&self, folder: &Path) {
        let name = name(folder);
        self.set(|world| world.listings.push(name.clone()));
        self.wait_while(|world| world.stuck_listings.contains(&name.as_str()));
    }

    fn walk(&self, root: &Root, room: usize, before_listing: BeforeListing) -> io::Result<Walk> {
        let listed_on = self.clone();
        let before_listing = Arc::new(move |folder: &Path| {
            before_listing(folder);
            let name = self::name(folder);
            listed_on.set(|world| world.passed.push(name.clone()));
            listed_on.wait_while(|world| world.stuck_after_listing.contains(&name.as_str()));
        });
        let (disk, name) = (self.clone(), name(&root.path));
        self.set(|world| world.walks.push(name.clone()));
        Walk::start_held(root, room, self.guarded(), before_listing, move || {
            disk.set(|world| world.standing.push(name.clone()));
            disk.wait_while(|world| world.stuck_walks.contains(&name.as_str()));
            disk.set(|world| {
                let place = world.standing.iter().position(|other| *other == name);
                world.standing.remove(place.unwrap());
            });
            disk.get(|world| (world.device, world.lost, world.refused.clone()))
        })
    }
}

/// A service that counts every folder as quick to read, however slow the computer is.
pub(crate) fn quick_files(disk: FakeDisk) -> Files {
    Files {
        quick: Duration::MAX,
        ..Files::new(Box::new(disk))
    }
}

/// A service that counts no folder as quick to read, however fast the computer is.
pub(crate) fn slow_files(disk: FakeDisk) -> Files {
    Files {
        quick: Duration::ZERO,
        ..Files::new(Box::new(disk))
    }
}

/// Waits until the worker of `files` has done all it was asked for; then the counters of the disk
/// hold every look, plan and walk asked for before this call.
#[track_caller]
pub(crate) fn settle(files: &Files) {
    wait_for("the worker ends", || !lock(&files.inner).working);
}

struct Rig {
    files: Arc<Files>,
    disk: FakeDisk,
    dir: TempDir,
}

impl Rig {
    /// With empty files at `paths`; one that ends in `/` is a folder. Started, no folder chosen,
    /// and no folder counts as quick to read.
    fn new(name: &str, silence: Duration, paths: &[&str]) -> Self {
        let disk = FakeDisk::default();
        let files = Files {
            silence,
            quick: Duration::ZERO,
            ..Files::new(Box::new(disk.clone()))
        };
        let rig = Self {
            files: Arc::new(files),
            disk,
            dir: TempDir::new(name),
        };
        for path in paths {
            rig.add(path);
        }
        rig.files.start();
        rig
    }

    fn add(&self, path: &str) {
        let full = self.dir.join(path);
        if path.ends_with('/') {
            std::fs::create_dir_all(full).unwrap();
        } else {
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, "").unwrap();
        }
    }

    fn remove(&self, path: &str) {
        std::fs::remove_file(self.dir.join(path)).unwrap();
    }

    fn choose(&self, folders: &[&str]) {
        let folders = folders.iter().map(|folder| self.dir.join(folder));
        self.files.set_folders(true, folders.collect());
    }

    /// The service with nothing under way, to change its limits.
    #[track_caller]
    fn idle(&mut self) -> &mut Files {
        wait_for("all threads end", || {
            Arc::get_mut(&mut self.files).is_some()
        });
        Arc::get_mut(&mut self.files).unwrap()
    }

    /// Waits until the worker has nothing to do.
    #[track_caller]
    fn settle(&self) {
        settle(&self.files);
    }

    #[track_caller]
    fn read(&self, folders: &[&str]) {
        self.choose(folders);
        self.settle();
    }

    #[track_caller]
    fn refresh(&self) {
        self.files.refresh();
        self.settle();
    }

    #[track_caller]
    fn wait_standing(&self, folder: &str) {
        wait_for("the walk stands still", || {
            self.disk
                .get(|world| world.standing.iter().any(|name| name == folder))
        });
    }

    /// Waits until the threads of all walks are gone.
    #[track_caller]
    fn wait_no_walk(&self) {
        wait_for("the walks end", || {
            let inner = lock(&self.files.inner);
            inner.walks.values().all(|walk| walk.has_ended())
        });
    }

    fn standing(&self) -> usize {
        self.disk.get(|world| world.standing.len())
    }

    fn walks(&self) -> Vec<String> {
        self.disk.get(|world| world.walks.clone())
    }

    /// The walks begun since the last call.
    fn take_walks(&self) -> Vec<String> {
        let mut walks = Vec::new();
        self.disk
            .set(|world| walks = std::mem::take(&mut world.walks));
        walks
    }

    /// The names in the index, sorted.
    fn names(&self) -> Vec<String> {
        let index = self.files.index();
        let parts = index.parts().iter();
        let mut names: Vec<_> = parts
            .flat_map(|part| part.entries().map(|entry| entry.text().to_string()))
            .collect();
        names.sort();
        names
    }

    fn states(&self) -> Vec<FolderState> {
        let folders = self.files.folders().into_iter();
        folders.map(|folder| folder.state).collect()
    }

    /// Makes `folder` guarded and refused.
    fn refuse(&self, folder: &str) -> PathBuf {
        let folder = self.dir.join(folder);
        self.disk.set(|world| {
            world.guarded.push(folder.clone());
            world.refused.push(folder.clone());
        });
        folder
    }

    fn allow_all(&self) {
        self.disk.set(|world| world.refused.clear());
    }

    /// [`FolderStatus::refused`] of each chosen folder.
    fn refused(&self) -> Vec<Vec<PathBuf>> {
        let folders = self.files.folders().into_iter();
        folders.map(|folder| folder.refused).collect()
    }

    fn entries(&self) -> Vec<usize> {
        let folders = self.files.folders().into_iter();
        folders.map(|folder| folder.entries).collect()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.files.stop();
        self.disk.release();
    }
}

use FolderState::{
    Inside, NotAnswering, NotConnected, NotDownloaded, Reading as Reads, Ready, Stopped, Waiting,
};

#[test]
fn nothing_touches_the_disk_before_folders_are_chosen() {
    let rig = Rig::new("files-start", LONG, &["a/x"]);
    rig.files.refresh();
    rig.files.refresh_now();
    rig.files.set_folders(false, vec![rig.dir.join("a")]);
    rig.files.set_folders(true, vec![]);
    assert!(!lock(&rig.files.inner).working);
    assert_eq!(rig.disk.get(|world| world.looks), 0);
    assert!(rig.files.folders().is_empty() && rig.files.index().is_empty());

    rig.files.stop();
    rig.choose(&["a"]);
    assert!(!lock(&rig.files.inner).working);
    assert_eq!(rig.disk.get(|world| world.looks), 0);
}

#[test]
fn folders_are_read_one_after_another_and_told() {
    let rig = Rig::new("files-read", LONG, &["a/x", "a/y", "b/z"]);
    let signals = Arc::new(AtomicUsize::new(0));
    let counted = signals.clone();
    rig.files.on_change(move || {
        counted.fetch_add(1, Ordering::Relaxed);
    });
    rig.disk.set(|world| world.stuck_walks = vec!["a"]);
    rig.choose(&["a", "b", "a"]);
    rig.wait_standing("a");
    assert_eq!(rig.states(), [Reads, Waiting]);
    assert_eq!(rig.walks(), ["a"]);
    let before = signals.load(Ordering::Relaxed);
    rig.disk.release();
    rig.settle();
    assert_eq!(rig.states(), [Ready, Ready]);
    assert_eq!(rig.entries(), [2, 1]);
    assert_eq!(rig.names(), ["x", "y", "z"]);
    assert!(signals.load(Ordering::Relaxed) > before);
}

#[test]
fn the_same_and_inner_folders_have_no_files_of_their_own() {
    let rig = Rig::new("files-inside", LONG, &["a/in/x"]);
    rig.read(&["a/in"]);
    assert_eq!(rig.names(), ["x"]);
    rig.read(&["a/in", "a"]);
    assert_eq!(rig.states(), [Inside(rig.dir.join("a")), Ready]);
    assert_eq!(rig.entries(), [0, 2]);
    assert_eq!(rig.names(), ["in", "x"]);
    rig.take_walks();
    rig.disk
        .set(|world| world.unusable = vec![("a", NotConnected)]);
    rig.refresh();
    assert_eq!(rig.states(), [Inside(rig.dir.join("a")), NotConnected]);
    assert_eq!(rig.names(), ["in", "x"]);
    assert!(rig.walks().is_empty());
    rig.read(&["a/in"]);
    assert_eq!(rig.states(), [Ready]);
    assert_eq!(rig.names(), ["x"]);
}

#[cfg(unix)]
#[test]
fn a_folder_whose_link_breaks_gives_its_files_to_the_other_path() {
    let rig = Rig::new("files-link", LONG, &["a/x"]);
    toolcrab_core::testing::symlink(rig.dir.join("a"), rig.dir.join("link"));
    rig.read(&["link", "a"]);
    assert_eq!(
        rig.states(),
        [Ready, FolderState::SameAs(rig.dir.join("link"))]
    );
    rig.disk
        .set(|world| world.unusable = vec![("link", NotConnected)]);
    rig.refresh();
    assert_eq!(rig.states(), [NotConnected, Ready]);
    assert_eq!(rig.entries(), [0, 1]);
    assert_eq!(rig.names(), ["x"]);
}

#[test]
fn a_stop_during_a_walk_drops_its_result() {
    let rig = Rig::new("files-stop", LONG, &["a/x"]);
    rig.disk.set(|world| world.stuck_walks = vec!["a"]);
    rig.choose(&["a"]);
    rig.wait_standing("a");
    rig.files.stop();
    assert!(rig.files.folders().is_empty());
    rig.settle();
    assert_eq!(rig.standing(), 1);
    rig.disk.release();
    wait_for("the walk ends", || rig.standing() == 0);
    assert!(rig.files.index().is_empty() && rig.files.folders().is_empty());
}

#[test]
fn a_new_run_waits_for_the_walk_of_the_last_one() {
    let rig = Rig::new("files-restart", LONG, &["a/x", "b/y"]);
    rig.disk.set(|world| world.stuck_walks = vec!["a"]);
    rig.choose(&["a"]);
    rig.wait_standing("a");
    rig.files.stop();
    rig.files.start();
    rig.choose(&["a", "b"]);
    wait_for("the other folder", || rig.states() == [Waiting, Ready]);
    assert_eq!(rig.walks(), ["a", "b"]);
    assert_eq!(rig.standing(), 1);
    rig.disk.release();
    rig.settle();
    assert_eq!(rig.walks(), ["a", "b", "a"]);
    assert_eq!(rig.states(), [Ready, Ready]);
    assert_eq!(rig.names(), ["x", "y"]);
}

#[test]
fn a_dead_folder_does_not_hold_up_the_next_and_is_not_walked_twice() {
    let mut rig = Rig::new("files-dead", LONG, &["a/x", "b/y"]);
    rig.read(&["a", "b"]);
    rig.idle().silence = SHORT;
    rig.take_walks();
    rig.disk.set(|world| world.stuck_walks = vec!["a"]);
    rig.add("b/new");
    rig.files.refresh_now();
    rig.settle();
    assert_eq!(rig.states(), [NotAnswering, Ready]);
    assert_eq!(rig.names(), ["new", "x", "y"]);
    assert_eq!(rig.take_walks(), ["a", "b"]);

    rig.refresh();
    assert_eq!(rig.states(), [NotAnswering, Ready]);
    assert!(rig.take_walks().is_empty());

    rig.files.stop();
    rig.files.start();
    rig.read(&["a"]);
    assert_eq!(rig.states(), [NotAnswering]);
    assert!(rig.take_walks().is_empty());

    rig.disk.release();
    wait_for("the old walk ends", || rig.standing() == 0);
    rig.wait_no_walk();
    rig.idle().silence = LONG;
    rig.refresh();
    assert_eq!(rig.states(), [Ready]);
    assert_eq!(rig.take_walks(), ["a"]);
}

#[test]
fn a_stuck_look_is_not_answering_and_gets_no_second_thread() {
    let mut rig = Rig::new("files-look", LONG, &["a/x", "b/y"]);
    rig.read(&["a", "b"]);
    rig.idle().silence = SHORT;
    rig.disk.set(|world| {
        world.stuck_looks = vec!["a"];
        world.looks = 0;
    });
    rig.refresh();
    assert_eq!(rig.states(), [NotAnswering, Ready]);
    assert_eq!(rig.names(), ["x", "y"]);
    assert_eq!(rig.disk.get(|world| world.looks), 2);
    rig.refresh();
    rig.files.stop();
    rig.files.start();
    rig.read(&["a", "b"]);
    assert_eq!(rig.states(), [NotAnswering, Ready]);
    assert_eq!(rig.disk.get(|world| world.looks), 4);

    rig.disk.release();
    wait_for("the look ends", || {
        let inner = lock(&rig.files.inner);
        inner.looks.values().all(|look| look.answer.is_some())
    });
    rig.idle().silence = LONG;
    rig.refresh();
    assert_eq!(rig.states(), [Ready, Ready]);
}

#[test]
fn a_refresh_reads_what_is_old_and_a_forced_one_everything() {
    let rig = Rig::new("files-age", LONG, &["a/x"]);
    let at = |seconds: u64| {
        rig.disk.set(|world| world.clock = seconds);
        rig.refresh();
        assert_eq!(rig.states(), [Ready]);
        rig.take_walks().len()
    };
    let fresh = FRESH.as_secs();
    rig.disk.set(|world| world.clock = 1000);
    rig.read(&["a"]);
    assert_eq!(rig.take_walks().len(), 1);
    assert_eq!(at(1000 + fresh), 0);
    assert_eq!(at(1000 + fresh + 1), 1);
    assert_eq!(at(1000), 1);
    assert_eq!(at(1000), 0);
    rig.files.refresh_now();
    rig.settle();
    assert_eq!(rig.take_walks().len(), 1);
}

#[test]
fn a_quick_folder_is_read_on_every_refresh_from_its_first_reading() {
    let mut rig = Rig::new("files-quick", LONG, &["a/x"]);
    rig.idle().quick = Duration::MAX;
    rig.read(&["a"]);
    assert_eq!(rig.take_walks().len(), 1);
    rig.add("a/new");
    rig.refresh();
    assert_eq!(rig.take_walks().len(), 1);
    assert_eq!(rig.names(), ["new", "x"]);
}

#[test]
fn a_forced_refresh_reads_no_quick_folder_twice_that_is_being_read() {
    let mut rig = Rig::new("files-quick-forced", LONG, &["a/x", "b/y"]);
    rig.idle().quick = Duration::MAX;
    rig.read(&["a", "b"]);
    for (standing, asks) in [("a", 1), ("a", 3), ("b", 1)] {
        rig.take_walks();
        rig.disk.set(|world| world.stuck_walks = vec![standing]);
        rig.files.refresh_now();
        rig.wait_standing(standing);
        for _ in 0..asks {
            rig.files.refresh_now();
        }
        rig.disk.release();
        rig.settle();
        let expected: &[&str] = match standing {
            "a" => &["a", "b"],
            _ => &["a", "b", "a"],
        };
        assert_eq!(
            rig.take_walks(),
            expected,
            "{asks} while {standing} is read"
        );
        assert_eq!(rig.states(), [Ready, Ready]);
    }
}

#[test]
fn a_forced_refresh_does_not_undo_an_opening_during_the_reading_of_a_quick_folder() {
    let mut rig = Rig::new("files-quick-both", LONG, &["a/x"]);
    rig.idle().quick = Duration::MAX;
    rig.read(&["a"]);
    let asks: [fn(&Arc<Files>); 2] = [Files::refresh, Files::refresh_now];
    for order in [[0, 1], [1, 0]] {
        rig.take_walks();
        rig.disk.set(|world| world.stuck_walks = vec!["a"]);
        rig.files.refresh();
        rig.wait_standing("a");
        for ask in order {
            asks[ask](&rig.files);
        }
        rig.disk.release();
        rig.settle();
        assert_eq!(rig.take_walks(), ["a", "a"], "{order:?}");
    }
}

#[test]
fn a_forced_refresh_asked_before_a_stop_does_not_read_the_stopped_folder() {
    for (quick, age) in [
        (Duration::ZERO, 0),
        (Duration::MAX, 0),
        (Duration::ZERO, FRESH.as_secs() + 1),
    ] {
        let mut rig = Rig::new("files-forced-stopped", LONG, &["a/x"]);
        rig.idle().quick = quick;
        rig.read(&["a"]);
        rig.take_walks();
        rig.disk.set(|world| {
            world.clock += age;
            world.stuck_looks = vec!["a"];
        });
        rig.files.refresh_now();
        assert_eq!(rig.states(), [Waiting]);
        rig.files.stop_reading(&rig.dir.join("a"));
        rig.disk.release();
        rig.settle();
        assert!(rig.take_walks().is_empty(), "{quick:?}, {age} s old");
        assert_eq!(rig.states(), [Ready]);

        rig.files.refresh_now();
        rig.settle();
        assert_eq!(rig.take_walks(), ["a"], "asked for after the stop");
    }
}

#[test]
fn a_folder_whose_first_reading_was_slow_is_read_again_only_when_it_is_old() {
    let quick = Duration::from_millis(50);
    let mut rig = Rig::new("files-slow", LONG, &["a/x"]);
    rig.idle().quick = quick;
    rig.disk.set(|world| world.stuck_walks = vec!["a"]);
    rig.choose(&["a"]);
    rig.wait_standing("a");
    thread::sleep(quick);
    rig.disk.release();
    rig.settle();
    rig.take_walks();
    rig.refresh();
    assert!(rig.take_walks().is_empty());
    rig.disk.set(|world| world.clock = FRESH.as_secs() + 1);
    rig.refresh();
    assert_eq!(rig.take_walks().len(), 1);
}

#[test]
fn a_second_look_reads_a_slow_folder_that_was_not_read_just_now() {
    let rig = Rig::new("files-again", LONG, &["a/x"]);
    rig.read(&["a"]);
    rig.take_walks();
    rig.add("a/new");
    let just_read = JUST_READ.as_secs();
    for (clock, walks) in [(just_read, 0), (just_read + 1, 1), (just_read + 2, 0)] {
        rig.disk.set(|world| world.clock = clock);
        rig.refresh();
        assert!(rig.take_walks().is_empty(), "an opening does not read it");
        assert!(rig.files.look_again());
        rig.settle();
        assert_eq!(rig.take_walks().len(), walks, "after {clock} s");
        assert!(!rig.files.seen().is_looking_again);
    }
    assert_eq!(rig.names(), ["new", "x"]);
}

#[test]
fn a_second_look_reads_no_quick_folder_that_was_read_just_now() {
    let mut rig = Rig::new("files-again-quick", LONG, &["a/x"]);
    rig.idle().quick = Duration::MAX;
    rig.read(&["a"]);
    rig.take_walks();
    assert!(rig.files.look_again());
    rig.settle();
    assert!(rig.take_walks().is_empty());
}

#[test]
fn a_second_look_drops_no_folder_that_an_opening_has_queued() {
    let mut rig = Rig::new("files-again-queued", LONG, &["a/x", "b/y"]);
    rig.idle().quick = Duration::MAX;
    rig.read(&["a", "b"]);
    rig.take_walks();
    rig.disk.set(|world| world.stuck_walks = vec!["a"]);
    rig.files.refresh();
    rig.wait_standing("a");
    rig.add("b/new");
    assert!(rig.files.look_again());
    rig.disk.release();
    rig.settle();
    assert_eq!(rig.take_walks(), ["a", "b"]);
    assert_eq!(rig.names(), ["new", "x", "y"]);
}

#[test]
fn a_second_look_shows_no_reading_and_leaves_a_stopped_folder_stopped() {
    let rig = Rig::new("files-again-quiet", LONG, &["a/x", "b/y"]);
    rig.read(&["a"]);
    rig.disk.set(|world| world.stuck_walks = vec!["b"]);
    rig.choose(&["a", "b"]);
    rig.wait_standing("b");
    rig.files.stop_reading(&rig.dir.join("b"));
    rig.disk.release();
    rig.settle();
    rig.take_walks();
    rig.disk.set(|world| {
        world.clock = JUST_READ.as_secs() + 1;
        world.stuck_walks = vec!["a"];
    });
    assert!(rig.files.look_again());
    rig.wait_standing("a");
    assert_eq!(rig.states(), [Ready, Stopped]);
    assert!(rig.files.seen().is_looking_again);
    rig.disk.release();
    rig.settle();
    assert_eq!(rig.states(), [Ready, Stopped]);
    assert_eq!(rig.take_walks(), ["a"]);
}

#[test]
fn the_end_of_a_second_look_is_told_also_when_nothing_was_due() {
    let rig = Rig::new("files-again-end", LONG, &["a/x"]);
    assert!(!rig.files.look_again(), "no folder");
    rig.read(&["a"]);
    rig.take_walks();
    let ends = Arc::new(AtomicUsize::new(0));
    let (files, counted) = (Arc::downgrade(&rig.files), ends.clone());
    rig.files.on_change(move || {
        let is_over = |files: Arc<Files>| !files.seen().is_looking_again;
        counted.fetch_add(
            usize::from(files.upgrade().is_some_and(is_over)),
            Ordering::SeqCst,
        );
    });
    assert!(rig.files.look_again());
    rig.settle();
    assert!(rig.take_walks().is_empty());
    assert_eq!(ends.load(Ordering::SeqCst), 1);

    rig.disk.set(|world| world.stuck_plan = true);
    assert!(rig.files.look_again());
    rig.files.stop();
    assert!(!rig.files.seen().is_looking_again);
}

#[test]
fn a_second_look_asked_before_a_stop_does_not_read_the_stopped_folder() {
    let rig = Rig::new("files-again-stopped", LONG, &["a/x"]);
    rig.read(&["a"]);
    rig.disk.set(|world| {
        world.clock = JUST_READ.as_secs() + 1;
        world.stuck_walks = vec!["a"];
    });
    rig.files.refresh_now();
    rig.wait_standing("a");
    assert!(rig.files.look_again());
    rig.files.stop_reading(&rig.dir.join("a"));
    rig.take_walks();
    rig.disk.release();
    rig.settle();
    assert!(rig.take_walks().is_empty());
    assert!(!rig.files.seen().is_looking_again);
    assert_eq!(rig.states(), [Ready]);

    assert!(rig.files.look_again());
    rig.settle();
    assert_eq!(rig.take_walks(), ["a"]);
}

#[test]
fn the_end_of_a_second_look_is_told_once_also_after_a_panic() {
    for panics_always in [false, true] {
        let rig = Rig::new("files-again-panic", LONG, &["a/x"]);
        rig.read(&["a"]);
        let (signals, ends) = (AtomicUsize::new(0), Arc::new(AtomicUsize::new(0)));
        let (files, counted) = (Arc::downgrade(&rig.files), ends.clone());
        rig.files.on_change(move || {
            if thread::current().name() != Some("toolcrab-files") {
                return;
            }
            let is_over = |files: Arc<Files>| !files.seen().is_looking_again;
            if files.upgrade().is_some_and(is_over) {
                counted.fetch_add(1, Ordering::SeqCst);
            }
            let is_first = signals.fetch_add(1, Ordering::SeqCst) == 0;
            assert!(!is_first && !panics_always, "on purpose");
        });
        assert!(rig.files.look_again());
        wait_for("the end is told", || ends.load(Ordering::SeqCst) > 0);
        rig.settle();
        assert_eq!(ends.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn a_refresh_of_a_ready_folder_does_not_show() {
    let rig = Rig::new("files-quiet", LONG, &["a/x"]);
    rig.read(&["a"]);
    rig.disk.set(|world| {
        world.clock = FRESH.as_secs() + 1;
        world.stuck_walks = vec!["a"];
    });
    rig.files.refresh();
    rig.wait_standing("a");
    assert_eq!((rig.states(), rig.entries()), (vec![Ready], vec![1]));
    rig.files.refresh_now();
    assert_eq!((rig.states(), rig.entries()), (vec![Reads], vec![0]));
    rig.disk.release();
    rig.settle();
    assert_eq!(rig.states(), [Ready]);
    assert_eq!(rig.walks().len(), 2);
}

#[test]
fn a_stopped_first_reading_stays_stopped_until_it_is_asked_for() {
    let rig = Rig::new("files-stopped", LONG, &["a/x", "b/y"]);
    rig.disk.set(|world| world.stuck_walks = vec!["a"]);
    rig.choose(&["a", "b"]);
    rig.wait_standing("a");
    rig.files.stop_reading(&rig.dir.join("b"));
    rig.files.stop_reading(&rig.dir.join("a"));
    rig.settle();
    assert_eq!(rig.states(), [Stopped, Stopped]);
    rig.disk.release();
    rig.refresh();
    assert_eq!(rig.states(), [Stopped, Stopped]);
    assert!(rig.names().is_empty());
    assert_eq!(rig.take_walks(), ["a"]);

    rig.files.refresh_now();
    rig.settle();
    assert_eq!(rig.states(), [Ready, Ready]);
    rig.files.stop_reading(&rig.dir.join("a"));
    assert_eq!(rig.states(), [Ready, Ready]);

    rig.disk.set(|world| world.stuck_walks = vec!["a"]);
    rig.files.refresh_now();
    rig.wait_standing("a");
    rig.files.stop_reading(&rig.dir.join("a"));
    rig.settle();
    assert_eq!(rig.states(), [Ready, Ready]);
    assert_eq!(rig.names(), ["x", "y"]);
}

#[test]
fn a_removed_folder_and_off_drop_the_files_at_once() {
    let rig = Rig::new("files-removed", LONG, &["a/x", "b/y"]);
    rig.read(&["a", "b"]);
    rig.disk.set(|world| world.stuck_walks = vec!["a"]);
    rig.files.refresh_now();
    rig.wait_standing("a");
    rig.choose(&["b"]);
    assert_eq!(rig.names(), ["y"]);
    rig.settle();
    assert_eq!(rig.states(), [Ready]);

    rig.disk.release();
    rig.read(&["b", "a"]);
    assert_eq!(rig.names(), ["x", "y"]);
    rig.files.set_folders(false, vec![rig.dir.join("a")]);
    assert!(rig.files.index().is_empty() && rig.files.folders().is_empty());
    rig.settle();
    rig.read(&["a"]);
    assert_eq!(rig.names(), ["x"]);
}

type Told = Arc<Mutex<Vec<(Vec<PathBuf>, Vec<PathBuf>)>>>;

/// A rig, and what the hook for removed folders was given.
fn rig_told(name: &str, paths: &[&str]) -> (Rig, Told) {
    let mut rig = Rig::new(name, LONG, paths);
    let told = Told::default();
    let telling = told.clone();
    rig.idle().on_removed = Some(Box::new(move |removed, kept| {
        lock(&telling).push((removed, kept));
    }));
    (rig, told)
}

#[test]
fn a_removed_folder_is_told_at_once_whatever_the_others_do() {
    let (rig, told) = rig_told("files-told", &["a/x", "b/x", "c/x"]);
    let [a, b, c] = ["a", "b", "c"].map(|name| rig.dir.join(name));
    let take = || std::mem::take(&mut *lock(&told));
    rig.disk
        .set(|world| world.unusable = vec![("c", NotConnected)]);
    rig.read(&["a", "b", "c"]);
    assert_eq!(rig.states(), [Ready, Ready, NotConnected]);
    assert!(take().is_empty());
    rig.choose(&["b", "c"]);
    assert_eq!(take(), [(vec![a], vec![b.clone(), c.clone()])]);
    rig.files.set_folders(false, vec![b.clone(), c.clone()]);
    assert!(take().is_empty(), "off");
    rig.files.set_folders(false, vec![c.clone()]);
    assert_eq!(take(), [(vec![b], vec![c.clone()])], "while it is off");
    rig.files.set_folders(false, vec![]);
    assert_eq!(take(), [(vec![c], vec![])], "the last one");
}

#[test]
fn a_change_that_removes_no_folder_tells_none() {
    let (rig, told) = rig_told("files-not-told", &["a/x", "b/x"]);
    let [a, b] = ["a", "b"].map(|name| rig.dir.join(name));
    let with_slash = rig.dir.join("a/");
    rig.read(&["a", "b", "a"]);
    rig.files.set_folders(true, vec![b.clone(), a.clone()]);
    rig.files.set_folders(true, vec![b.clone(), with_slash]);
    rig.files.set_folders(false, vec![b.clone(), a.clone()]);
    rig.files.set_folders_unknown();
    assert!(rig.files.folders().is_empty());
    rig.files.stop();
    rig.files.set_folders_unknown();
    rig.files.start();
    assert!(lock(&told).is_empty());
    rig.files.set_folders(true, vec![a.clone()]);
    assert_eq!(*lock(&told), [(vec![b], vec![a])], "the last known list");
}

#[test]
fn a_folder_removed_while_the_feature_is_off_is_told_at_the_start() {
    let (rig, told) = rig_told("files-told-late", &["a/x", "b/x", "c/x"]);
    let [a, b, c] = ["a", "b", "c"].map(|name| rig.dir.join(name));
    rig.read(&["a", "b", "c"]);
    rig.files.stop();
    rig.choose(&["b", "c"]);
    rig.choose(&["c"]);
    rig.choose(&["b", "c"]);
    assert!(lock(&told).is_empty());
    rig.files.start();
    assert_eq!(*lock(&told), [(vec![a], vec![b, c])], "b was listed again");
    rig.files.stop();
    rig.files.start();
    assert_eq!(lock(&told).len(), 1, "told once");
}

#[cfg(unix)]
#[test]
fn a_link_is_told_with_its_target() {
    let (rig, told) = rig_told("files-told-link", &["a/x", "b/x"]);
    let [link, b] = ["link", "b"].map(|name| rig.dir.join(name));
    std::os::unix::fs::symlink(rig.dir.join("a"), &link).unwrap();
    let Look::Folder { path: target, .. } = roots::look(&link) else {
        panic!("the link leads to a folder");
    };
    rig.read(&["link", "b"]);
    rig.files.set_folders(false, vec![link.clone()]);
    rig.files.set_folders(false, vec![]);
    let both = vec![link, target];
    assert_eq!(*lock(&told), [(vec![b], both.clone()), (both, vec![])]);
}

#[test]
fn an_empty_path_in_the_list_stands_for_no_file() {
    let (rig, told) = rig_told("files-told-empty", &["a/x"]);
    let a = rig.dir.join("a");
    rig.files.set_folders(false, vec!["".into(), a.clone()]);
    rig.files.set_folders(false, vec![a.clone()]);
    assert_eq!(*lock(&told), [(vec![], vec![a])]);
}

#[test]
fn a_folder_that_cannot_be_used_keeps_its_files() {
    let rig = Rig::new("files-unusable", LONG, &["a/x"]);
    rig.read(&["a"]);
    for state in [NotConnected, NotDownloaded] {
        rig.disk
            .set(|world| world.unusable = vec![("a", state.clone())]);
        rig.refresh();
        assert_eq!((rig.states(), rig.entries()), (vec![state], vec![1]));
    }
    rig.take_walks();
    rig.disk.set(|world| world.unusable.clear());
    rig.refresh();
    assert_eq!(rig.states(), [Ready]);
    assert_eq!(rig.take_walks().len(), 1);
}

#[test]
fn a_file_is_deleted_only_when_its_folder_is_there_on_the_same_disk() {
    let rig = Rig::new("files-deleted", LONG, &["a/x", "a/y", "b/z"]);
    let (gone, there) = (rig.dir.join("a/x"), rig.dir.join("a/y"));
    rig.remove("a/x");
    assert!(!rig.files.is_deleted(&gone), "no folder is chosen");
    rig.add("a/x");
    rig.read(&["a"]);
    rig.remove("a/x");
    assert!(rig.files.is_deleted(&gone));
    assert!(!rig.files.is_deleted(&there));
    assert!(!rig.files.is_deleted(&rig.dir.join("b/none")), "not chosen");

    rig.disk.set(|world| world.device = 1);
    assert!(!rig.files.is_deleted(&gone));
    rig.disk.set(|world| world.device = 0);
    assert!(rig.files.is_deleted(&gone));

    std::fs::remove_dir_all(rig.dir.join("a")).unwrap();
    assert!(!rig.files.is_deleted(&gone));
    assert!(!rig.files.is_deleted(&there));
}

#[test]
fn a_file_of_an_inner_folder_is_deleted_only_when_that_one_is_there_too() {
    let rig = Rig::new("files-deleted-inner", LONG, &["a/node_modules/x", "a/y"]);
    rig.read(&["a", "a/node_modules"]);
    assert_eq!(rig.states(), [Ready, Ready]);
    let gone = rig.dir.join("a/node_modules/x");
    rig.remove("a/node_modules/x");
    assert!(rig.files.is_deleted(&gone));
    rig.disk
        .set(|world| world.unusable = vec![("node_modules", NotConnected)]);
    assert!(!rig.files.is_deleted(&gone));
}

#[cfg(unix)]
#[test]
fn a_link_that_leads_nowhere_is_no_deleted_file() {
    let rig = Rig::new("files-deleted-link", LONG, &["a/x"]);
    toolcrab_core::testing::symlink(rig.dir.join("away"), rig.dir.join("a/link"));
    rig.read(&["a"]);
    assert!(!rig.files.is_deleted(&rig.dir.join("a/link")));
}

#[test]
fn a_folder_that_does_not_answer_has_no_deleted_files_and_holds_nobody_up() {
    let rig = Rig::new("files-deleted-stuck", SHORT, &["a/x"]);
    rig.read(&["a"]);
    rig.remove("a/x");
    rig.disk.set(|world| world.stuck_looks = vec!["a"]);
    assert!(!rig.files.is_deleted(&rig.dir.join("a/x")));
    rig.disk.release();
    assert!(rig.files.is_deleted(&rig.dir.join("a/x")));
}

#[test]
fn other_rules_for_a_folder_mean_a_new_walk() {
    let rig = Rig::new("files-rules", LONG, &["a/x"]);
    rig.read(&["a"]);
    rig.refresh();
    assert_eq!(rig.take_walks().len(), 1);
    rig.disk.set(|world| world.home = Some(rig.dir.join("a")));
    rig.refresh();
    assert_eq!(rig.take_walks().len(), 1);
    rig.refresh();
    assert!(rig.take_walks().is_empty());
}

#[test]
fn an_empty_result_replaces_files_only_on_the_same_disk() {
    let rig = Rig::new("files-empty", LONG, &["a/x"]);
    rig.read(&["a"]);
    rig.remove("a/x");
    rig.disk.set(|world| world.device = 1);
    rig.files.refresh_now();
    rig.settle();
    assert_eq!(rig.states(), [NotConnected]);
    assert_eq!(rig.names(), ["x"]);

    rig.disk.set(|world| world.device = 0);
    rig.refresh();
    assert_eq!(rig.states(), [Ready]);
    assert!(rig.names().is_empty());

    rig.add("a/y");
    rig.disk.set(|world| world.device = 1);
    rig.files.refresh_now();
    rig.settle();
    assert_eq!(rig.names(), ["y"]);
}

#[cfg(unix)]
#[test]
fn an_unreadable_folder_keeps_its_files() {
    use toolcrab_core::testing::set_mode;

    let rig = Rig::new("files-unreadable", LONG, &["a/x"]);
    rig.read(&["a"]);
    let folder = rig.dir.join("a");
    set_mode(&folder, 0o444);
    rig.files.refresh_now();
    rig.settle();
    set_mode(&folder, 0o755);
    assert_eq!(rig.states(), [FolderState::NoRights]);
    assert_eq!(rig.names(), ["x"]);
}

#[test]
fn the_limit_holds_for_all_folders_together() {
    let mut rig = Rig::new("files-cap", LONG, &["a/1", "a/2", "b/3", "b/4", "b/5"]);
    rig.idle().cap = 4;
    rig.read(&["a", "b"]);
    assert_eq!(rig.entries(), [2, 2]);
    let cut = |rig: &Rig| -> Vec<bool> { rig.files.folders().iter().map(|f| f.cut).collect() };
    assert_eq!(cut(&rig), [false, true]);
    assert!(rig.files.index().is_cut());
    rig.take_walks();
    rig.refresh();
    assert!(rig.take_walks().is_empty());
    rig.read(&["b"]);
    assert_eq!((rig.entries(), cut(&rig)), (vec![3], vec![false]));
}

#[test]
fn only_the_first_reading_of_a_guarded_folder_waits_for_the_user() {
    let rig = Rig::new("files-dialog", SHORT, &["a/Documents/x"]);
    rig.disk.set(|world| {
        world.guarded = vec![rig.dir.join("a/Documents")];
        world.stuck_walks = vec!["a"];
    });
    rig.choose(&["a"]);
    rig.wait_standing("a");
    thread::sleep(SHORT + SHORT / 2);
    assert_eq!(rig.states(), [Reads]);
    rig.disk.release();
    rig.settle();
    assert_eq!(rig.states(), [Ready]);

    rig.disk.set(|world| world.stuck_walks = vec!["a"]);
    rig.files.refresh_now();
    rig.settle();
    assert_eq!(rig.states(), [NotAnswering]);
}

#[test]
fn a_refused_folder_below_a_chosen_one_is_told_until_it_is_allowed() {
    let rig = Rig::new("files-refused", LONG, &["home/Desktop/", "home/x"]);
    let desktop = rig.refuse("home/Desktop");
    rig.read(&["home"]);
    assert_eq!(rig.states(), [Ready]);
    assert_eq!(rig.refused(), [[desktop]]);
    assert_eq!(rig.names(), ["Desktop", "x"]);

    rig.allow_all();
    rig.files.refresh_now();
    rig.settle();
    assert_eq!(rig.states(), [Ready]);
    assert!(rig.refused().concat().is_empty());
}

#[test]
fn a_folder_that_was_allowed_is_read_at_the_next_look_and_only_then() {
    let rig = Rig::new("files-allowed", LONG, &["home/Desktop/", "home/Documents/"]);
    let desktop = rig.refuse("home/Desktop");
    rig.refuse("home/Documents");
    rig.read(&["home"]);
    assert_eq!(rig.take_walks(), ["home"]);
    rig.refresh();
    assert!(rig.take_walks().is_empty(), "still refused");

    rig.disk.set(|world| world.refused = vec![desktop.clone()]);
    rig.refresh();
    assert_eq!(rig.take_walks(), ["home"]);
    assert_eq!(rig.refused(), [[desktop]]);
    rig.refresh();
    assert!(rig.take_walks().is_empty(), "the other is still refused");
}

#[test]
fn refused_folders_stay_until_a_reading_ends_well_or_the_folder_is_chosen_anew() {
    let rig = Rig::new("files-refused-kept", LONG, &["home/Desktop/", "home/x"]);
    let desktop = rig.refuse("home/Desktop");
    rig.read(&["home"]);
    let told = [[desktop]];

    rig.allow_all();
    rig.disk.set(|world| world.stuck_walks = vec!["home"]);
    rig.files.refresh_now();
    rig.wait_standing("home");
    assert_eq!(rig.states(), [Reads]);
    assert_eq!(rig.refused(), told);
    rig.files.stop_reading(&rig.dir.join("home"));
    rig.disk.release();
    rig.settle();
    assert_eq!(rig.states(), [Ready]);
    assert_eq!(rig.refused(), told, "cancelled");

    rig.disk.set(|world| world.lost = 1);
    rig.files.refresh_now();
    rig.settle();
    assert_eq!(rig.states(), [NotConnected]);
    assert_eq!(rig.refused(), told, "failed");

    rig.disk.set(|world| world.stuck_walks = vec!["home"]);
    rig.choose(&[]);
    rig.choose(&["home"]);
    rig.wait_standing("home");
    assert!(rig.refused().concat().is_empty(), "chosen anew");
}

#[test]
fn a_refused_folder_that_is_chosen_too_is_told_with_the_outer_one() {
    let rig = Rig::new("files-refused-inside", LONG, &["home/Desktop/"]);
    let desktop = rig.refuse("home/Desktop");
    rig.read(&["home/Desktop", "home"]);
    assert_eq!(rig.states(), [Inside(rig.dir.join("home")), Ready]);
    assert_eq!(rig.refused(), [vec![], vec![desktop]]);
}

#[test]
fn a_folder_that_is_refused_itself_or_read_with_another_tells_no_folder_below() {
    let rig = Rig::new("files-refused-gate", LONG, &["disk/home/Desktop/"]);
    let desktop = rig.refuse("disk/home/Desktop");
    rig.read(&["disk/home"]);
    assert_eq!(rig.refused(), [[desktop]]);
    rig.disk
        .set(|world| world.unusable = vec![("home", FolderState::PrivacyRefused)]);
    rig.refresh();
    assert_eq!(rig.states(), [FolderState::PrivacyRefused]);
    assert!(rig.refused().concat().is_empty());

    rig.disk.set(|world| {
        world.unusable.clear();
        world.stuck_walks = vec!["disk"];
    });
    rig.refresh();
    rig.choose(&["disk/home", "disk"]);
    rig.wait_standing("disk");
    assert_eq!(rig.states(), [Inside(rig.dir.join("disk")), Reads]);
    assert_eq!(rig.names(), ["Desktop"]);
    assert!(rig.refused().concat().is_empty());
}

#[test]
fn a_refused_folder_that_does_not_answer_holds_nobody_up() {
    let mut rig = Rig::new("files-refused-stuck", LONG, &["home/Desktop/", "b/y"]);
    let desktop = rig.refuse("home/Desktop");
    rig.read(&["home", "b"]);
    rig.idle().silence = SHORT;
    rig.disk.set(|world| world.stuck_looks = vec!["Desktop"]);
    rig.refresh();
    assert_eq!(rig.states(), [NotAnswering, Ready]);
    assert_eq!(rig.refused(), [vec![desktop], vec![]]);
    assert_eq!(rig.names(), ["Desktop", "y"]);
}

#[test]
fn progress_is_told_at_a_limited_rate() {
    let mut rig = Rig::new("files-progress", LONG, &["a/"]);
    for number in 0..3000 {
        rig.add(&format!("a/{number}"));
    }
    let signals = Arc::new(AtomicUsize::new(0));
    let counted = signals.clone();
    rig.files.on_change(move || {
        counted.fetch_add(1, Ordering::Relaxed);
    });
    let started = Instant::now();
    rig.read(&["a"]);
    // The choice, the plan, the start and the end; the rest is progress.
    let progress = signals.load(Ordering::Relaxed).saturating_sub(4);
    let most = started.elapsed().as_millis() / PROGRESS.as_millis();
    assert!(progress as u128 <= most, "{progress} of {most}");
    assert_eq!(rig.entries(), [3000]);

    rig.idle().progress = Duration::ZERO;
    signals.store(0, Ordering::Relaxed);
    rig.files.refresh_now();
    rig.settle();
    assert!(signals.load(Ordering::Relaxed) > 4);
    signals.store(0, Ordering::Relaxed);
    rig.disk.set(|world| world.clock = FRESH.as_secs() + 1);
    rig.refresh();
    assert_eq!(signals.load(Ordering::Relaxed), 3);
}

#[test]
fn a_broken_connection_does_not_replace_older_files() {
    capture_logs();
    let rig = Rig::new("files-lost", LONG, &["a/x"]);
    rig.disk.set(|world| world.lost = 7);
    rig.read(&["a"]);
    assert_eq!((rig.states(), rig.names()), (vec![Ready], vec!["x".into()]));

    rig.add("a/new");
    rig.files.refresh_now();
    rig.settle();
    assert_eq!(rig.states(), [NotConnected]);
    assert_eq!((rig.names(), rig.entries()), (vec!["x".into()], vec![1]));

    rig.disk.set(|world| world.lost = 0);
    rig.refresh();
    assert_eq!(rig.states(), [Ready]);
    assert_eq!(rig.names(), ["new", "x"]);
    assert!(logged().iter().any(|line| line.contains("7 lost")));
}

#[test]
fn a_stuck_plan_holds_nobody_up_and_gets_no_second_thread() {
    let mut rig = Rig::new("files-plan", LONG, &["a/x", "b/y"]);
    rig.read(&["a"]);
    rig.idle().silence = SHORT;
    rig.disk.set(|world| {
        world.stuck_plan = true;
        world.plans = 0;
        world.walks.clear();
    });
    rig.read(&["a", "b"]);
    assert_eq!(rig.states(), [Ready, NotAnswering]);
    rig.files.refresh_now();
    rig.settle();
    assert_eq!(rig.states(), [NotAnswering, NotAnswering]);
    assert_eq!(rig.names(), ["x"]);
    rig.files.stop();
    rig.files.start();
    rig.read(&["a"]);
    assert_eq!(rig.states(), [NotAnswering]);
    assert_eq!(rig.disk.get(|world| world.plans), 1);
    assert!(rig.walks().is_empty());

    rig.disk.release();
    rig.idle().silence = LONG;
    rig.refresh();
    assert_eq!(rig.states(), [Ready]);
    assert_eq!(rig.names(), ["x"]);
}

#[test]
fn a_stuck_plan_does_not_part_an_inner_folder_from_the_outer_one() {
    let mut rig = Rig::new("files-plan-inside", LONG, &["a/in/x"]);
    rig.read(&["a/in", "a"]);
    rig.idle().silence = SHORT;
    rig.disk.set(|world| world.stuck_plan = true);
    rig.files.refresh_now();
    rig.settle();
    assert_eq!(rig.states(), [Inside(rig.dir.join("a")), NotAnswering]);

    rig.disk.release();
    rig.idle().silence = LONG;
    rig.disk
        .set(|world| world.unusable = vec![("a", NotConnected)]);
    rig.refresh();
    assert_eq!(rig.names(), ["in", "x"]);
}

#[test]
fn an_inner_folder_keeps_its_files_until_the_outer_one_is_read() {
    let rig = Rig::new("files-outer", LONG, &["a/in/x", "a/y"]);
    let outer = rig.dir.join("a");
    rig.read(&["a/in"]);
    rig.take_walks();
    rig.disk.set(|world| world.stuck_walks = vec!["a"]);
    rig.choose(&["a/in", "a"]);
    rig.wait_standing("a");
    assert_eq!(rig.states(), [Inside(outer.clone()), Reads]);
    assert_eq!((rig.names(), rig.entries()), (vec!["x".into()], vec![0, 0]));
    rig.files.stop_reading(&outer);
    rig.settle();
    rig.disk.release();
    rig.refresh();
    assert_eq!(rig.states(), [Inside(outer.clone()), Stopped]);
    assert_eq!(rig.names(), ["x"]);

    assert_eq!(rig.take_walks(), ["a"]);
    rig.read(&["a/in"]);
    assert_eq!((rig.states(), rig.entries()), (vec![Ready], vec![1]));
    rig.disk
        .set(|world| world.unusable = vec![("a", NotConnected)]);
    rig.read(&["a/in", "a"]);
    assert_eq!(rig.states(), [Ready, NotConnected]);
    assert_eq!(rig.names(), ["x"]);
    assert!(rig.take_walks().is_empty());

    rig.disk.set(|world| world.unusable.clear());
    rig.refresh();
    assert_eq!(rig.states(), [Inside(outer), Ready]);
    assert_eq!(rig.names(), ["in", "x", "y"]);
    assert_eq!(rig.take_walks(), ["a"]);
}

#[test]
fn files_that_the_outer_folder_replaces_take_no_room_from_it() {
    let mut rig = Rig::new("files-outer-cap", LONG, &["a/in/1", "a/in/2"]);
    rig.idle().cap = 3;
    rig.read(&["a/in"]);
    rig.read(&["a/in", "a"]);
    assert_eq!(rig.names(), ["1", "2", "in"]);
    assert!(!rig.files.index().is_cut());
}

#[test]
fn a_stopped_folder_stays_stopped_whatever_it_shows_in_between() {
    let rig = Rig::new("files-stopped-long", LONG, &["a/in/x"]);
    rig.disk.set(|world| world.stuck_walks = vec!["in"]);
    rig.choose(&["a/in"]);
    rig.wait_standing("in");
    rig.files.stop_reading(&rig.dir.join("a/in"));
    rig.settle();
    rig.disk.release();
    rig.take_walks();

    rig.disk
        .set(|world| world.unusable = vec![("in", NotConnected)]);
    rig.refresh();
    assert_eq!(rig.states(), [NotConnected]);
    rig.disk.set(|world| world.unusable.clear());
    rig.refresh();
    assert_eq!(rig.states(), [Stopped]);

    rig.disk
        .set(|world| world.unusable = vec![("a", NotConnected)]);
    rig.read(&["a/in", "a"]);
    assert_eq!(rig.states(), [Stopped, NotConnected]);
    rig.disk.set(|world| {
        world.unusable.clear();
        world.stuck_walks = vec!["a"];
    });
    rig.files.refresh();
    rig.wait_standing("a");
    assert_eq!(rig.states(), [Inside(rig.dir.join("a")), Reads]);
    rig.read(&["a/in"]);
    assert_eq!(rig.states(), [Stopped]);
    assert_eq!(rig.take_walks(), ["a"]);

    rig.files.refresh_now();
    rig.settle();
    assert_eq!(rig.states(), [Ready]);
    rig.disk.set(|world| world.stuck_walks = vec!["in"]);
    rig.read(&[]);
    rig.choose(&["a/in"]);
    rig.wait_standing("in");
    rig.files.stop_reading(&rig.dir.join("a/in"));
    rig.disk.release();
    rig.read(&[]);
    rig.read(&["a/in"]);
    assert_eq!(rig.states(), [Ready]);
}

#[cfg(unix)]
#[test]
fn a_link_that_leads_elsewhere_is_read_like_a_new_folder() {
    use toolcrab_core::testing::symlink;

    let rig = Rig::new("files-relink", LONG, &["a/x", "b/y"]);
    symlink(rig.dir.join("a"), rig.dir.join("link"));
    rig.read(&["link"]);
    rig.remove("link");
    symlink(rig.dir.join("b"), rig.dir.join("link"));
    rig.disk.set(|world| world.stuck_walks = vec!["b"]);
    rig.files.refresh();
    rig.wait_standing("b");
    assert_eq!((rig.states(), rig.entries()), (vec![Reads], vec![0]));
    rig.files.stop_reading(&rig.dir.join("link"));
    rig.settle();
    assert_eq!(rig.states(), [Stopped]);
    rig.disk.release();
    rig.files.refresh_now();
    rig.settle();
    assert_eq!(rig.names(), ["y"]);
}

#[test]
fn a_disk_that_came_after_the_look_is_the_one_the_files_are_from() {
    let rig = Rig::new("files-mounted", LONG, &["a/x"]);
    rig.disk.set(|world| world.stuck_walks = vec!["a"]);
    rig.choose(&["a"]);
    rig.wait_standing("a");
    rig.disk.set(|world| world.device = 1);
    rig.disk.release();
    rig.settle();
    assert_eq!(rig.names(), ["x"]);

    rig.remove("a/x");
    rig.disk.set(|world| world.device = 0);
    rig.files.refresh_now();
    rig.settle();
    assert_eq!(rig.states(), [NotConnected]);
    assert_eq!(rig.names(), ["x"]);
}

#[test]
fn a_panic_in_the_callback_does_not_end_the_reading_for_good() {
    // The signals of the worker: the plan, the start of the walk, its end.
    for (place, state) in [(1, Ready), (2, NotAnswering), (3, Ready)] {
        let rig = Rig::new("files-panic", LONG, &["a/x"]);
        let signals = AtomicUsize::new(0);
        rig.files.on_change(move || {
            if thread::current().name() == Some("toolcrab-files") {
                let number = signals.fetch_add(1, Ordering::Relaxed) + 1;
                assert_ne!(number, place, "on purpose");
            }
        });
        rig.read(&["a"]);
        assert_eq!(rig.states(), [state]);
        rig.wait_no_walk();
        rig.refresh();
        assert_eq!(rig.states(), [Ready]);
        assert_eq!(rig.names(), ["x"]);
    }
}

#[test]
fn a_result_nobody_wants_any_more_is_dropped() {
    for is_removed in [false, true] {
        let rig = Rig::new("files-late", LONG, &["a/x"]);
        rig.disk.set(|world| world.stuck_walks = vec!["a"]);
        rig.choose(&["a"]);
        rig.wait_standing("a");
        // The clock is asked after the end of the walk, before its result is taken over.
        rig.disk.set(|world| {
            world.stuck_clock = true;
            world.clock_reads = 0;
            world.stuck_walks.clear();
        });
        wait_for("the walk ends", || {
            rig.disk.get(|world| world.clock_reads > 0)
        });
        let expected: &[FolderState] = if is_removed {
            rig.choose(&[]);
            &[]
        } else {
            rig.files.stop_reading(&rig.dir.join("a"));
            &[Stopped]
        };
        rig.disk.release();
        rig.settle();
        assert_eq!(rig.states(), expected);
        assert!(rig.names().is_empty());
    }
}

#[test]
fn no_name_and_no_path_is_logged() {
    capture_logs();
    let rig = Rig::new("files-log", LONG, &["Verysecret/Topsecret", "Alsosecret/x"]);
    rig.read(&["Verysecret", "Alsosecret"]);
    rig.disk.set(|world| world.stuck_walks = vec!["Verysecret"]);
    rig.files.refresh_now();
    rig.wait_standing("Verysecret");
    std::fs::remove_dir_all(rig.dir.join("Verysecret")).unwrap();
    rig.disk.release();
    rig.settle();
    assert_eq!(rig.states(), [NotConnected, Ready]);
    let lines = logged();
    for expected in ["read a chosen folder: ", "could not be read: NotConnected"] {
        assert!(lines.iter().any(|line| line.contains(expected)));
    }
    let dir = name(&rig.dir);
    for secret in ["secret", &dir] {
        assert!(!lines.iter().any(|line| line.contains(secret)), "{secret}");
    }
}

impl Rig {
    /// `folders` of the directory are guarded, spelled as the system gives them.
    fn guard(&self, folders: &[&str]) {
        let guarded = folders.iter().map(|folder| self.dir.join(folder)).collect();
        self.disk.set(|world| world.guarded = guarded);
    }

    #[track_caller]
    fn wait_listing(&self, folder: &str) {
        wait_for("the first listing begins", || {
            self.disk
                .get(|world| world.listings.iter().any(|name| name == folder))
        });
    }
}

#[test]
fn a_question_may_stand_from_the_start_of_the_first_listing_to_its_answer() {
    for is_refused in [false, true] {
        let rig = Rig::new("files-asking", LONG, &["Desktop/a.txt"]);
        rig.guard(&["Desktop"]);
        let folder = rig.dir.join("Desktop");
        rig.disk.set(|world| {
            world.stuck_listings = vec!["Desktop"];
            if is_refused {
                world.refused = vec![folder.clone()];
            }
        });
        assert!(!rig.files.may_be_asking(), "nothing is chosen");
        rig.files.set_folders(true, vec![folder.clone()]);
        rig.wait_listing("Desktop");
        assert!(rig.files.may_be_asking(), "refused: {is_refused}");
        rig.files.stop();
        assert!(rig.files.may_be_asking(), "a stop answers no question");
        rig.files.start();
        rig.disk.set(|world| world.stuck_listings.clear());
        rig.settle();
        assert!(!rig.files.may_be_asking(), "refused: {is_refused}");

        rig.disk.set(|world| {
            world.passed.clear();
            world.stuck_after_listing = vec!["Desktop"];
        });
        rig.files.refresh_now();
        wait_for("the second reading", || {
            rig.disk.get(|world| !world.passed.is_empty())
        });
        assert!(!rig.files.may_be_asking(), "the system has the answer");
        assert_eq!(rig.disk.get(|world| world.listings.len()), 1);
        rig.disk.set(|world| world.stuck_after_listing.clear());
        rig.settle();
    }
}

#[test]
fn a_question_ends_with_the_listing_and_not_with_the_reading() {
    let rig = Rig::new("files-asked", LONG, &["Documents/work/a.txt"]);
    rig.guard(&["Documents"]);
    rig.disk
        .set(|world| world.stuck_after_listing = vec!["Documents"]);
    rig.files.set_folders(true, vec![rig.dir.join("Documents")]);
    wait_for("the listing is over", || {
        rig.disk.get(|world| !world.passed.is_empty())
    });
    assert_eq!(rig.files.folders()[0].state, FolderState::Reading);
    assert!(!rig.files.may_be_asking());
    rig.disk.set(|world| world.stuck_after_listing.clear());
    rig.settle();
}

#[test]
fn a_question_may_stand_for_a_guarded_folder_below_or_around_the_chosen_one() {
    for (chosen, listed) in [("home", "Desktop"), ("home/Desktop/work", "work")] {
        let rig = Rig::new("files-asking-near", LONG, &["home/Desktop/work/a.txt"]);
        rig.guard(&["home/Desktop"]);
        rig.disk.set(|world| world.stuck_listings = vec![listed]);
        rig.files.set_folders(true, vec![rig.dir.join(chosen)]);
        rig.wait_listing(listed);
        assert!(rig.files.may_be_asking(), "{chosen}");
        rig.disk.set(|world| world.stuck_listings.clear());
        rig.settle();
        assert!(!rig.files.may_be_asking(), "{chosen}");
        let listings = rig.disk.get(|world| world.listings.clone());
        assert_eq!(listings, [listed], "{chosen}");
    }
}

#[test]
fn no_question_stands_for_a_folder_that_is_not_guarded() {
    let rig = Rig::new("files-not-asking", LONG, &["docs/a.txt", "Desktop/"]);
    rig.guard(&["Desktop"]);
    rig.disk.set(|world| world.stuck_walks = vec!["docs"]);
    rig.files.set_folders(true, vec![rig.dir.join("docs")]);
    rig.wait_standing("docs");
    assert!(!rig.files.may_be_asking());
    rig.disk.set(|world| world.stuck_walks.clear());
    rig.settle();
    assert!(rig.disk.get(|world| world.listings.is_empty()));
}
