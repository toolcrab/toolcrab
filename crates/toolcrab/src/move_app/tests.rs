use std::cell::RefCell;
use std::ffi::OsString;
use std::fs;

use toolcrab_core::testing::TempDir;
use toolcrab_update::bundle::Output;

use super::*;

const OLD: &str = ".toolcrab-old-Toolcrab";
const HOME: &str = "/Users/me";
const DOWNLOADS: &str = "/Users/me/Downloads/Toolcrab.app";
const DISK_IMAGE: &str = "/Volumes/Toolcrab 0.1.5/Toolcrab.app";
const TRANSLOCATED: &str = "/private/var/folders/ab/T/AppTranslocation/1234/d/Toolcrab.app";
const USB: &str = "/Volumes/USB/Apps/Toolcrab.app";

fn folder(writable: bool, app: AtTarget) -> Folder {
    Folder { writable, app }
}

/// A copy at `place` (`None`: hidden) with both folders writable and empty.
fn facts(place: Option<&str>, running: &str, read_only: bool) -> Facts {
    Facts {
        place: place.map(PathBuf::from),
        running: running.into(),
        home: HOME.into(),
        read_only,
        system: folder(true, AtTarget::Absent),
        user: folder(true, AtTarget::Absent),
    }
}

/// Every place a copy may run from, with whether its original belongs in the Trash after a
/// move.
fn sources() -> Vec<(&'static str, Facts, bool)> {
    vec![
        ("downloads", facts(Some(DOWNLOADS), DOWNLOADS, false), true),
        (
            "disk image",
            facts(Some(DISK_IMAGE), DISK_IMAGE, true),
            false,
        ),
        (
            "translocated from downloads",
            facts(Some(DOWNLOADS), TRANSLOCATED, false),
            true,
        ),
        (
            "translocated from a disk image",
            facts(Some(DISK_IMAGE), TRANSLOCATED, true),
            false,
        ),
        ("writable drive", facts(Some(USB), USB, false), false),
        (
            "desktop folder",
            facts(Some("/Users/me/Desktop/x/Toolcrab.app"), "", false),
            true,
        ),
    ]
}

#[test]
fn the_applications_folders_and_their_subfolders_count_as_applications() {
    let home = Path::new(HOME);
    for place in [
        "/Applications/Toolcrab.app",
        "/Applications/Utilities/Toolcrab.app",
        "/Users/me/Applications/Toolcrab.app",
    ] {
        assert!(in_applications(Path::new(place), home), "{place}");
    }
    for place in [
        DOWNLOADS,
        DISK_IMAGE,
        TRANSLOCATED,
        USB,
        "/ApplicationsOld/Toolcrab.app",
        "/Users/other/Applications/Toolcrab.app",
        "/Users/me/Applications Old/Toolcrab.app",
        "Applications/Toolcrab.app",
    ] {
        assert!(!in_applications(Path::new(place), home), "{place}");
    }
}

#[test]
fn a_release_copy_outside_applications_asks() {
    for (why, facts, _) in sources() {
        for reach in [Reach::Page, Reach::InPlace] {
            assert!(offers(reach, &facts, ""), "{why} {reach:?}");
        }
    }
    let hidden = facts(None, TRANSLOCATED, true);
    assert!(offers(Reach::Page, &hidden, ""), "hidden: asks to explain");
}

#[test]
fn a_development_copy_or_one_in_applications_never_asks() {
    for (why, facts, _) in sources() {
        assert!(!offers(Reach::Off, &facts, ""), "{why}");
    }
    for place in [
        "/Applications/Toolcrab.app",
        "/Users/me/Applications/Toolcrab.app",
    ] {
        let installed = facts(Some(place), place, false);
        assert!(!offers(Reach::InPlace, &installed, ""), "{place}");
    }
}

