use std::cell::RefCell;
use std::fs;

use super::*;
use crate::owner_only::testing::{TestDir, test_dir};

const VERSION: &str = "0.5.0";
const ARGS: &[&str] = &["removal-watch"];

/// The system without the system: it notes each call, and what was on the disk when the job ended.
struct Fake {
    places: WatcherPlaces,
    loaded: RefCell<bool>,
    calls: RefCell<Vec<&'static str>>,
    fails: Option<&'static str>,
    /// The copy lacks the program, as when the app goes away meanwhile.
    empty_copy: bool,
    left_at_unload: RefCell<Option<(bool, bool)>>,
    available: bool,
    /// How often it was asked whether any part of the job is left; not in `calls`.
    asked: RefCell<usize>,
}

impl Fake {
    fn new(places: &WatcherPlaces) -> Self {
        Self {
            places: places.clone(),
            loaded: RefCell::new(false),
            calls: RefCell::default(),
            fails: None,
            empty_copy: false,
            left_at_unload: RefCell::default(),
            available: true,
            asked: RefCell::default(),
        }
    }

    fn call(&self, name: &'static str) -> Result<()> {
        self.calls.borrow_mut().push(name);
        if self.fails == Some(name) {
            bail!("{name} fails");
        }
        Ok(())
    }

    fn calls(&self) -> Vec<&'static str> {
        std::mem::take(&mut self.calls.borrow_mut())
    }
}

impl WatcherSystem for Fake {
    fn is_available(&self) -> bool {
        self.available
    }

    fn job_text(
        &self,
        job_file: &Path,
        kept: &Path,
        args: &[&str],
        app: &InstalledApp,
    ) -> Result<String> {
        assert!(self.places.job_files.iter().any(|file| file == job_file));
        launch_agent("test", kept, args, &[&app.program, &app.place])
    }

    fn copy_app(&self, from: &Path, to: &Path) -> Result<()> {
        assert!(!to.exists(), "a copy is never made into something");
        if from.is_file() {
            fs::copy(from, to)?;
            return self.call("copy");
        }
        fs::create_dir_all(to.join("bin"))?;
        if !self.empty_copy {
            fs::copy(from.join("bin/toolcrab"), to.join("bin/toolcrab"))?;
        }
        self.call("copy")
    }

    fn is_loaded(&self, _: &[PathBuf]) -> Result<bool> {
        Ok(*self.loaded.borrow())
    }

    fn is_any_part_left(&self, _: &[PathBuf]) -> Result<bool> {
        *self.asked.borrow_mut() += 1;
        if self.fails == Some("is_any_part_left") {
            bail!("is_any_part_left fails");
        }
        Ok(*self.loaded.borrow())
    }

    fn load(&self, job_files: &[PathBuf]) -> Result<()> {
        self.call("load")?;
        assert_eq!(job_files, self.places.job_files);
        assert!(job_files.iter().all(|file| file.is_file()));
        assert!(!*self.loaded.borrow(), "loaded twice");
        *self.loaded.borrow_mut() = true;
        Ok(())
    }

    fn unload(&self, job_files: &[PathBuf]) -> Result<()> {
        self.call("unload")?;
        *self.left_at_unload.borrow_mut() = Some((
            job_files.iter().any(|file| file.exists()),
            self.places.kept_folder.exists(),
        ));
        *self.loaded.borrow_mut() = false;
        Ok(())
    }

    fn unload_own(&self, job_files: &[PathBuf]) -> Result<()> {
        self.unload(job_files)?;
        self.calls.borrow_mut().pop();
        self.call("unload own")
    }
}

struct Setup {
    dir: TestDir,
    app: InstalledApp,
    places: WatcherPlaces,
}

fn setup(name: &str) -> Setup {
    let dir = test_dir(name);
    let app = app_at(&dir.join("Applications/Toolcrab.app"), VERSION);
    let places = WatcherPlaces {
        job_files: vec![dir.join("agents/job.plist")],
        kept_folder: dir.join("data/removal"),
    };
    Setup { dir, app, places }
}

/// An app whose program file holds its version.
fn app_at(place: &Path, version: &str) -> InstalledApp {
    fs::create_dir_all(place.join("bin")).unwrap();
    fs::write(place.join("bin/toolcrab"), version).unwrap();
    InstalledApp {
        place: place.into(),
        program: place.join("bin/toolcrab"),
        version: version.into(),
    }
}

impl Setup {
    fn run(&self, app: &InstalledApp, system: &Fake) -> Result<Action> {
        install_or_renew(Some(app), ARGS, &self.places, system)
    }

    fn installed(&self) -> Fake {
        let system = Fake::new(&self.places);
        assert_eq!(self.run(&self.app, &system).unwrap(), Action::Install);
        system.calls();
        system
    }

    fn kept(&self, version: &str) -> PathBuf {
        self.places.kept_folder.join(kept_name(version).unwrap())
    }

