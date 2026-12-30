use std::cell::Cell;
use std::sync::Barrier;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::bail;
use toolcrab_core::testing::TempDir;
use toolcrab_platform::KeptFor;

use super::*;

const NO_WATCHER_HERE: &str = "this build of Toolcrab has no removal watcher";

/// A system that holds the job until it is taken out, and counts its calls. A call that no removal
/// from outside may make panics.
#[derive(Default)]
struct Fake {
    calls: Cell<usize>,
    unloads: Cell<usize>,
    refuses: bool,
}

impl Fake {
    fn called(&self) {
        self.calls.set(self.calls.get() + 1);
    }
}

impl WatcherSystem for Fake {
    fn is_available(&self) -> bool {
        panic!("a removal asked for the service apart from the job")
    }

    fn job_text(&self, _: &Path, _: &Path, _: &[&str], _: &InstalledApp) -> Result<String> {
        panic!("a removal made a job file")
    }

    fn copy_app(&self, _: &Path, _: &Path) -> Result<()> {
        panic!("a removal copied the app")
    }

    fn is_loaded(&self, _: &[PathBuf]) -> Result<bool> {
        panic!("a removal asked only for the whole job")
    }

    fn is_any_part_left(&self, _: &[PathBuf]) -> Result<bool> {
        self.called();
        Ok(self.unloads.get() == 0)
    }

    fn load(&self, _: &[PathBuf]) -> Result<()> {
        panic!("a removal loaded the job")
    }

    fn unload(&self, _: &[PathBuf]) -> Result<()> {
        self.called();
        self.unloads.set(self.unloads.get() + 1);
        if self.refuses {
            bail!("the job stays");
        }
        Ok(())
    }

    fn unload_own(&self, _: &[PathBuf]) -> Result<()> {
        panic!("a removal from outside ran as the watcher")
    }
}

/// The places in `folder`, with a watcher whose saved identity is missing.
fn watcher_in(folder: &TempDir) -> WatcherPlaces {
    let places = WatcherPlaces {
        job_files: vec![folder.path().join("job")],
        kept_folder: folder.path().join("removal"),
    };
    std::fs::write(&places.job_files[0], "a job").unwrap();
    std::fs::create_dir(&places.kept_folder).unwrap();
    std::fs::write(places.kept_folder.join("kept"), "a copy").unwrap();
    places
}

/// Stops the test before it calls anything with the real places, when their gate is open.
fn the_gate_is_closed() {
    assert!(places().is_err(), "a test build got the real places");
}

#[test]
fn a_test_build_has_no_watcher_to_name() {
    assert_eq!(parts(), None);
}

#[test]
fn the_parts_are_the_job_files_then_the_folder() {
    let (home, data) = (Path::new("/home/me"), Path::new("/data"));
    let macos = parts_of(WatcherPlaces::macos(home, data));
    let job = "/home/me/Library/LaunchAgents/org.toolcrab.Toolcrab.removal.plist";
    assert_eq!(macos, [job, "/data/removal"].map(PathBuf::from));
    let linux = parts_of(WatcherPlaces::linux(Path::new("/config"), data));
    let wanted = [
        "/config/systemd/user/toolcrab-removal.path",
        "/config/systemd/user/toolcrab-removal.service",
        "/data/removal",
    ];
    assert_eq!(linux, wanted.map(PathBuf::from));
}

#[test]
fn a_test_build_cannot_look_at_the_real_watcher() {
    the_gate_is_closed();
    let error = watched_program(Path::new("/no/such/toolcrab")).unwrap_err();
    assert_eq!(error.to_string(), NO_WATCHER_HERE);
}

#[test]
fn a_test_build_cannot_remove_the_real_watcher() {
    the_gate_is_closed();
    match remove(Path::new("/no/such/toolcrab")) {
        EntryRemoval::Failed(error) => assert_eq!(error.to_string(), NO_WATCHER_HERE),
        other => panic!("{other:?}"),
    }
}

#[test]
fn without_places_the_system_is_not_called() {
    the_gate_is_closed();
    let system = Fake::default();
    let removal = remove_in(places(), &system, Path::new("/no/such/toolcrab"));
    assert!(matches!(removal, EntryRemoval::Failed(_)), "{removal:?}");
    assert_eq!(system.calls.get(), 0);
}