#[test]
fn not_now_is_remembered_for_that_copy_only() {
    let downloads = facts(Some(DOWNLOADS), TRANSLOCATED, false);
    let declined = declined_key(&downloads);
    assert_eq!(declined, DOWNLOADS, "the place, not the hidden copy");
    assert!(!offers(Reach::InPlace, &downloads, &declined));
    let other = facts(Some(DISK_IMAGE), DISK_IMAGE, true);
    assert!(
        offers(Reach::InPlace, &other, &declined),
        "another copy asks"
    );
    let hidden = facts(None, TRANSLOCATED, true);
    assert_eq!(declined_key(&hidden), TRANSLOCATED);
    assert!(!offers(Reach::InPlace, &hidden, TRANSLOCATED));
}

#[test]
fn every_source_moves_into_an_empty_writable_applications() {
    for (why, facts, trash) in sources() {
        assert_eq!(
            plan(&facts),
            Plan::Move {
                folder: "/Applications".into(),
                replace: false,
                trash,
            },
            "{why}"
        );
    }
}

#[test]
fn our_app_in_applications_is_replaced_when_it_is_not_running() {
    for (why, mut facts, trash) in sources() {
        facts.system.app = AtTarget::Ours { running: false };
        assert_eq!(
            plan(&facts),
            Plan::Move {
                folder: "/Applications".into(),
                replace: true,
                trash,
            },
            "{why}"
        );
    }
}

#[test]
fn our_running_app_or_a_foreign_one_is_never_overwritten() {
    for (why, mut facts, _) in sources() {
        facts.system.app = AtTarget::Ours { running: true };
        assert_eq!(
            plan(&facts),
            Plan::Running {
                folder: "/Applications".into()
            },
            "{why}"
        );
        facts.system.app = AtTarget::Foreign;
        assert_eq!(
            plan(&facts),
            Plan::Foreign {
                folder: "/Applications".into()
            },
            "{why}"
        );
    }
}

#[test]
fn without_a_writable_applications_the_users_own_folder_is_used() {
    for (why, mut facts, trash) in sources() {
        facts.system = folder(false, AtTarget::Foreign);
        for (app, expected) in [
            (
                AtTarget::Absent,
                Plan::Move {
                    folder: "/Users/me/Applications".into(),
                    replace: false,
                    trash,
                },
            ),
            (
                AtTarget::Ours { running: false },
                Plan::Move {
                    folder: "/Users/me/Applications".into(),
                    replace: true,
                    trash,
                },
            ),
            (
                AtTarget::Ours { running: true },
                Plan::Running {
                    folder: "/Users/me/Applications".into(),
                },
            ),
            (
                AtTarget::Foreign,
                Plan::Foreign {
                    folder: "/Users/me/Applications".into(),
                },
            ),
        ] {
            facts.user.app = app;
            assert_eq!(plan(&facts), expected, "{why} {app:?}");
        }
    }
}

#[test]
fn a_move_goes_to_the_folder_whose_app_is_stranded() {
    use AtTarget::{Absent, Ours, Stranded};
    let system = "/Applications";
    let user = "/Users/me/Applications";
    let ours = Ours { running: false };
    for (why, mut facts, trash) in sources() {
        for (at_system, at_user, expected, replace) in [
            ((true, Stranded), (true, Absent), system, false),
            ((true, Absent), (true, Stranded), user, false),
            ((true, ours), (true, Stranded), user, false),
            ((true, Stranded), (true, Stranded), system, false),
            ((true, ours), (false, Stranded), system, true),
            ((false, Stranded), (true, ours), user, true),
        ] {
            facts.system = folder(at_system.0, at_system.1);
            facts.user = folder(at_user.0, at_user.1);
            assert_eq!(
                plan(&facts),
                Plan::Move {
                    folder: expected.into(),
                    replace,
                    trash,
                },
                "{why} {at_system:?} {at_user:?}"
            );
        }
    }
}