    fn in_kept_folder(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(&self.places.kept_folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn job(&self) -> String {
        fs::read_to_string(&self.places.job_files[0]).unwrap()
    }
}

#[test]
fn the_launch_agent_watches_the_program_and_the_bundle() {
    let text = launch_agent(
        WATCHER_ID,
        Path::new("/Users/me/kept/Toolcrab-0.5.0-kept/Contents/MacOS/toolcrab"),
        &["one", "two words"],
        &[
            Path::new("/Applications/Toolcrab.app/Contents/MacOS/toolcrab"),
            Path::new("/Applications/Toolcrab.app"),
        ],
    )
    .unwrap();
    assert_eq!(
        text,
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">
<plist version=\"1.0\">
<dict>
\t<key>Label</key>
\t<string>org.toolcrab.Toolcrab.removal</string>
\t<key>ProgramArguments</key>
\t<array>
\t\t<string>/Users/me/kept/Toolcrab-0.5.0-kept/Contents/MacOS/toolcrab</string>
\t\t<string>one</string>
\t\t<string>two words</string>
\t</array>
\t<key>RunAtLoad</key>
\t<true/>
\t<key>WatchPaths</key>
\t<array>
\t\t<string>/Applications/Toolcrab.app/Contents/MacOS/toolcrab</string>
\t\t<string>/Applications/Toolcrab.app</string>
\t</array>
</dict>
</plist>
"
    );
}

#[test]
fn a_text_that_xml_cannot_hold_is_refused() {
    let plain = Path::new("/a");
    for odd in ["/a\0b", "/a\u{1}b", "/a\u{1b}b", "/a\u{ffff}b"] {
        let odd_path = Path::new(odd);
        assert!(
            launch_agent("x", odd_path, &[], &[plain]).is_err(),
            "{odd:?}"
        );
        assert!(
            launch_agent("x", plain, &[], &[odd_path]).is_err(),
            "{odd:?}"
        );
        assert!(launch_agent("x", plain, &[odd], &[plain]).is_err());
        assert!(launch_agent(odd, plain, &[], &[plain]).is_err());
    }
}

#[cfg(unix)]
#[test]
fn a_path_that_is_not_unicode_is_refused() {
    use std::os::unix::ffi::OsStrExt;
    let odd = Path::new(std::ffi::OsStr::from_bytes(b"/tool\xffcrab"));
    assert!(launch_agent("x", odd, &[], &[]).is_err());
    assert!(launch_agent("x", Path::new("/a"), &[], &[odd]).is_err());
}

#[test]
fn the_action_for_every_state() {
    let found = |job: Option<&str>, kept, loaded| Found {
        jobs: vec![job.map(str::to_string)],
        kept,
        loaded,
    };
    for kept in [true, false] {
        for loaded in [true, false] {
            for job in [None, Some("wanted"), Some("other"), Some("")] {
                let found = found(job, kept, loaded);
                assert_eq!(decide(None, &found), Action::NotHere, "{found:?}");
                let action = match job {
                    None => Action::Install,
                    Some("wanted") if kept && loaded => Action::Leave,
                    Some(_) => Action::Renew,
                };
                assert_eq!(
                    decide(Some(&["wanted".to_string()]), &found),
                    action,
                    "{found:?}"
                );
            }
        }
    }
}

#[test]
fn every_job_file_must_be_there_and_right() {
    let wanted = ["a".to_string(), "b".to_string()];
    for (jobs, action) in [
        ([None, None], Action::Install),
        ([Some("a"), None], Action::Renew),
        ([None, Some("b")], Action::Renew),
        ([Some("a"), Some("x")], Action::Renew),
        ([Some("x"), Some("b")], Action::Renew),
        ([Some("b"), Some("a")], Action::Renew),
        ([Some("a"), Some("b")], Action::Leave),
    ] {
        let found = Found {
            jobs: jobs.iter().map(|job| job.map(str::to_string)).collect(),
            kept: true,
            loaded: true,
        };
        assert_eq!(decide(Some(&wanted), &found), action, "{jobs:?}");
    }
}

#[test]
fn an_app_of_one_file_is_watched_only_as_a_lasting_release_copy() {
    let program = PathBuf::from("/home/me/Apps/T.AppImage");
    let watched = |support, development, lasting| {
        watchable_file(program.clone(), VERSION, support, development, lasting)
    };
    assert_eq!(
        watched(Support::Available, false, true),
        Some(InstalledApp {
            place: program.clone(),
            program: program.clone(),
            version: VERSION.into(),
        })
    );
    assert_eq!(watched(Support::Absent, false, true), None, "test build");
    assert_eq!(watched(Support::Available, true, true), None, "development");
    assert_eq!(watched(Support::Available, false, false), None);
}

#[test]
fn a_mount_the_kept_copy_and_a_missing_file_do_not_last() {
    let kept = Path::new("/home/me/.local/share/toolcrab/removal");
    let mount = Path::new("/tmp/.mount_ToolcrAbC");
    let inside = mount.join("usr/bin/toolcrab");
    let there = |program: &Path, mount| lasts(program, mount, kept, |_| true);
    let image = Path::new("/home/me/T.AppImage");
    let deb = Path::new("/usr/bin/toolcrab");
    assert!(there(image, Some(mount)), "a running AppImage");
    assert!(there(deb, None));
    assert!(there(deb, Some(mount)), "started by another AppImage");
    assert!(there(deb, Some(Path::new("/"))), "no real mount");
    assert!(!there(&inside, Some(mount)), "its AppImage is gone");
    assert!(!there(&kept.join("Toolcrab-0.5.0-kept/toolcrab"), None));
    assert!(there(&kept.with_file_name("removal-tools/toolcrab"), None));
    assert!(!lasts(deb, None, kept, |_| false), "replaced or deleted");
}

#[test]
fn an_app_of_one_file_is_kept_under_a_fixed_name() {
    let setup = setup("trigger-one-file");
    let program = setup.dir.join("My 100% 'T'.AppImage");
    fs::write(&program, "image").unwrap();
    let app = InstalledApp {
        place: program.clone(),
        program,
        version: VERSION.into(),
    };
    let half = setup.places.kept_folder.join(NEW_COPY);
    fs::create_dir_all(&half).unwrap();
    fs::write(half.join(KEPT_PROGRAM), "ha").unwrap();
    let mut system = Fake::new(&setup.places);
    system.fails = Some("copy");
    assert!(setup.run(&app, &system).is_err());
    assert!(!half.exists() && !setup.places.job_files[0].exists());

    system.fails = None;
    assert_eq!(setup.run(&app, &system).unwrap(), Action::Install);
    let kept = setup.kept(VERSION).join("toolcrab");
    assert_eq!(fs::read_to_string(&kept).unwrap(), "image");
    assert!(kept.ends_with("Toolcrab-0.5.0-kept/toolcrab"));
    let wanted = launch_agent("test", &kept, ARGS, &[&app.program, &app.place]);
    assert_eq!(setup.job(), wanted.unwrap());
    assert_eq!(setup.run(&app, &system).unwrap(), Action::Leave);
}

#[test]
fn a_session_without_the_service_gets_no_watcher() {
    let setup = setup("trigger-unavailable");
    let mut system = Fake::new(&setup.places);
    system.available = false;
    assert_eq!(setup.run(&setup.app, &system).unwrap(), Action::NotHere);
    assert!(system.calls().is_empty());
    assert!(!setup.places.kept_folder.exists());
}

#[test]
fn only_an_installed_release_copy_is_watched() {
    let place = Path::new("/Applications/Toolcrab.app");
    let program = place.join("Contents/MacOS/toolcrab");
    let running = |translocated, read_only_volume| RunningBundle {
        path: place.into(),
        translocated,
        original: None,
        read_only_volume,
    };
    let watched = |running, support, development| {
        watchable(running, program.clone(), VERSION, support, development)
    };
    assert_eq!(
        watched(running(false, false), Support::Available, false),
        Some(InstalledApp {
            place: place.into(),
            program: program.clone(),
            version: VERSION.into(),
        })
    );
    for (what, running, support, development) in [
        (
            "translocated",
            running(true, false),
            Support::Available,
            false,
        ),
        (
            "disk image",
            running(false, true),
            Support::Available,
            false,
        ),
        ("both", running(true, true), Support::Available, false),
        ("test build", running(false, false), Support::Absent, false),
        (
            "development",
            running(false, false),
            Support::Available,
            true,
        ),
    ] {
        assert_eq!(watched(running, support, development), None, "{what}");
    }
    assert_eq!(installed_app(VERSION), None, "a test binary");
}

#[test]
fn a_copy_without_a_watcher_changes_nothing() {
    let setup = setup("trigger-not-here");
    let system = setup.installed();
    let job = setup.job();
    let action = install_or_renew(None, ARGS, &setup.places, &system).unwrap();
    assert_eq!(action, Action::NotHere);
    assert_eq!(setup.job(), job, "another copy's watcher");
    assert!(system.calls().is_empty());
}

#[test]
fn an_install_is_whole_and_a_second_run_leaves_it() {
    let setup = setup("trigger-install");
    let system = Fake::new(&setup.places);
    assert_eq!(setup.run(&setup.app, &system).unwrap(), Action::Install);
    assert_eq!(system.calls(), ["copy", "unload", "load"]);
    assert_eq!(setup.in_kept_folder(), ["Toolcrab-0.5.0-kept"]);
    let program = setup.kept(VERSION).join("bin/toolcrab");
    assert_eq!(fs::read_to_string(&program).unwrap(), VERSION);
    let wanted = launch_agent(
        "test",
        &program,
        ARGS,
        &[&setup.app.program, &setup.app.place],
    );
    assert_eq!(setup.job(), wanted.unwrap());

    assert_eq!(setup.run(&setup.app, &system).unwrap(), Action::Leave);
    assert!(system.calls().is_empty());
}

#[test]
fn a_new_version_a_new_place_and_new_arguments_renew_the_watcher() {
    let setup = setup("trigger-renew");
    let system = setup.installed();

    let updated = app_at(&setup.app.place, "0.6.0");
    assert_eq!(setup.run(&updated, &system).unwrap(), Action::Renew);
    assert_eq!(system.calls(), ["copy", "unload", "load"]);
    assert_eq!(setup.in_kept_folder(), ["Toolcrab-0.6.0-kept"]);
    assert!(setup.job().contains("Toolcrab-0.6.0-kept"));

    let moved = app_at(&setup.dir.join("Other/Toolcrab.app"), "0.6.0");
    fs::write(&moved.program, "another build").unwrap();
    assert_eq!(setup.run(&moved, &system).unwrap(), Action::Renew);
    let program = setup.kept("0.6.0").join("bin/toolcrab");
    let wanted = launch_agent("test", &program, ARGS, &[&moved.program, &moved.place]);
    assert_eq!(setup.job(), wanted.unwrap(), "only the new place");
    assert_eq!(fs::read_to_string(&program).unwrap(), "another build");

    system.calls();
    let action = install_or_renew(Some(&moved), &["other"], &setup.places, &system);
    assert_eq!(action.unwrap(), Action::Renew);
    assert_eq!(setup.run(&moved, &system).unwrap(), Action::Renew);
    assert_eq!(setup.run(&moved, &system).unwrap(), Action::Leave);
}

#[test]
fn a_part_that_went_missing_is_put_back() {
    let setup = setup("trigger-parts");
    let system = setup.installed();
    fs::remove_file(setup.kept(VERSION).join("bin/toolcrab")).unwrap();
    assert_eq!(setup.run(&setup.app, &system).unwrap(), Action::Renew);
    assert!(setup.kept(VERSION).join("bin/toolcrab").is_file());

    *system.loaded.borrow_mut() = false;
    assert_eq!(setup.run(&setup.app, &system).unwrap(), Action::Renew);
    assert!(*system.loaded.borrow());

    fs::remove_file(&setup.places.job_files[0]).unwrap();
    assert_eq!(setup.run(&setup.app, &system).unwrap(), Action::Install);
    assert_eq!(setup.run(&setup.app, &system).unwrap(), Action::Leave);
}

#[test]
fn a_half_made_copy_of_a_crash_is_never_used() {
    let setup = setup("trigger-crash");
    let half = setup.places.kept_folder.join(NEW_COPY);
    fs::create_dir_all(half.join("bin")).unwrap();
    fs::write(half.join("bin/toolcrab"), "half").unwrap();
    fs::write(half.join("rest"), "half").unwrap();
    let old = setup.places.kept_folder.join(OLD_COPY);
    fs::create_dir_all(old.join("bin")).unwrap();

    let system = Fake::new(&setup.places);
    assert_eq!(setup.run(&setup.app, &system).unwrap(), Action::Install);
    assert_eq!(setup.in_kept_folder(), ["Toolcrab-0.5.0-kept"]);
    let kept = setup.kept(VERSION);
    assert_eq!(
        fs::read_to_string(kept.join("bin/toolcrab")).unwrap(),
        VERSION
    );
    assert!(!kept.join("rest").exists());

    fs::create_dir_all(&half).unwrap();
    fs::write(setup.places.kept_folder.join("note"), "of others").unwrap();
    assert_eq!(setup.run(&setup.app, &system).unwrap(), Action::Leave);
    assert_eq!(
        setup.in_kept_folder(),
        ["Toolcrab-0.5.0-kept", "note"],
        "leftovers go, files of others stay"
    );
}

#[test]
fn a_copy_that_fails_leaves_the_old_watcher_working() {
    let setup = setup("trigger-copy-fails");
    let mut system = setup.installed();
    let job = setup.job();
    let updated = app_at(&setup.app.place, "0.6.0");
    for empty_copy in [false, true] {
        system.empty_copy = empty_copy;
        system.fails = (!empty_copy).then_some("copy");
        assert!(setup.run(&updated, &system).is_err());
        assert_eq!(system.calls(), ["copy"], "still loaded");
        assert_eq!(setup.job(), job);
        assert_eq!(setup.in_kept_folder(), ["Toolcrab-0.5.0-kept"]);
    }
    system.empty_copy = false;
    assert_eq!(setup.run(&updated, &system).unwrap(), Action::Renew);
}

#[test]
fn a_failed_load_or_unload_is_mended_by_the_next_run() {
    for fails in ["unload", "load"] {
        let setup = setup(&format!("trigger-{fails}-fails"));
        let mut system = setup.installed();
        let updated = app_at(&setup.app.place, "0.6.0");
        system.fails = Some(fails);
        assert!(setup.run(&updated, &system).is_err());
        system.fails = None;
        assert_eq!(setup.run(&updated, &system).unwrap(), Action::Renew);
        assert_eq!(setup.in_kept_folder(), ["Toolcrab-0.6.0-kept"]);
        assert_eq!(setup.run(&updated, &system).unwrap(), Action::Leave);
    }
}

#[test]
fn odd_versions_and_a_program_outside_the_app_are_refused_before_anything_is_made() {
    let setup = setup("trigger-refused");
    let system = Fake::new(&setup.places);
    let refused = |change: fn(&mut InstalledApp)| {
        let mut app = setup.app.clone();
        change(&mut app);
        assert!(setup.run(&app, &system).is_err(), "{app:?}");
    };
    refused(|app| app.version = String::new());
    refused(|app| app.version = "../0.5.0".into());
    refused(|app| app.version = "0 5".into());
    refused(|app| app.program = "/usr/bin/toolcrab".into());
    assert!(system.calls().is_empty());
    assert!(!setup.places.kept_folder.exists());
}

#[test]
fn the_kept_name_never_ends_in_app() {
    for version in ["0.5.0", "1.0.0-beta.1+a", "1.app", "app"] {
        let name = kept_name(version).unwrap();
        assert_ne!(Path::new(&name).extension(), Some("app".as_ref()), "{name}");
        assert!(name != NEW_COPY && name != OLD_COPY);
    }
}

#[test]
fn from_inside_the_files_go_first_and_the_job_ends_last() {
    let setup = setup("trigger-inside");
    let system = setup.installed();
    remove_from_inside(&setup.places, &system).unwrap();
    assert_eq!(system.calls(), ["unload own"]);
    assert_eq!(*system.left_at_unload.borrow(), Some((false, false)));
    assert!(setup.app.program.is_file(), "the app is not touched");

    remove_from_inside(&setup.places, &system).unwrap();
    assert!(!setup.places.job_files[0].exists() && !setup.places.kept_folder.exists());
}

#[test]
fn from_inside_the_files_can_go_before_the_job_ends() {
    let setup = setup("trigger-inside-early");
    let system = setup.installed();
    delete_from_inside(&setup.places).unwrap();
    assert!(!setup.places.job_files[0].exists() && !setup.places.kept_folder.exists());
    assert!(system.calls().is_empty() && *system.loaded.borrow());

    remove_from_inside(&setup.places, &system).unwrap();
    assert_eq!(system.calls(), ["unload own"]);
}

#[test]
fn from_inside_a_job_file_that_stays_keeps_the_watcher_whole() {
    let setup = setup("trigger-inside-stays");
    let system = setup.installed();
    fs::remove_file(&setup.places.job_files[0]).unwrap();
    fs::create_dir(&setup.places.job_files[0]).unwrap();
    assert!(remove_from_inside(&setup.places, &system).is_err());
    assert!(system.calls().is_empty());
    assert!(setup.kept(VERSION).join("bin/toolcrab").is_file());
}

#[test]
fn from_inside_a_kept_copy_that_stays_does_not_keep_the_job() {
    let setup = setup("trigger-inside-copy-stays");
    let system = setup.installed();
    fs::remove_dir_all(&setup.places.kept_folder).unwrap();
    fs::write(&setup.places.kept_folder, "not a folder").unwrap();
    remove_from_inside(&setup.places, &system).unwrap();
    assert_eq!(system.calls(), ["unload own"]);
    assert!(!setup.places.job_files[0].exists());
}

#[test]
fn from_outside_nothing_is_left_and_a_second_run_is_harmless() {
    let setup = setup("trigger-outside");
    let system = setup.installed();
    remove_from_outside(&setup.places, &system).unwrap();
    assert_eq!(
        *system.left_at_unload.borrow(),
        Some((true, true)),
        "the job goes before its files"
    );
    assert!(!setup.places.job_files[0].exists() && !setup.places.kept_folder.exists());
    assert!(!*system.loaded.borrow());
    remove_from_outside(&setup.places, &system).unwrap();
}

#[test]
fn from_outside_every_part_is_tried_and_the_first_error_is_told() {
    let setup = setup("trigger-outside-fails");
    let mut system = setup.installed();
    system.fails = Some("unload");
    let error = remove_from_outside(&setup.places, &system).unwrap_err();
    assert_eq!(error.to_string(), "unload fails");
    assert!(!setup.places.job_files[0].exists() && !setup.places.kept_folder.exists());
}

/// The identity file that says `program` is watched, in `format`.
pub(crate) fn identity(program: &Path, format: u32) -> String {
    serde_json::json!({
        "format": format,
        "app": program,
        "program": program,
        "inode": 1,
        "created": null,
        "volume": { "mount_point": "/", "uuid": null },
        "bookmark": null,
    })
    .to_string()
}

/// Every file under `folder` with its bytes, sorted.
fn files_in(folder: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files = Vec::new();
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(files_in(&path));
        } else {
            let bytes = fs::read(&path).unwrap();
            files.push((path, bytes));
        }
    }
    files.sort();
    files
}

