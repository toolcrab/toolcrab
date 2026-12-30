use std::cell::RefCell;
use std::collections::HashMap;

use super::*;

const APP: &str = "/apps/Toolcrab.app";
const PROGRAM: &str = "/apps/Toolcrab.app/Contents/MacOS/toolcrab";
const KNOWN: &str = "/known/Toolcrab.app";
const KNOWN_PROGRAM: &str = "/known/Toolcrab.app/Contents/MacOS/toolcrab";
const ELSEWHERE: &str = "/elsewhere/Renamed.app";
const TRASHED: &str = "/trash/Toolcrab 2.app";
const APPIMAGE: &str = "/apps/Toolcrab-0.5.0-linux-x86_64.AppImage";
const NEW_APPIMAGE: &str = "Toolcrab-0.6.0-linux-x86_64.AppImage";
const PACKAGED: &str = "/usr/bin/toolcrab";
const INODE: u64 = 7;
const DEVICE: u64 = 3;
const OURS: FileId = FileId {
    device: DEVICE,
    inode: INODE,
    created: Some(SystemTime::UNIX_EPOCH),
};

/// A computer from which the app is gone, until a test says otherwise. Every call is noted.
struct Fake {
    programs: HashMap<PathBuf, Presence>,
    ids: HashMap<PathBuf, Lookup<FileId>>,
    device: Lookup<u64>,
    resolved: Lookup<PathBuf>,
    by_id: Lookup<PathBuf>,
    trash_unreadable: bool,
    /// The files in [`APPIMAGE`]'s folder.
    files: Lookup<Vec<&'static str>>,
    calls: RefCell<Vec<&'static str>>,
}

impl Fake {
    fn gone() -> Self {
        Fake {
            programs: HashMap::new(),
            ids: HashMap::new(),
            device: Lookup::Found(DEVICE),
            resolved: Lookup::Nothing,
            by_id: Lookup::Nothing,
            trash_unreadable: false,
            files: Lookup::Nothing,
            calls: RefCell::default(),
        }
    }

    fn program(mut self, path: &str, presence: Presence) -> Self {
        self.programs.insert(path.into(), presence);
        self
    }

    fn id(mut self, path: impl Into<PathBuf>, id: Lookup<FileId>) -> Self {
        self.ids.insert(path.into(), id);
        self
    }

    fn resolved(mut self, path: impl Into<PathBuf>) -> Self {
        self.resolved = Lookup::Found(path.into());
        self
    }

    fn by_id(mut self, path: impl Into<PathBuf>) -> Self {
        self.by_id = Lookup::Found(path.into());
        self
    }

    fn note(&self, call: &'static str) {
        self.calls.borrow_mut().push(call);
    }
}

impl System for Fake {
    fn presence(&self, path: &Path) -> Presence {
        self.note("presence");
        self.programs
            .get(path)
            .copied()
            .unwrap_or(Presence::Missing)
    }

    fn file_id(&self, path: &Path) -> Lookup<FileId> {
        self.note("file_id");
        self.ids.get(path).cloned().unwrap_or(Lookup::Nothing)
    }

    fn volume_of(&self, _: &Path) -> Result<SavedVolume> {
        Ok(SavedVolume {
            mount_point: "/".into(),
            uuid: None,
        })
    }

    fn device(&self, _: &SavedVolume) -> Lookup<u64> {
        self.note("device");
        self.device.clone()
    }

    fn bookmark(&self, _: &Path) -> Result<Option<Vec<u8>>> {
        Ok(Some(vec![0, 255]))
    }

    fn resolve(&self, bookmark: &[u8]) -> Lookup<PathBuf> {
        self.note("resolve");
        assert_eq!(bookmark, [0, 255]);
        self.resolved.clone()
    }

    fn path_of(&self, id: FileId, app: &Path) -> Lookup<PathBuf> {
        self.note("path_of");
        assert_eq!(id, OURS);
        assert!(
            app.starts_with("/apps") || app == Path::new(PACKAGED),
            "{app:?}"
        );
        self.by_id.clone()
    }

    fn in_trash(&self, path: &Path) -> Option<bool> {
        self.note("in_trash");
        (!self.trash_unreadable).then(|| path.starts_with("/trash"))
    }

    fn file_in(&self, folder: &Path, wanted: &dyn Fn(&OsStr) -> bool) -> Lookup<PathBuf> {
        self.note("file_in");
        assert_eq!(Some(folder), Path::new(APPIMAGE).parent());
        match &self.files {
            Lookup::Found(names) => names
                .iter()
                .find(|name| wanted(OsStr::new(name)))
                .map_or(Lookup::Nothing, |name| Lookup::Found(folder.join(name))),
            Lookup::Nothing => Lookup::Nothing,
            Lookup::Unreadable => Lookup::Unreadable,
        }
    }
}