#[test]
fn not_now_stops_the_question_at_the_start_but_not_the_repair_of_a_stranded_app() {
    let system = Path::new("/Applications");
    let user = Path::new("/Users/me/Applications");
    for (why, mut facts, trash) in sources() {
        let declined = declined_key(&facts);
        assert!(!offers(Reach::InPlace, &facts, &declined), "healthy: {why}");
        assert!(offers(Reach::InPlace, &facts, ""), "healthy: {why}");
        facts.user.app = AtTarget::Stranded;
        assert!(!offers(Reach::InPlace, &facts, &declined), "{why}");
        assert!(offers(Reach::InPlace, &facts, ""), "{why}");
        assert!(repairs(&facts, user), "{why}");
        assert!(!repairs(&facts, system), "{why}: another folder");
        assert_eq!(
            plan(&facts),
            Plan::Move {
                folder: user.into(),
                replace: false,
                trash,
            },
            "{why}"
        );
    }
}

#[test]
fn only_a_move_into_the_empty_place_repairs_a_stranded_app() {
    use AtTarget::{Absent, Foreign, Ours, Stranded};
    let system = Path::new("/Applications");
    let user = Path::new("/Users/me/Applications");
    let mut facts = facts(Some(DOWNLOADS), DOWNLOADS, false);
    facts.system = folder(false, Stranded);
    assert!(!repairs(&facts, system), "the user cannot write there");
    assert!(!repairs(&facts, user), "nor does a move elsewhere");
    for back in [Ours { running: false }, Ours { running: true }, Foreign] {
        facts.system = folder(true, back);
        assert!(!repairs(&facts, system), "an app is back: {back:?}");
    }
    facts.system = folder(true, Stranded);
    facts.user = folder(true, Stranded);
    assert!(repairs(&facts, system) && !repairs(&facts, user));
    facts.user.app = Absent;
    facts.place = None;
    assert!(!repairs(&facts, system), "macOS hides where this copy is");
}

#[test]
fn a_copy_that_is_in_an_applications_folder_repairs_the_other_one() {
    use AtTarget::{Ours, Stranded};
    let system = "/Applications";
    let user = "/Users/me/Applications";
    let running = folder(true, Ours { running: true });
    for (here, there, trash) in [(system, user, false), (user, system, true)] {
        let place = format!("{here}/Toolcrab.app");
        let mut facts = facts(Some(&place), &place, false);
        (facts.system, facts.user) = if here == system {
            (running, folder(true, Stranded))
        } else {
            (folder(true, Stranded), running)
        };
        assert!(!offers(Reach::InPlace, &facts, ""), "{here}");
        assert!(repairs(&facts, Path::new(there)), "{here}");
        let expected = Plan::Move {
            folder: there.into(),
            replace: false,
            trash,
        };
        assert_eq!(plan(&facts), expected);
    }
}

#[test]
fn a_folder_with_only_the_hidden_app_is_seen_as_stranded() {
    let temp = TempDir::new("move-app-folder");
    let dir = temp.path().join("Applications");
    let seen = |app| assert_eq!(super::folder(&dir), folder(true, app));
    seen(AtTarget::Absent);
    write_app(&dir.join(OLD), "older");
    seen(AtTarget::Stranded);
    write_app(&dir.join(APP_NAME), "no Info.plist");
    seen(AtTarget::Foreign);
}

#[cfg(unix)]
#[test]
fn both_applications_folders_are_looked_in() {
    let home = PathBuf::from(std::env::var_os("HOME").expect("a home folder"));
    let folders = applications_folders();
    assert_eq!(
        folders,
        [SYSTEM_APPLICATIONS.into(), home.join("Applications")]
    );
}

#[test]
fn no_writable_folder_or_a_hidden_original_gives_instructions() {
    for (why, mut facts, _) in sources() {
        facts.system.writable = false;
        facts.user.writable = false;
        assert_eq!(plan(&facts), Plan::NoFolder, "{why}");
    }
    let mut hidden = facts(None, TRANSLOCATED, true);
    assert_eq!(plan(&hidden), Plan::Hidden);
    hidden.system.writable = false;
    hidden.user.writable = false;
    assert_eq!(plan(&hidden), Plan::Hidden, "hidden is told first");
}