impl Setup {
    fn identity_file(&self) -> PathBuf {
        self.places.kept_folder.join(reader::IDENTITY_FILE)
    }

    /// An installed watcher that watches `program`.
    fn watching(&self, program: &Path) -> Fake {
        let system = self.installed();
        fs::write(self.identity_file(), identity(program, 1)).unwrap();
        system
    }

    /// Another copy of Toolcrab, which exists.
    fn other(&self) -> PathBuf {
        app_at(&self.dir.join("Other/Toolcrab.app"), VERSION).program
    }

    fn remove(&self, system: &Fake) -> EntryRemoval {
        remove_own(&self.places, system, &self.app.program)
    }

    #[track_caller]
    fn assert_removed(&self, system: &Fake) {
        let outcome = self.remove(system);
        assert!(matches!(outcome, EntryRemoval::Removed), "{outcome:?}");
        assert_eq!(system.calls(), ["unload"]);
        assert!(!self.places.job_files.iter().any(|file| file.exists()));
        assert!(!self.places.kept_folder.exists());
        assert!(self.app.program.is_file(), "the app is not touched");
        self.assert_nothing_there(system);
    }

    #[track_caller]
    fn assert_nothing_there(&self, system: &Fake) {
        let outcome = self.remove(system);
        assert!(matches!(outcome, EntryRemoval::NothingThere), "{outcome:?}");
        assert!(system.calls().is_empty());
    }
}