#[test]
fn with_places_the_watcher_goes_whole_and_a_second_removal_finds_nothing() {
    let folder = TempDir::new("removal-upkeep-remove");
    let places = watcher_in(&folder);
    let asking = folder.path().join("toolcrab");
    let system = Fake::default();

    let removal = remove_in(Ok(places.clone()), &system, &asking);
    assert!(matches!(removal, EntryRemoval::Removed), "{removal:?}");
    assert_eq!(system.unloads.get(), 1);
    assert!(!places.job_files[0].exists() && !places.kept_folder.exists());

    let again = remove_in(Ok(places), &system, &asking);
    assert!(matches!(again, EntryRemoval::NothingThere), "{again:?}");
    assert_eq!(system.unloads.get(), 1, "the job was already out");
}

#[test]
fn an_error_of_the_system_reaches_the_caller() {
    let folder = TempDir::new("removal-upkeep-refused");
    let system = Fake {
        refuses: true,
        ..Fake::default()
    };
    let asking = folder.path().join("toolcrab");
    match remove_in(Ok(watcher_in(&folder)), &system, &asking) {
        EntryRemoval::Failed(error) => assert_eq!(error.to_string(), "the job stays"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_relative_program_removes_nothing() {
    let folder = TempDir::new("removal-upkeep-relative");
    let places = watcher_in(&folder);
    let system = Fake::default();
    let removal = remove_in(Ok(places.clone()), &system, Path::new("toolcrab"));
    assert!(
        matches!(removal, EntryRemoval::Kept(KeptFor::NotUnderstood)),
        "{removal:?}"
    );
    assert_eq!(system.unloads.get(), 0);
    assert!(places.job_files[0].exists() && places.kept_folder.exists());
}

/// The app and the system without either: an app of one file in a temp folder. It notes each call
/// that changes something or asks for the next step.
struct Computer {
    folder: TempDir,
    installed: bool,
    version: &'static str,
    may_be_watched: bool,
    /// `None`: it cannot be asked.
    anything_to_clean: Option<bool>,
    available: bool,
    save_fails: bool,
    loaded: AtomicBool,
    calls: Mutex<Vec<&'static str>>,
    args: Mutex<Vec<String>>,
}

impl Computer {
    fn new(name: &str) -> Self {
        let folder = TempDir::new(name);
        std::fs::write(folder.path().join("toolcrab"), "the program").unwrap();
        Self {
            folder,
            installed: true,
            version: "0.5.0",
            may_be_watched: true,
            anything_to_clean: Some(true),
            available: true,
            save_fails: false,
            loaded: AtomicBool::new(false),
            calls: Mutex::default(),
            args: Mutex::default(),
        }
    }

    fn program(&self) -> PathBuf {
        self.folder.path().join("toolcrab")
    }

    fn watcher(&self) -> WatcherPlaces {
        WatcherPlaces {
            job_files: vec![self.folder.path().join("job")],
            kept_folder: self.folder.path().join("removal"),
        }
    }

    fn call(&self, name: &'static str) {
        self.calls.lock().unwrap().push(name);
    }

    fn renew(&self) -> Result<Action> {
        renew_with(self, self)
    }

    /// The calls since the last look.
    fn calls(&self) -> Vec<&'static str> {
        std::mem::take(&mut self.calls.lock().unwrap())
    }

    fn assert_no_watcher(&self) {
        let places = self.watcher();
        assert!(!places.job_files[0].exists(), "a job file was made");
        assert!(!places.kept_folder.exists(), "the folder was made");
        assert!(!self.loaded.load(Ordering::SeqCst), "the job was loaded");
    }
}

impl RunningApp for Computer {
    fn installed(&self) -> Option<InstalledApp> {
        self.call("installed");
        self.installed.then(|| InstalledApp {
            place: self.program(),
            program: self.program(),
            version: self.version.into(),
        })
    }

    fn may_be_watched(&self) -> bool {
        self.call("may be watched");
        self.may_be_watched
    }

    fn anything_to_clean(&self) -> Result<bool> {
        self.call("anything to clean");
        self.anything_to_clean.context("no data folder")
    }

    fn places(&self) -> Result<WatcherPlaces> {
        self.call("places");
        Ok(self.watcher())
    }

    fn save(&self, folder: &Path, app: &Path, program: &Path) -> Result<()> {
        self.call("save");
        assert_eq!(folder, self.watcher().kept_folder);
        assert_eq!((app, program), (&*self.program(), &*self.program()));
        if self.save_fails {
            bail!("the program is not at its path");
        }
        std::fs::create_dir_all(folder)?;
        std::fs::write(folder.join(reader::IDENTITY_FILE), self.version)?;
        Ok(())
    }
}

impl WatcherSystem for Computer {
    fn is_available(&self) -> bool {
        self.call("is available");
        self.available
    }

    fn job_text(&self, _: &Path, kept: &Path, args: &[&str], app: &InstalledApp) -> Result<String> {
        *self.args.lock().unwrap() = args.iter().map(|arg| arg.to_string()).collect();
        Ok(format!("{} {args:?} {app:?}", kept.display()))
    }

    fn copy_app(&self, from: &Path, to: &Path) -> Result<()> {
        self.call("copy");
        std::fs::copy(from, to)?;
        Ok(())
    }

    fn is_loaded(&self, _: &[PathBuf]) -> Result<bool> {
        Ok(self.loaded.load(Ordering::SeqCst))
    }

    fn is_any_part_left(&self, _: &[PathBuf]) -> Result<bool> {
        Ok(self.loaded.load(Ordering::SeqCst))
    }

    fn load(&self, _: &[PathBuf]) -> Result<()> {
        self.call("load");
        self.loaded.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn unload(&self, _: &[PathBuf]) -> Result<()> {
        self.call("unload");
        self.loaded.store(false, Ordering::SeqCst);
        Ok(())
    }

    fn unload_own(&self, _: &[PathBuf]) -> Result<()> {
        panic!("the app ran as the watcher")
    }
}

const UNTIL_CLEAN: [&str; 3] = ["installed", "may be watched", "anything to clean"];

#[test]
fn the_identity_is_saved_before_the_watcher_is_installed() {
    let computer = Computer::new("removal-renew-order");
    assert_eq!(computer.renew().unwrap(), Action::Install);
    let calls = computer.calls();
    assert_eq!(calls[..3], UNTIL_CLEAN);
    let changes = calls.iter().filter(|call| **call != "is available");
    let changes: Vec<_> = changes.skip(3).copied().collect();
    assert_eq!(changes, ["places", "save", "copy", "unload", "load"]);
    let at = |name| calls.iter().position(|call| *call == name).unwrap();
    assert!(at("is available") < at("save"));
    assert!(computer.watcher().job_files[0].exists());
}

#[test]
fn a_copy_that_is_not_installed_ends_before_any_other_look() {
    let computer = Computer {
        installed: false,
        ..Computer::new("removal-renew-not-installed")
    };
    assert_eq!(computer.renew().unwrap(), Action::NotHere);
    assert_eq!(computer.calls(), ["installed"]);
    computer.assert_no_watcher();
}

#[test]
fn a_copy_that_may_not_be_watched_leaves_a_watcher_that_is_there() {
    let mut computer = Computer::new("removal-renew-unsigned");
    computer.renew().unwrap();
    computer.calls();
    computer.may_be_watched = false;
    computer.anything_to_clean = Some(false);
    assert_eq!(computer.renew().unwrap(), Action::NotHere);
    assert_eq!(computer.calls(), ["installed", "may be watched"]);
    assert!(computer.watcher().job_files[0].exists());
    assert!(computer.loaded.load(Ordering::SeqCst));
}

#[test]
fn with_nothing_to_clean_the_watcher_goes_and_none_is_made() {
    let mut computer = Computer::new("removal-renew-nothing");
    computer.renew().unwrap();
    computer.calls();
    computer.anything_to_clean = Some(false);
    for expected in [&["places", "unload"][..], &["places"]] {
        assert_eq!(computer.renew().unwrap(), Action::NotHere);
        assert_eq!(computer.calls(), [&UNTIL_CLEAN, expected].concat());
        computer.assert_no_watcher();
    }
}

#[test]
fn when_it_cannot_be_asked_what_is_to_clean_the_watcher_stays() {
    let mut computer = Computer::new("removal-renew-unknown");
    computer.renew().unwrap();
    computer.calls();
    computer.anything_to_clean = None;
    assert_eq!(computer.renew().unwrap_err().to_string(), "no data folder");
    assert_eq!(computer.calls(), UNTIL_CLEAN);
    assert!(computer.watcher().job_files[0].exists());
}

#[test]
fn without_the_service_not_even_the_folder_is_made() {
    let computer = Computer {
        available: false,
        ..Computer::new("removal-renew-no-service")
    };
    assert_eq!(computer.renew().unwrap(), Action::NotHere);
    assert_eq!(
        computer.calls(),
        [&UNTIL_CLEAN[..], &["is available"]].concat()
    );
    computer.assert_no_watcher();
}

#[test]
fn without_a_saved_identity_nothing_is_installed() {
    let computer = Computer {
        save_fails: true,
        ..Computer::new("removal-renew-not-saved")
    };
    let error = format!("{:#}", computer.renew().unwrap_err());
    assert_eq!(
        error,
        "cannot save the identity of the app: the program is not at its path"
    );
    assert_eq!(computer.calls().last(), Some(&"save"));
    computer.assert_no_watcher();
}

#[test]
fn a_second_run_leaves_the_watcher_and_a_new_version_renews_it() {
    let mut computer = Computer::new("removal-renew-again");
    let changes = |computer: &Computer| -> Vec<_> {
        let changing = ["copy", "unload", "load"];
        let calls = computer.calls().into_iter();
        calls.filter(|call| changing.contains(call)).collect()
    };
    assert_eq!(computer.renew().unwrap(), Action::Install);
    changes(&computer);
    assert_eq!(computer.renew().unwrap(), Action::Leave);
    assert_eq!(changes(&computer), [""; 0]);
    computer.version = "0.6.0";
    assert_eq!(computer.renew().unwrap(), Action::Renew);
    assert_eq!(changes(&computer), ["copy", "unload", "load"]);
    let job = std::fs::read_to_string(&computer.watcher().job_files[0]).unwrap();
    assert!(job.contains("Toolcrab-0.6.0-kept"), "{job}");
    let saved = computer.watcher().kept_folder.join(reader::IDENTITY_FILE);
    let saved = std::fs::read_to_string(saved).expect("the installation keeps what was saved");
    assert_eq!(saved, "0.6.0");
}

#[test]
fn the_job_starts_the_kept_copy_as_the_watcher() {
    let computer = Computer::new("removal-renew-args");
    computer.renew().unwrap();
    let args = computer.args.lock().unwrap();
    assert_eq!(*args, ["watch-removal"]);
    assert!(crate::removal_watcher::handles(&args));
}

/// An app that is not installed, and counts how many calls are inside at once.
struct Crowd {
    inside: AtomicUsize,
    most: AtomicUsize,
}

impl RunningApp for Crowd {
    fn installed(&self) -> Option<InstalledApp> {
        let inside = self.inside.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(inside, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(100));
        self.inside.fetch_sub(1, Ordering::SeqCst);
        None
    }

    fn may_be_watched(&self) -> bool {
        unreachable!("no app is installed")
    }

    fn anything_to_clean(&self) -> Result<bool> {
        unreachable!("no app is installed")
    }

    fn places(&self) -> Result<WatcherPlaces> {
        unreachable!("no app is installed")
    }

    fn save(&self, _: &Path, _: &Path, _: &Path) -> Result<()> {
        unreachable!("no app is installed")
    }
}

#[test]
fn two_calls_at_once_run_one_after_the_other() {
    let crowd = Crowd {
        inside: AtomicUsize::new(0),
        most: AtomicUsize::new(0),
    };
    let start = Barrier::new(2);
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                start.wait();
                let action = renew_with(&crowd, &Fake::default()).unwrap();
                assert_eq!(action, Action::NotHere);
            });
        }
    });
    assert_eq!(crowd.most.load(Ordering::SeqCst), 1);
}