#[test]
fn only_a_move_has_no_instruction() {
    let move_plan = Plan::Move {
        folder: "/Applications".into(),
        replace: false,
        trash: true,
    };
    assert_eq!(instruction(&move_plan), None);
    let others = [
        Plan::Running {
            folder: "/Applications".into(),
        },
        Plan::Foreign {
            folder: "/Applications".into(),
        },
        Plan::NoFolder,
        Plan::Hidden,
    ];
    let texts: Vec<String> = others.iter().filter_map(instruction).collect();
    assert_eq!(texts.len(), others.len());
    assert!(texts[0].contains("/Applications") && texts[1].contains("/Applications"));
    let unique: std::collections::BTreeSet<&String> = texts.iter().collect();
    assert_eq!(unique.len(), texts.len());
}

#[test]
fn a_toolcrab_at_the_target_is_ours_by_its_bundle_id_whatever_its_signature() {
    let never = || panic!("only ours is asked whether it runs");
    assert_eq!(at_target(false, None, never), AtTarget::Absent);
    assert_eq!(at_target(false, Some(BUNDLE_ID), never), AtTarget::Absent);
    for running in [false, true] {
        assert_eq!(
            at_target(true, Some(BUNDLE_ID), || running),
            AtTarget::Ours { running },
            "an ad-hoc signed 0.1.2 has our id too"
        );
    }
    for other in [
        Some("org.toolcrab.Toolcrab.dev"),
        Some("com.other.Toolcrab"),
        Some(""),
        None,
    ] {
        assert_eq!(
            at_target(true, other, never),
            AtTarget::Foreign,
            "{other:?}"
        );
    }
}

#[test]
fn the_setting_is_the_users_own_text() {
    let spec = setting();
    assert_eq!(spec.name(), "update.move_declined");
    assert_eq!(spec.default, json!(""));
    assert_eq!(
        spec.protection,
        toolcrab_core::setting::Protection::UserOnly
    );
}

/// Tools that copy with the file system and answer as a release app of 0.1.5.
struct Fake {
    copy_ok: bool,
    signed: bool,
}