#[test]
fn without_a_job_file_and_a_kept_folder_nothing_is_there() {
    let setup = setup("own-nothing");
    let system = Fake::new(&setup.places);
    let watched = watched_program(&setup.places, &system, &setup.app.program).unwrap();
    assert_eq!(watched, None);
    setup.assert_nothing_there(&system);
}

#[test]
fn the_own_watcher_and_that_of_a_program_that_is_gone_are_removed() {
    let setup = setup("own-removed");
    for program in [setup.app.program.clone(), setup.dir.join("gone/toolcrab")] {
        let system = setup.watching(&program);
        assert_eq!(
            watched_program(&setup.places, &system, &setup.app.program).unwrap(),
            Some(EntryProgram::Path(program))
        );
        setup.assert_removed(&system);
    }
}

#[cfg(unix)]
#[test]
fn the_own_watcher_through_a_link_is_removed() {
    let setup = setup("own-link");
    let link = setup.dir.join("link.app");
    std::os::unix::fs::symlink(&setup.app.place, &link).unwrap();
    let system = setup.watching(&link.join("bin/toolcrab"));
    setup.assert_removed(&system);
}

#[test]
fn the_watcher_of_another_program_that_exists_stays_untouched() {
    let setup = setup("own-other");
    let other = setup.other();
    let system = setup.watching(&other);
    let before = files_in(&setup.dir);
    for _ in 0..2 {
        match setup.remove(&system) {
            EntryRemoval::Kept(reason) => {
                assert_eq!(reason, crate::KeptFor::OtherProgram(other.clone()));
            }
            outcome => panic!("{outcome:?}"),
        }
        assert!(system.calls().is_empty(), "the system is not called");
        assert_eq!(files_in(&setup.dir), before);
    }
}

