use std::cell::Cell;
use std::path::PathBuf;

use anyhow::bail;
use toolcrab_core::testing::TempDir;
use toolcrab_platform::KeptFor;
use toolcrab_platform::removal_watch::trigger::InstalledApp;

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