impl Tools for Fake {
    fn run(&self, program: &str, args: &[OsString]) -> Option<Output> {
        let ok = |success: bool, stdout: &str| {
            Some(Output {
                success,
                stdout: stdout.into(),
            })
        };
        match program {
            bundle::DITTO if self.copy_ok => {
                copy_dir(Path::new(&args[0]), Path::new(&args[1]));
                ok(true, "")
            }
            bundle::DITTO => ok(false, ""),
            bundle::PLUTIL if args[1] == "CFBundleIdentifier" => ok(true, BUNDLE_ID),
            bundle::PLUTIL => ok(true, "0.1.5"),
            bundle::CODESIGN => ok(self.signed, ""),
            _ => ok(true, ""),
        }
    }
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn write_app(app: &Path, mark: &str) {
    let macos = app.join("Contents").join("MacOS");
    fs::create_dir_all(&macos).unwrap();
    fs::write(macos.join("toolcrab"), mark).unwrap();
}

fn mark(app: &Path) -> Option<String> {
    fs::read_to_string(app.join("Contents").join("MacOS").join("toolcrab")).ok()
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .map(|entries| {
            entries
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// A move of `<temp>/Downloads/Toolcrab.app` into `<temp>/Applications` with the world's
/// answers; what was started and trashed.
struct Run {
    temp: TempDir,
    started: RefCell<Vec<PathBuf>>,
    trashed: RefCell<Vec<PathBuf>>,
    /// Renames to these paths fail.
    blocked: RefCell<Vec<PathBuf>>,
}

impl Run {
    fn new(existing: Option<&str>) -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let temp = TempDir::new(&format!("move-app-{n}"));
        write_app(&temp.path().join("Downloads").join(APP_NAME), "this");
        if let Some(existing) = existing {
            write_app(&temp.path().join("Applications").join(APP_NAME), existing);
        }
        Self {
            temp,
            started: RefCell::new(Vec::new()),
            trashed: RefCell::new(Vec::new()),
            blocked: RefCell::new(Vec::new()),
        }
    }

    fn folder(&self) -> PathBuf {
        self.temp.path().join("Applications")
    }

    fn go(
        &self,
        tools: &Fake,
        running: bool,
        start_ok: bool,
        replace: bool,
        trash: bool,
    ) -> Result<PathBuf, MoveError> {
        let source = self.temp.path().join("Downloads").join(APP_NAME);
        let world = World {
            tools,
            running_at: &|_| running,
            start: &|app| {
                self.started.borrow_mut().push(app.to_path_buf());
                if start_ok { Ok(()) } else { Err("no".into()) }
            },
            trash: &|path| {
                self.trashed.borrow_mut().push(path.to_path_buf());
                Ok(())
            },
            rename: &|from, to| {
                if self.blocked.borrow().iter().any(|path| path == to) {
                    return Err(std::io::Error::other("blocked"));
                }
                fs::rename(from, to)
            },
        };
        carry_out(
            &world,
            &source,
            &source,
            &Version::parse("0.1.5").unwrap(),
            (&self.folder(), replace, trash),
        )
    }
}

const GOOD: Fake = Fake {
    copy_ok: true,
    signed: true,
};

#[test]
fn a_move_into_an_empty_folder_starts_the_copy_and_trashes_the_original() {
    let run = Run::new(None);
    let target = run.folder().join(APP_NAME);
    assert_eq!(run.go(&GOOD, false, true, false, true), Ok(target.clone()));
    assert_eq!(mark(&target).as_deref(), Some("this"));
    assert_eq!(names(&run.folder()), [APP_NAME]);
    assert_eq!(*run.started.borrow(), [target]);
    assert_eq!(
        *run.trashed.borrow(),
        [run.temp.path().join("Downloads").join(APP_NAME)]
    );
}

#[test]
fn a_move_from_a_disk_image_trashes_nothing() {
    let run = Run::new(None);
    assert!(run.go(&GOOD, false, true, false, false).is_ok());
    assert!(run.trashed.borrow().is_empty());
}

#[test]
fn a_move_replaces_our_app_that_is_not_running_and_leaves_nothing_beside_it() {
    let run = Run::new(Some("older"));
    assert!(run.go(&GOOD, false, true, true, true).is_ok());
    assert_eq!(mark(&run.folder().join(APP_NAME)).as_deref(), Some("this"));
    assert_eq!(names(&run.folder()), [APP_NAME]);
}

#[test]
fn a_move_stops_when_our_app_started_running_meanwhile() {
    let run = Run::new(Some("older"));
    assert_eq!(
        run.go(&GOOD, true, true, true, true),
        Err(MoveError::Running)
    );
    assert_eq!(mark(&run.folder().join(APP_NAME)).as_deref(), Some("older"));
    assert_eq!(names(&run.folder()), [APP_NAME], "the copy is removed");
    assert!(run.started.borrow().is_empty() && run.trashed.borrow().is_empty());
}

/// A replacing move that could put neither the copy in place nor the older app back.
fn stranded() -> Run {
    let run = Run::new(Some("older"));
    run.blocked.borrow_mut().push(run.folder().join(APP_NAME));
    assert_eq!(
        run.go(&GOOD, false, true, true, true),
        Err(MoveError::Stranded)
    );
    run
}

#[track_caller]
fn assert_older_app_is_hidden(run: &Run) {
    let folder = run.folder();
    assert_eq!(mark(&folder.join(OLD)).as_deref(), Some("older"));
    assert!(!folder.join(APP_NAME).exists());
    assert!(run.started.borrow().is_empty() && run.trashed.borrow().is_empty());
}

#[test]
fn an_app_that_cannot_be_put_back_is_kept_under_its_hidden_name() {
    assert_older_app_is_hidden(&stranded());
}

#[test]
fn a_failed_retry_keeps_the_only_installed_app() {
    for replace in [false, true] {
        let run = stranded();
        assert_eq!(
            run.go(&GOOD, false, true, replace, true),
            Err(MoveError::Stranded),
            "replace: {replace}"
        );
        assert_older_app_is_hidden(&run);
    }
}

#[test]
fn a_retry_fills_the_empty_place_and_keeps_the_hidden_app() {
    for replace in [false, true] {
        let run = stranded();
        run.blocked.borrow_mut().clear();
        let target = run.folder().join(APP_NAME);
        assert_eq!(
            run.go(&GOOD, false, true, replace, true),
            Ok(target.clone()),
            "replace: {replace}"
        );
        assert_eq!(mark(&target).as_deref(), Some("this"));
        assert_eq!(mark(&run.folder().join(OLD)).as_deref(), Some("older"));
    }
}

#[test]
fn a_move_that_cannot_put_the_app_aside_leaves_it_as_it_was() {
    let run = Run::new(Some("older"));
    run.blocked.borrow_mut().push(run.folder().join(OLD));
    assert_eq!(
        run.go(&GOOD, false, true, true, true),
        Err(MoveError::Replace)
    );
    assert_eq!(mark(&run.folder().join(APP_NAME)).as_deref(), Some("older"));
    assert_eq!(names(&run.folder()), [APP_NAME]);
}

#[test]
fn a_move_that_fails_into_an_empty_folder_strands_nothing() {
    let run = Run::new(None);
    run.blocked.borrow_mut().push(run.folder().join(APP_NAME));
    assert_eq!(
        run.go(&GOOD, false, true, false, true),
        Err(MoveError::Replace)
    );
    assert!(names(&run.folder()).is_empty());
}

#[test]
fn every_failed_move_has_a_text_and_a_stranded_app_its_place() {
    let folder = Path::new("/Applications");
    let stranded = error_text(MoveError::Stranded, folder);
    assert!(stranded.contains("/Applications") && stranded.contains(OLD));
    assert!(!error_text(MoveError::Replace, folder).contains(OLD));
    for language in toolcrab_ui::i18n::LANGUAGES {
        let args: [(&str, &dyn std::fmt::Display); 2] =
            [("folder", &"/Applications"), ("name", &OLD)];
        let text = toolcrab_ui::i18n::text_in(language.code, "move_app.stranded", &args);
        for part in ["/Applications", OLD, "Toolcrab.app"] {
            assert!(text.contains(part), "{}: {text}", language.code);
        }
    }
}

#[test]
fn a_move_into_a_folder_that_got_an_app_meanwhile_keeps_it() {
    let run = Run::new(Some("someone else's"));
    assert_eq!(
        run.go(&GOOD, false, true, false, true),
        Err(MoveError::Replace)
    );
    assert_eq!(
        mark(&run.folder().join(APP_NAME)).as_deref(),
        Some("someone else's")
    );
    assert_eq!(names(&run.folder()), [APP_NAME]);
}

#[test]
fn a_copy_without_our_signature_is_removed_and_nothing_else_changes() {
    let run = Run::new(None);
    let unsigned = Fake {
        copy_ok: true,
        signed: false,
    };
    assert_eq!(
        run.go(&unsigned, false, true, false, true),
        Err(MoveError::Unverified)
    );
    assert!(names(&run.folder()).is_empty());
    assert!(run.started.borrow().is_empty() && run.trashed.borrow().is_empty());
    assert_eq!(
        mark(&run.temp.path().join("Downloads").join(APP_NAME)).as_deref(),
        Some("this")
    );
}

#[test]
fn a_failed_copy_leaves_nothing() {
    let run = Run::new(None);
    let broken = Fake {
        copy_ok: false,
        signed: true,
    };
    assert_eq!(
        run.go(&broken, false, true, false, true),
        Err(MoveError::Copy)
    );
    assert!(names(&run.folder()).is_empty());
}

#[test]
fn a_copy_that_cannot_start_stays_in_place_and_the_original_is_kept() {
    let run = Run::new(None);
    assert_eq!(
        run.go(&GOOD, false, false, false, true),
        Err(MoveError::Start)
    );
    assert_eq!(mark(&run.folder().join(APP_NAME)).as_deref(), Some("this"));
    assert!(run.trashed.borrow().is_empty());
}