#[test]
fn a_watcher_whose_saved_app_cannot_be_used_is_for_any_copy_to_remove() {
    let setup = setup("own-damaged");
    let other = setup.other();
    let whole = identity(&other, 1);
    for (name, saved) in [
        ("missing", None),
        ("empty", Some(String::new())),
        ("half", Some(whole[..whole.len() / 2].to_string())),
        ("another format", Some(identity(&other, 2))),
    ] {
        let system = setup.installed();
        if let Some(saved) = saved {
            fs::write(setup.identity_file(), saved).unwrap();
        }
        assert_eq!(
            watched_program(&setup.places, &system, &setup.app.program).unwrap(),
            Some(EntryProgram::Path(setup.app.program.clone())),
            "{name}"
        );
        setup.assert_removed(&system);
    }
}

#[cfg(unix)]
#[test]
fn a_saved_app_that_may_not_be_read_counts_as_damaged() {
    use std::os::unix::fs::PermissionsExt;

    let setup = setup("own-refused");
    let system = setup.watching(&setup.other());
    fs::set_permissions(setup.identity_file(), fs::Permissions::from_mode(0o000)).unwrap();
    setup.assert_removed(&system);
}

#[test]
fn a_kept_folder_without_a_job_file_is_whose_its_saved_app_says() {
    let setup = setup("own-only-kept");
    let other = setup.other();
    let system = setup.watching(&other);
    fs::remove_file(&setup.places.job_files[0]).unwrap();
    assert!(matches!(setup.remove(&system), EntryRemoval::Kept(_)));
    assert!(setup.kept(VERSION).is_dir());

    fs::write(setup.identity_file(), identity(&setup.app.program, 1)).unwrap();
    setup.assert_removed(&system);
}