/// An empty folder of the test `name`, removed when dropped.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("toolcrab-removal-reader-{name}-{pid}"));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Folder(fs::canonicalize(path).unwrap())
    }

    /// Saves the app of a [`Fake`] computer.
    fn saved(name: &str) -> Self {
        let folder = Self::new(name);
        let system = Fake::gone()
            .program(PROGRAM, Presence::Present)
            .id(APP, Lookup::Found(OURS));
        save_with(&system, &folder.0, APP.as_ref(), PROGRAM.as_ref()).unwrap();
        folder
    }

    fn read(&self, system: &Fake) -> Facts {
        self.read_stranded(system, &|_| Lookup::Nothing)
    }

    fn read_stranded(&self, system: &Fake, stranded: &dyn Fn(&Path) -> Lookup<PathBuf>) -> Facts {
        read_facts_with(system, &self.0, &[APP.into(), KNOWN.into()], stranded)
    }

    fn identity(&self) -> PathBuf {
        self.0.join(IDENTITY_FILE)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn gone() -> Facts {
    Facts {
        program: Presence::Missing,
        same_file: Lookup::Nothing,
        app_at_known_place: Lookup::Nothing,
        stranded: Lookup::Nothing,
        volume: Volume::Mounted,
    }
}

fn at(path: &str) -> Lookup<Place> {
    Lookup::Found(Place::At(path.into()))
}

#[test]
fn a_program_at_its_path_ends_the_search() {
    let folder = Folder::saved("present");
    let system = Fake::gone()
        .program(PROGRAM, Presence::Present)
        .resolved(APP)
        .id(APP, Lookup::Found(OURS));
    let facts = folder.read_stranded(&system, &|_| panic!("searched"));
    let expected = Facts {
        program: Presence::Present,
        volume: Volume::Mounted,
        ..unknown()
    };
    assert_eq!(facts, expected);
    assert_eq!(*system.calls.borrow(), ["presence"]);
}

#[test]
fn an_app_that_is_nowhere_gives_a_complete_search_without_a_result() {
    assert_eq!(Folder::saved("gone").read(&Fake::gone()), gone());
}

#[test]
fn the_same_file_is_found_by_bookmark_or_file_id_in_the_trash_or_elsewhere() {
    let folder = Folder::saved("same-file");
    for (path, expected) in [
        (TRASHED, Lookup::Found(Place::Trash)),
        ("/trash/folder/Toolcrab.app", Lookup::Found(Place::Trash)),
        (ELSEWHERE, at(ELSEWHERE)),
    ] {
        let facts = Facts {
            same_file: expected,
            ..gone()
        };
        let by_bookmark = Fake::gone().resolved(path).id(path, Lookup::Found(OURS));
        assert_eq!(folder.read(&by_bookmark), facts, "bookmark, {path}");
        assert!(!by_bookmark.calls.borrow().contains(&"path_of"));

        let mut by_id = Fake::gone().by_id(path).id(path, Lookup::Found(OURS));
        assert_eq!(folder.read(&by_id), facts, "file id, {path}");
        by_id.resolved = Lookup::Unreadable;
        assert_eq!(folder.read(&by_id), facts, "a bad bookmark, {path}");
    }
}

#[test]
fn a_bookmark_that_falls_back_to_the_old_path_does_not_count() {
    let folder = Folder::saved("fallback");
    let new_app = [
        FileId { inode: 8, ..OURS },
        FileId { device: 4, ..OURS },
        FileId {
            created: Some(SystemTime::UNIX_EPOCH + std::time::Duration::from_nanos(1)),
            ..OURS
        },
        FileId {
            created: None,
            ..OURS
        },
    ];
    for new_app in new_app {
        let system = Fake::gone().resolved(APP).id(APP, Lookup::Found(new_app));
        assert_eq!(folder.read(&system), gone(), "{new_app:?}");
        let system = system.by_id(TRASHED).id(TRASHED, Lookup::Found(OURS));
        assert_eq!(
            folder.read(&system).same_file,
            Lookup::Found(Place::Trash),
            "{new_app:?}, the old one is in the Trash"
        );
    }
}

#[test]
fn a_path_that_is_empty_by_the_time_it_is_checked_does_not_count() {
    let folder = Folder::saved("vanished");
    let system = Fake::gone().resolved(TRASHED).by_id(TRASHED);
    assert_eq!(folder.read(&system), gone());
}

#[test]
fn a_search_for_the_same_file_that_fails_is_unreadable() {
    let folder = Folder::saved("same-file-unreadable");
    let mut bookmark = Fake::gone();
    bookmark.resolved = Lookup::Unreadable;
    let mut file_id = Fake::gone();
    file_id.by_id = Lookup::Unreadable;
    let found = Fake::gone()
        .resolved(TRASHED)
        .id(TRASHED, Lookup::Unreadable);
    let mut trash = Fake::gone()
        .resolved(TRASHED)
        .id(TRASHED, Lookup::Found(OURS));
    trash.trash_unreadable = true;
    for (name, system) in [
        ("bookmark", bookmark),
        ("file id", file_id),
        ("found file", found),
        ("trash", trash),
    ] {
        let facts = Facts {
            same_file: Lookup::Unreadable,
            ..gone()
        };
        assert_eq!(folder.read(&system), facts, "{name}");
    }
}

#[test]
fn an_unreadable_program_does_not_stop_the_other_searches() {
    let folder = Folder::saved("program-unreadable");
    let system = Fake::gone()
        .program(PROGRAM, Presence::Unreadable)
        .resolved(ELSEWHERE)
        .id(ELSEWHERE, Lookup::Found(OURS));
    let facts = folder.read(&system);
    assert_eq!(facts.program, Presence::Unreadable);
    assert_eq!(facts.same_file, at(ELSEWHERE));
}

#[test]
fn without_its_volume_the_same_file_is_not_searched() {
    let folder = Folder::saved("volume");
    for (device, volume) in [
        (Lookup::Nothing, Volume::Away),
        (Lookup::Unreadable, Volume::Unreadable),
    ] {
        let mut system = Fake::gone().resolved(APP);
        system.device = device;
        let facts = Facts {
            same_file: Lookup::Unreadable,
            volume,
            ..gone()
        };
        assert_eq!(folder.read(&system), facts);
        assert!(!system.calls.borrow().contains(&"resolve"));
    }
}

#[test]
fn a_known_place_counts_only_with_the_program_in_it() {
    let folder = Folder::saved("known");
    for (path, presence, expected) in [
        (
            KNOWN_PROGRAM,
            Presence::Present,
            Lookup::Found(KNOWN.into()),
        ),
        (KNOWN, Presence::Present, Lookup::Nothing),
        (KNOWN_PROGRAM, Presence::Unreadable, Lookup::Unreadable),
    ] {
        let facts = Facts {
            app_at_known_place: expected,
            ..gone()
        };
        let system = Fake::gone().program(path, presence);
        assert_eq!(folder.read(&system), facts, "{path} {presence:?}");
    }
}

#[test]
fn an_app_that_is_a_single_file_is_found_at_a_known_place() {
    let folder = Folder::new("single-file");
    let app = Path::new("/apps/toolcrab");
    let saving = Fake::gone()
        .program("/apps/toolcrab", Presence::Present)
        .id(app, Lookup::Found(OURS));
    save_with(&saving, &folder.0, app, app).unwrap();
    let system = Fake::gone().program("/known/toolcrab", Presence::Present);
    let known = PathBuf::from("/known/toolcrab");
    let facts = read_facts_with(&system, &folder.0, std::slice::from_ref(&known), &|_| {
        Lookup::Nothing
    });
    let Lookup::Found(found) = facts.app_at_known_place else {
        panic!("{facts:?}");
    };
    assert_eq!(found.as_os_str(), known.as_os_str());
}

/// What the watcher concludes on Linux after the single file `app` was deleted, with `files` in the
/// folder of [`APPIMAGE`], and the calls it made.
fn after_deleting(
    app: &str,
    files: Lookup<Vec<&'static str>>,
) -> (crate::removal_watch::Verdict, Vec<&'static str>) {
    let folder = Folder::new(&app.replace('/', "-"));
    let saving = Fake::gone()
        .program(app, Presence::Present)
        .id(app, Lookup::Found(OURS));
    save_with(&saving, &folder.0, app.as_ref(), app.as_ref()).unwrap();
    let mut system = Fake::gone();
    system.files = files;
    let facts = read_facts_with(&system, &folder.0, &[PACKAGED.into()], &|_| Lookup::Nothing);
    let calls = system.calls.take();
    (crate::removal_watch::classify(&facts), calls)
}

#[test]
fn only_another_toolcrab_appimage_beside_a_deleted_one_keeps_the_question_away() {
    use crate::removal_watch::{NotRemoved, Removal, Verdict};

    let gone = || Verdict::Removed(Removal::Gone);
    let own_name = APPIMAGE.strip_prefix("/apps/").unwrap();
    for (files, expected) in [
        (
            Lookup::Found(vec!["notes.txt", NEW_APPIMAGE]),
            Verdict::NotRemoved(NotRemoved::Moved(Path::new("/apps").join(NEW_APPIMAGE))),
        ),
        (
            Lookup::Found(vec!["notes.txt", "Other-1.0-linux-x86_64.AppImage"]),
            gone(),
        ),
        (Lookup::Found(vec![own_name]), gone()),
        (Lookup::Nothing, gone()),
        (Lookup::Unreadable, Verdict::NotRemoved(NotRemoved::Unknown)),
    ] {
        let (verdict, _) = after_deleting(APPIMAGE, files.clone());
        assert_eq!(verdict, expected, "{files:?}");
    }
}

#[test]
fn nothing_is_searched_beside_a_packaged_program_or_an_app_folder() {
    use crate::removal_watch::{Removal, Verdict};

    let (verdict, calls) = after_deleting(PACKAGED, Lookup::Found(vec![NEW_APPIMAGE]));
    assert_eq!(verdict, Verdict::Removed(Removal::Gone));
    assert!(!calls.contains(&"file_in"));

    let mut system = Fake::gone();
    system.files = Lookup::Found(vec![NEW_APPIMAGE]);
    assert_eq!(Folder::saved("beside-bundle").read(&system), gone());
    assert!(!system.calls.borrow().contains(&"file_in"));
}

#[test]
fn an_appimage_is_known_by_its_name() {
    for (name, ours) in [
        (NEW_APPIMAGE, true),
        ("Toolcrab-1.1.0-beta.3-linux-aarch64.AppImage", true),
        ("Toolcrab-0.6.0-linux-x86_64 (1).AppImage", true),
        ("Toolcrab.AppImage", true),
        ("Toolcrabs-1.0.AppImage", false),
        ("toolcrab-0.6.0-linux-x86_64.AppImage", false),
        ("Toolcrab-0.6.0-linux-x86_64.appimage", false),
        ("Toolcrab-0.6.0-linux-x86_64.AppImage.part", false),
        (
            ".toolcrab-update-Toolcrab-0.6.0-linux-x86_64.AppImage",
            false,
        ),
        ("My Toolcrab.AppImage", false),
        ("Toolcrab-0.6.0-linux-x86_64.deb", false),
        ("Toolcrab", false),
        ("", false),
    ] {
        assert_eq!(is_appimage_name(OsStr::new(name)), ours, "{name}");
    }
}

#[test]
fn only_a_file_or_a_link_to_one_is_found_in_a_folder() {
    let folder = Folder::new("file-in");
    let find = |name: &str| file_in(&folder.0, &|entry| entry == name);
    let path = |name: &str| folder.0.join(name);
    fs::write(path("file"), "program").unwrap();
    fs::create_dir(path("folder")).unwrap();
    std::os::unix::fs::symlink(path("file"), path("link")).unwrap();
    std::os::unix::fs::symlink(path("missing"), path("dead-link")).unwrap();
    std::os::unix::fs::symlink(path("loop"), path("loop")).unwrap();
    for (name, expected) in [
        ("file", Lookup::Found(path("file"))),
        ("link", Lookup::Found(path("link"))),
        ("folder", Lookup::Nothing),
        ("dead-link", Lookup::Nothing),
        ("missing", Lookup::Nothing),
        ("loop", Lookup::Unreadable),
    ] {
        assert_eq!(find(name), expected, "{name}");
    }
    let any = |_: &OsStr| true;
    assert_eq!(file_in(&path("missing"), &any), Lookup::Nothing);
    assert_eq!(file_in(&path("file"), &any), Lookup::Nothing);
    assert_eq!(file_in(&path("loop"), &any), Lookup::Unreadable);
}

#[test]
fn a_stranded_copy_is_searched_beside_the_app_and_each_known_place() {
    let folder = Folder::saved("stranded");
    let aside = || Lookup::Found(PathBuf::from("/aside"));
    for place in [APP, KNOWN] {
        let found = folder.read_stranded(&Fake::gone(), &|asked| {
            if asked == Path::new(place) {
                aside()
            } else {
                Lookup::Unreadable
            }
        });
        assert_eq!(found.stranded, aside(), "{place}");
        let failed = folder.read_stranded(&Fake::gone(), &|asked| {
            if asked == Path::new(place) {
                Lookup::Unreadable
            } else {
                Lookup::Nothing
            }
        });
        assert_eq!(failed.stranded, Lookup::Unreadable, "{place}");
    }
}

#[test]
fn the_kept_copy_is_never_reported() {
    let folder = Folder::saved("kept");
    let kept = folder.0.join("Toolcrab");
    let program = kept.join("Contents/MacOS/toolcrab");
    let system = Fake::gone()
        .program(program.to_str().unwrap(), Presence::Present)
        .resolved(&kept)
        .by_id(&kept)
        .id(&kept, Lookup::Found(OURS));
    let read = |folder: &Path| {
        let places = [kept.clone()];
        read_facts_with(&system, folder, &places, &|_| Lookup::Found(kept.clone()))
    };
    assert_eq!(read(&folder.0), gone());
}

#[cfg(unix)]
#[test]
fn the_kept_copy_is_known_through_a_link() {
    let folder = Folder::new("kept-link");
    let (real, link) = (folder.0.join("removal"), folder.0.join("link"));
    fs::create_dir_all(real.join("Toolcrab")).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert!(is_inside(&link, &real.join("Toolcrab")));
    assert!(is_inside(&real, &link.join("Toolcrab")));
    assert!(!is_inside(&real, &folder.0.join("removal-other")));
    assert!(!is_inside(&real, &folder.0));
}

#[test]
fn a_saved_file_that_cannot_be_used_makes_every_fact_unreadable() {
    let folder = Folder::saved("saved-file");
    let system = Fake::gone();
    let whole = fs::read(folder.identity()).unwrap();
    let mut old: serde_json::Value = serde_json::from_slice(&whole).unwrap();
    old["format"] = 0.into();
    let mut newer = old.clone();
    newer["format"] = (FORMAT + 1).into();
    let mut unnamed = old.clone();
    unnamed.as_object_mut().unwrap().remove("format");
    let mut incomplete = old.clone();
    incomplete["format"] = FORMAT.into();
    incomplete.as_object_mut().unwrap().remove("inode");
    for (name, bytes) in [
        ("empty", Vec::new()),
        ("half", whole[..whole.len() / 2].to_vec()),
        ("without its last byte", whole[..whole.len() - 1].to_vec()),
        ("older format", old.to_string().into()),
        ("newer format", newer.to_string().into()),
        ("no format", unnamed.to_string().into()),
        ("a field is missing", incomplete.to_string().into()),
    ] {
        fs::write(folder.identity(), bytes).unwrap();
        assert_eq!(folder.read(&system), unknown(), "{name}");
    }
    fs::remove_file(folder.identity()).unwrap();
    assert_eq!(folder.read(&system), unknown(), "missing");
    assert!(system.calls.borrow().is_empty());
    fs::write(folder.identity(), whole).unwrap();
    assert_eq!(folder.read(&system), gone(), "whole again");
}

#[test]
fn the_saved_program_is_the_one_that_was_saved_or_an_error() {
    let folder = Folder::saved("saved-program");
    assert_eq!(saved_program(&folder.0).unwrap(), Path::new(PROGRAM));

    let whole = fs::read(folder.identity()).unwrap();
    fs::write(folder.identity(), &whole[..whole.len() / 2]).unwrap();
    let error = saved_program(&folder.0).unwrap_err();
    assert_eq!(error.to_string(), "the saved app is damaged");
    fs::remove_file(folder.identity()).unwrap();
    let error = saved_program(&folder.0).unwrap_err();
    assert_eq!(error.to_string(), "cannot read the saved app");
}

#[test]
fn the_same_warning_is_logged_once_and_a_changed_one_again() {
    let folder = Folder::new("warned-once");
    let warned = Mutex::default();
    let mut lines = Vec::new();
    let mut look = |format: u32| {
        fs::write(folder.identity(), format!(r#"{{"format":{format}}}"#)).unwrap();
        let error = load(&folder.0).unwrap_err();
        warn_once(&warned, &error, |line| lines.push(line.to_string()));
    };
    for _ in 0..17 {
        look(4242);
    }
    look(4243);
    look(4242);
    assert_eq!(
        lines,
        [
            "removal: the saved app has the unknown format 4242",
            "removal: the saved app has the unknown format 4243",
        ]
    );
}

#[test]
fn a_look_at_a_damaged_file_warns_through_the_list_of_this_process() {
    let folder = Folder::new("warned-list");
    fs::write(folder.identity(), r#"{"format":4244}"#).unwrap();
    let line = "removal: the saved app has the unknown format 4244";
    let warned = || WARNED.lock().unwrap().contains(line);
    assert!(!warned());
    assert_eq!(folder.read(&Fake::gone()), unknown());
    assert!(warned());
}

#[test]
fn an_app_that_cannot_be_identified_leaves_the_older_file() {
    let folder = Folder::saved("refused");
    let before = fs::read(folder.identity()).unwrap();
    let whole = || {
        Fake::gone()
            .program(PROGRAM, Presence::Present)
            .id(APP, Lookup::Found(FileId { inode: 9, ..OURS }))
    };
    let kept = folder.0.join("Toolcrab");
    let kept_system = Fake::gone()
        .program(kept.to_str().unwrap(), Presence::Present)
        .id(&kept, Lookup::Found(OURS));
    let refused: [(&str, Fake, &Path, &Path); 6] = [
        ("missing", Fake::gone(), APP.as_ref(), PROGRAM.as_ref()),
        (
            "unreadable",
            whole().program(PROGRAM, Presence::Unreadable),
            APP.as_ref(),
            PROGRAM.as_ref(),
        ),
        (
            "no file id",
            whole().id(APP, Lookup::Unreadable),
            APP.as_ref(),
            PROGRAM.as_ref(),
        ),
        ("not inside", whole(), KNOWN.as_ref(), PROGRAM.as_ref()),
        ("relative", whole(), "a".as_ref(), "a/b".as_ref()),
        ("the kept copy", kept_system, &kept, &kept),
    ];
    for (name, system, app, program) in refused {
        assert!(
            save_with(&system, &folder.0, app, program).is_err(),
            "{name}"
        );
        assert_eq!(fs::read(folder.identity()).unwrap(), before, "{name}");
    }
    save_with(&whole(), &folder.0, APP.as_ref(), PROGRAM.as_ref()).unwrap();
    assert_eq!(load(&folder.0).unwrap().inode, 9, "renewed");
}

#[cfg(target_os = "macos")]
mod on_this_mac {
    use super::*;

    /// An app folder in a temp folder, saved with the real calls.
    struct Installed {
        folder: Folder,
        app: PathBuf,
        program: PathBuf,
    }

    impl Installed {
        fn new(name: &str) -> Self {
            let folder = Folder::new(name);
            let app = folder.0.join("Tool crab é.app");
            let program = app.join("Contents/MacOS/toolcrab");
            make(&program);
            let installed = Installed {
                folder,
                app,
                program,
            };
            save(&installed.removal(), &installed.app, &installed.program).unwrap();
            installed
        }

        fn removal(&self) -> PathBuf {
            self.folder.0.join("removal")
        }

        fn read(&self) -> Facts {
            read_facts(&self.removal(), std::slice::from_ref(&self.app), &|_| {
                Lookup::Nothing
            })
        }
    }

    fn make(program: &Path) {
        fs::create_dir_all(program.parent().unwrap()).unwrap();
        fs::write(program, "program").unwrap();
    }

    #[test]
    fn an_untouched_app_is_present() {
        let facts = Installed::new("mac-untouched").read();
        assert_eq!(facts.program, Presence::Present);
    }

    #[test]
    fn a_deleted_app_is_nowhere() {
        let installed = Installed::new("mac-deleted");
        fs::remove_dir_all(&installed.app).unwrap();
        assert_eq!(installed.read(), gone());
    }

    #[test]
    fn a_renamed_app_is_found_at_its_new_path_by_each_search() {
        let installed = Installed::new("mac-renamed");
        let new = installed.folder.0.join("other/Renamed.app");
        fs::create_dir_all(new.parent().unwrap()).unwrap();
        fs::rename(&installed.app, &new).unwrap();
        let facts = Facts {
            same_file: Lookup::Found(Place::At(new.clone())),
            ..gone()
        };
        assert_eq!(installed.read(), facts);

        let system = this_system().unwrap();
        let mut identity = load(&installed.removal()).unwrap();
        let bookmark = identity.bookmark.take().unwrap();
        assert_eq!(system.resolve(&bookmark), Lookup::Found(new));
        let json = serde_json::to_vec(&identity).unwrap();
        fs::write(installed.removal().join(IDENTITY_FILE), json).unwrap();
        assert_eq!(installed.read(), facts, "without a bookmark");
    }

    #[test]
    fn a_new_app_at_the_same_path_is_present_and_is_not_the_same_file() {
        let installed = Installed::new("mac-replaced");
        fs::remove_dir_all(&installed.app).unwrap();
        make(&installed.program);
        assert_eq!(installed.read().program, Presence::Present);
        fs::remove_file(&installed.program).unwrap();
        assert_eq!(installed.read(), gone(), "a folder without a program");
    }

    #[test]
    fn another_or_no_volume_at_the_mount_point_is_away() {
        let installed = Installed::new("mac-volume");
        let system = this_system().unwrap();
        let volume = load(&installed.removal()).unwrap().volume;
        let Lookup::Found(id) = system.file_id(&installed.app) else {
            panic!("no file id");
        };
        assert_eq!(system.device(&volume), Lookup::Found(id.device));
        assert!(volume.uuid.is_some());
        let other = |mount_point: PathBuf, uuid: Option<&str>| {
            system.device(&SavedVolume {
                mount_point,
                uuid: uuid.map(String::from).or(volume.uuid.clone()),
            })
        };
        let missing = installed.folder.0.join("missing");
        assert_eq!(other(missing, None), Lookup::Nothing);
        assert_eq!(other(installed.app.clone(), None), Lookup::Nothing);
        let mount_point = volume.mount_point.clone();
        assert_eq!(other(mount_point, Some("other")), Lookup::Nothing);
    }

    #[test]
    fn a_refused_folder_and_a_damaged_bookmark_are_unreadable() {
        use std::os::unix::fs::PermissionsExt;

        let installed = Installed::new("mac-refused");
        let system = this_system().unwrap();
        assert_eq!(system.resolve(b"no bookmark"), Lookup::Unreadable);
        let contents = installed.app.join("Contents");
        fs::set_permissions(&contents, fs::Permissions::from_mode(0o000)).unwrap();
        let facts = installed.read();
        fs::set_permissions(&contents, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(facts.program, Presence::Unreadable);
        assert_eq!(facts.app_at_known_place, Lookup::Unreadable);
    }
}

#[cfg(target_os = "linux")]
mod on_this_linux {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use super::*;
    use crate::linux::removal_facts::Linux;

    const NAME: &str = "Tool crab é 100%.AppImage";

    /// A home folder in a temp folder with an AppImage in `Apps/tools`, saved with the real calls.
    struct Installed {
        folder: Folder,
        system: Linux,
        app: PathBuf,
    }

    impl Installed {
        fn new(name: &str) -> Self {
            let folder = Folder::new(name);
            let home = folder.0.join("home");
            let app = home.join("Apps/tools").join(NAME);
            fs::create_dir_all(app.parent().unwrap()).unwrap();
            fs::write(&app, "program").unwrap();
            let system = Linux {
                trash: home.join(".local/share/Trash"),
                home,
            };
            let installed = Installed {
                folder,
                system,
                app,
            };
            installed.save();
            installed
        }

        fn save(&self) {
            save_with(&self.system, &self.removal(), &self.app, &self.app).unwrap();
        }

        fn removal(&self) -> PathBuf {
            self.folder.0.join("removal")
        }

        fn read(&self) -> Facts {
            let known = std::slice::from_ref(&self.app);
            read_facts_with(&self.system, &self.removal(), known, &|_| Lookup::Nothing)
        }

        /// Moves `item` to the Trash as `name`, with the record of its old path.
        fn trash(&self, item: &Path, name: &str) {
            let trash = &self.system.trash;
            fs::create_dir_all(trash.join("files")).unwrap();
            fs::create_dir_all(trash.join("info")).unwrap();
            let path =
                crate::linux::selection::percent_encode(&crate::linux::selection::path_bytes(item));
            let record = format!("[Trash Info]\nPath={path}\nDeletionDate=2026-12-29T10:00:00\n");
            fs::write(trash.join("info").join(format!("{name}.trashinfo")), record).unwrap();
            fs::rename(item, trash.join("files").join(name)).unwrap();
        }
    }

    fn same_file(place: Lookup<Place>) -> Facts {
        Facts {
            same_file: place,
            ..gone()
        }
    }

    #[test]
    fn an_untouched_or_replaced_app_is_present() {
        let installed = Installed::new("linux-present");
        assert_eq!(installed.read().program, Presence::Present);
        let new = installed.app.with_extension("new");
        fs::write(&new, "new program").unwrap();
        let old = fs::metadata(&installed.app).unwrap().ino();
        fs::rename(&new, &installed.app).unwrap();
        assert_ne!(fs::metadata(&installed.app).unwrap().ino(), old);
        assert_eq!(installed.read().program, Presence::Present);
        fs::remove_file(&installed.app).unwrap();
        assert_eq!(installed.read(), gone(), "the new one is removed too");
    }

    #[test]
    fn a_deleted_app_is_nowhere_with_or_without_its_folder() {
        let installed = Installed::new("linux-deleted");
        fs::remove_file(&installed.app).unwrap();
        assert_eq!(installed.read(), gone());
        fs::remove_dir_all(installed.system.home.join("Apps")).unwrap();
        assert_eq!(installed.read(), gone());
    }

    #[test]
    fn another_toolcrab_appimage_beside_the_deleted_one_is_found() {
        let installed = Installed::new("linux-beside");
        let new = installed.app.with_file_name(NEW_APPIMAGE);
        fs::write(&new, "new program").unwrap();
        fs::remove_file(&installed.app).unwrap();
        let facts = read_facts_with(&installed.system, &installed.removal(), &[], &|_| {
            Lookup::Nothing
        });
        let expected = Facts {
            app_at_known_place: Lookup::Found(new),
            ..gone()
        };
        assert_eq!(facts, expected);
    }

    #[test]
    fn a_new_file_with_the_inode_of_the_deleted_app_is_not_the_app() {
        let installed = Installed::new("linux-inode");
        let beside = installed.app.with_extension("other");
        fs::rename(&installed.app, &beside).unwrap();
        assert_eq!(
            installed.read(),
            same_file(Lookup::Found(Place::At(beside)))
        );
        let mut identity = load(&installed.removal()).unwrap();
        let created = identity.created.expect("a file system with creation times");
        identity.created = Some(created - std::time::Duration::from_nanos(1));
        let json = serde_json::to_vec(&identity).unwrap();
        fs::write(installed.removal().join(IDENTITY_FILE), json).unwrap();
        assert_eq!(installed.read(), gone());
    }

    #[test]
    fn a_moved_app_is_found_beside_its_old_place_and_near_the_top_of_the_home_folder() {
        let installed = Installed::new("linux-moved");
        let home = &installed.system.home;
        let mut old = installed.app.clone();
        for (new, found) in [
            ("Apps/tools/renamed", true),
            ("T.AppImage", true),
            (".local/bin/toolcrab", true),
            ("a/b/c/toolcrab", false),
            ("a/b/toolcrab", true),
        ] {
            let new = home.join(new);
            fs::create_dir_all(new.parent().unwrap()).unwrap();
            fs::rename(&old, &new).unwrap();
            let expected = match found {
                true => Lookup::Found(Place::At(new.clone())),
                false => Lookup::Nothing,
            };
            assert_eq!(installed.read(), same_file(expected), "{new:?}");
            old = new;
        }
        fs::rename(home.join("a"), home.join("z")).unwrap();
        let expected = Lookup::Found(Place::At(home.join("z/b/toolcrab")));
        assert_eq!(installed.read(), same_file(expected), "a renamed folder");
    }

    #[test]
    fn an_app_outside_the_home_folder_is_found_beside_its_old_place() {
        let mut installed = Installed::new("linux-outside");
        installed.app = installed.folder.0.join("opt/toolcrab");
        fs::create_dir_all(installed.app.parent().unwrap()).unwrap();
        fs::write(&installed.app, "program").unwrap();
        installed.save();
        let new = installed.folder.0.join("opt/renamed");
        fs::rename(&installed.app, &new).unwrap();
        assert_eq!(installed.read(), same_file(Lookup::Found(Place::At(new))));
    }

    #[test]
    fn an_app_in_the_trash_is_found_under_any_name() {
        let installed = Installed::new("linux-trash");
        let other = installed.app.with_extension("older");
        fs::write(&other, "older").unwrap();
        installed.trash(&other, "T.AppImage");
        installed.trash(&installed.app, "T.2.AppImage");
        let info = installed.system.trash.join("info");
        let record = fs::read(info.join("T.2.AppImage.trashinfo")).unwrap();
        fs::write(info.join("T.AppImage.trashinfo"), &record).unwrap();
        fs::write(info.join("damaged.trashinfo"), "[Trash Info]\n").unwrap();
        let trashed = same_file(Lookup::Found(Place::Trash));
        assert_eq!(installed.read(), trashed, "two records for one path");
        fs::remove_dir_all(&info).unwrap();
        assert_eq!(installed.read(), trashed, "without a record");
        fs::remove_dir_all(&installed.system.trash).unwrap();
        assert_eq!(installed.read(), gone(), "the Trash was emptied");
    }

    #[test]
    fn an_app_in_a_folder_in_the_trash_is_found_by_the_record() {
        let installed = Installed::new("linux-trash-folder");
        installed.trash(&installed.system.home.join("Apps"), "Apps.2");
        let trashed = same_file(Lookup::Found(Place::Trash));
        assert_eq!(installed.read(), trashed);
    }

    #[test]
    fn a_refused_trash_is_unreadable_but_does_not_hide_a_moved_app() {
        let installed = Installed::new("linux-refused");
        let trash = &installed.system.trash;
        fs::create_dir_all(trash).unwrap();
        fs::set_permissions(trash, fs::Permissions::from_mode(0o000)).unwrap();
        let new = installed.system.home.join("T.AppImage");
        fs::rename(&installed.app, &new).unwrap();
        let moved = installed.read();
        fs::remove_file(&new).unwrap();
        let deleted = installed.read();
        fs::set_permissions(trash, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(moved, same_file(Lookup::Found(Place::At(new))));
        assert_eq!(deleted, same_file(Lookup::Unreadable));
    }

    #[test]
    fn another_or_no_volume_at_the_mount_point_is_away() {
        let installed = Installed::new("linux-volume");
        let volume = load(&installed.removal()).unwrap().volume;
        let device = fs::metadata(&installed.app).unwrap().dev();
        assert_eq!(installed.system.device(&volume), Lookup::Found(device));
        let missing = installed.folder.0.join("missing");
        for point in [missing, installed.system.home.clone()] {
            let volume = SavedVolume {
                mount_point: point,
                ..volume.clone()
            };
            assert_eq!(installed.system.device(&volume), Lookup::Nothing);
        }
        let other = SavedVolume {
            uuid: Some("other".into()),
            ..volume.clone()
        };
        let expected = match volume.uuid {
            Some(_) => Lookup::Nothing,
            None => Lookup::Unreadable,
        };
        assert_eq!(installed.system.device(&other), expected);
    }
}