#[test]
fn one_job_file_of_two_is_still_a_watcher() {
    let mut setup = setup("own-one-of-two");
    setup.places = WatcherPlaces::linux(&setup.dir.join("config"), &setup.dir.join("data"));
    for gone in 0..2 {
        let system = setup.installed();
        fs::remove_file(&setup.places.job_files[gone]).unwrap();
        setup.assert_removed(&system);

        let system = setup.installed();
        fs::remove_file(&setup.places.job_files[gone]).unwrap();
        fs::remove_dir_all(&setup.places.kept_folder).unwrap();
        setup.assert_removed(&system);
    }
}

#[test]
fn a_removal_that_fails_tells_its_first_error_and_the_next_one_goes_on() {
    let setup = setup("own-fails");
    let mut system = setup.watching(&setup.app.program);
    let job_file = &setup.places.job_files[0];
    fs::remove_file(job_file).unwrap();
    fs::create_dir(job_file).unwrap();
    system.fails = Some("unload");
    match setup.remove(&system) {
        EntryRemoval::Failed(error) => assert_eq!(error.to_string(), "unload fails"),
        outcome => panic!("{outcome:?}"),
    }
    assert_eq!(system.calls(), ["unload"]);
    assert!(!setup.places.kept_folder.exists(), "every part is tried");

    system.fails = None;
    match setup.remove(&system) {
        EntryRemoval::Failed(error) => {
            let expected = format!("cannot remove {}", job_file.display());
            assert_eq!(error.to_string(), expected);
        }
        outcome => panic!("{outcome:?}"),
    }
    assert_eq!(system.calls(), ["unload"]);

    fs::remove_dir(job_file).unwrap();
    fs::write(job_file, "").unwrap();
    setup.assert_removed(&system);
}

impl Setup {
    #[track_caller]
    fn assert_fails(&self, system: &Fake, expected: &str) {
        match self.remove(system) {
            EntryRemoval::Failed(error) => assert_eq!(error.to_string(), expected),
            outcome => panic!("{outcome:?}"),
        }
    }

    /// A watcher of which only the job in the system is left.
    fn only_loaded(&self) -> Fake {
        let mut system = self.watching(&self.app.program);
        system.fails = Some("unload");
        self.assert_fails(&system, "unload fails");
        assert_eq!(system.calls(), ["unload"]);
        assert!(!self.places.job_files[0].exists() && !self.places.kept_folder.exists());
        assert!(*system.loaded.borrow());
        system.fails = None;
        system
    }
}

#[test]
fn a_job_that_outlived_its_files_is_removed_by_the_next_run() {
    let setup = setup("own-outlived");
    let system = setup.only_loaded();
    setup.assert_removed(&system);
    assert!(!*system.loaded.borrow());
}

#[test]
fn a_job_that_outlived_its_files_is_for_any_copy_to_remove() {
    let setup = setup("own-outlived-other");
    let system = setup.only_loaded();
    let outcome = remove_own(&setup.places, &system, &setup.other());
    assert!(matches!(outcome, EntryRemoval::Removed), "{outcome:?}");
    assert_eq!(system.calls(), ["unload"]);
    setup.assert_nothing_there(&system);
}

#[test]
fn a_job_that_still_cannot_be_unloaded_is_an_error_each_time() {
    let setup = setup("own-outlived-fails");
    let mut system = setup.only_loaded();
    system.fails = Some("unload");
    for _ in 0..2 {
        setup.assert_fails(&system, "unload fails");
        assert_eq!(system.calls(), ["unload"]);
    }
    system.fails = None;
    setup.assert_removed(&system);
}

#[test]
fn without_files_a_system_that_does_not_answer_is_an_error() {
    let setup = setup("own-unanswered");
    let mut system = Fake::new(&setup.places);
    system.fails = Some("is_any_part_left");
    setup.assert_fails(&system, "is_any_part_left fails");
    assert!(system.calls().is_empty(), "nothing is unloaded on a guess");
}

/// What a caller tells a person before the removal from [`watched_program`], and what the removal
/// then does: "nothing", "removed", "kept" or "failed" each.
pub(crate) fn look_and_run(
    places: &WatcherPlaces,
    system: &impl WatcherSystem,
    asking: &Path,
) -> [&'static str; 2] {
    let look = match watched_program(places, system, asking) {
        Ok(None) => "nothing",
        Ok(Some(named)) => match crate::kept_for(&named, asking, |path| fs::canonicalize(path)) {
            None => "removed",
            Some(_) => "kept",
        },
        Err(_) => "failed",
    };
    let run = match remove_own(places, system, asking) {
        EntryRemoval::NothingThere => "nothing",
        EntryRemoval::Removed => "removed",
        EntryRemoval::Kept(_) => "kept",
        EntryRemoval::Failed(_) => "failed",
    };
    [look, run]
}

/// Brings the watcher into a state and gives its system.
type State = fn(&Setup) -> Fake;

#[test]
fn the_look_says_what_the_removal_then_does() {
    let states: [(&str, State, &str); 8] = [
        ("nothing", |setup| Fake::new(&setup.places), "nothing"),
        ("own", |setup| setup.watching(&setup.app.program), "removed"),
        (
            "of-a-gone-program",
            |setup| setup.watching(&setup.dir.join("gone/toolcrab")),
            "removed",
        ),
        ("of-another", |setup| setup.watching(&setup.other()), "kept"),
        ("no-identity", Setup::installed, "removed"),
        ("only-loaded", Setup::only_loaded, "removed"),
        (
            "only-kept-of-another",
            |setup| {
                let system = setup.watching(&setup.other());
                fs::remove_file(&setup.places.job_files[0]).unwrap();
                system
            },
            "kept",
        ),
        (
            "no-answer",
            |setup| {
                let mut system = Fake::new(&setup.places);
                system.fails = Some("is_any_part_left");
                system
            },
            "failed",
        ),
    ];
    for (name, state, expected) in states {
        let setup = setup(&format!("own-look-{name}"));
        let system = state(&setup);
        let both = look_and_run(&setup.places, &system, &setup.app.program);
        assert_eq!(both, [expected; 2], "{name}");
    }
}

#[test]
fn a_look_changes_nothing() {
    let states: [(&str, State); 2] = [
        ("whole", |setup| setup.watching(&setup.app.program)),
        ("only-loaded", Setup::only_loaded),
    ];
    for (name, state) in states {
        let setup = setup(&format!("own-look-only-{name}"));
        let system = state(&setup);
        let before = files_in(&setup.dir);
        assert_eq!(
            watched_program(&setup.places, &system, &setup.app.program).unwrap(),
            Some(EntryProgram::Path(setup.app.program.clone())),
            "{name}"
        );
        assert!(system.calls().is_empty() && *system.loaded.borrow());
        assert_eq!(files_in(&setup.dir), before, "{name}");
    }
}

#[test]
fn the_system_is_asked_for_the_job_only_when_no_part_is_on_the_disk() {
    let setup = setup("own-asked");
    let system = setup.watching(&setup.other());
    *system.asked.borrow_mut() = 0;
    assert!(matches!(setup.remove(&system), EntryRemoval::Kept(_)));
    assert_eq!(*system.asked.borrow(), 0);

    fs::write(setup.identity_file(), identity(&setup.app.program, 1)).unwrap();
    assert!(matches!(setup.remove(&system), EntryRemoval::Removed));
    assert_eq!(*system.asked.borrow(), 0);

    system.calls();
    setup.assert_nothing_there(&system);
    assert_eq!(*system.asked.borrow(), 1);
}

#[cfg(unix)]
#[test]
fn a_part_that_cannot_be_looked_at_is_an_error_and_nothing_is_removed() {
    use std::os::unix::fs::PermissionsExt;

    let setup = setup("own-unreadable");
    let system = setup.watching(&setup.app.program);
    let before = files_in(&setup.dir);
    let agents = setup.places.job_files[0].parent().unwrap();
    fs::set_permissions(agents, fs::Permissions::from_mode(0o000)).unwrap();
    let both = look_and_run(&setup.places, &system, &setup.app.program);
    fs::set_permissions(agents, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(both, ["failed"; 2]);
    assert!(system.calls().is_empty());
    assert_eq!(files_in(&setup.dir), before);
}

#[test]
fn the_macos_places_are_the_launch_agents_and_the_data_folder() {
    let places = WatcherPlaces::macos(Path::new("/Users/me"), Path::new("/data"));
    assert_eq!(
        places,
        WatcherPlaces {
            job_files: vec![
                "/Users/me/Library/LaunchAgents/org.toolcrab.Toolcrab.removal.plist".into()
            ],
            kept_folder: "/data/removal".into(),
        }
    );
}

#[test]
fn the_linux_places_are_the_user_units_and_the_data_folder() {
    let places = WatcherPlaces::linux(Path::new("/home/me/.config"), Path::new("/data"));
    assert_eq!(
        places,
        WatcherPlaces {
            job_files: vec![
                "/home/me/.config/systemd/user/toolcrab-removal.path".into(),
                "/home/me/.config/systemd/user/toolcrab-removal.service".into(),
            ],
            kept_folder: "/data/removal".into(),
        }
    );
}
