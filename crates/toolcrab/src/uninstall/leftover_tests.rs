use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use toolcrab_platform::{EntryRemoval, PermissionsReset};

use super::copies::Permissions;
use super::entry_tests::Computer;
use super::facts::Facts;
use super::leftovers::{Fate, Leftover, leftovers};
use super::plan::{Expect, Item, Keep, Note, Work, plan};
use super::plan_tests::{results_of, run_as_told};
use super::program::{End, Program};
use super::run::{Actions, Outcome};
use super::*;
use crate::agents::tests::{FakeSystem, unix_home};
use crate::agents::{Os, RealSystem};

const APPS: &str = "/Applications";
const CLI: &str = "/Applications/Toolcrab.app/Contents/MacOS/toolcrab";
const IMAGE: &str = "/home/me/apps/Toolcrab.AppImage";
const HIDDEN: &str = ".toolcrab-old-Toolcrab";
const SHARED: &str = ".toolcrab-update-old";
const STAGED: &str = ".toolcrab-update-Toolcrab-1.1.0-macos-arm64";
const MOVED: &str = ".toolcrab-update-move";
const IMAGE_FILE: &str = ".toolcrab-update-Toolcrab-1.1.0-linux-x86_64.AppImage";
const IMAGE_PART: &str = ".toolcrab-update-Toolcrab-1.1.0-linux-x86_64.AppImage.part";
/// What is no leftover of `Toolcrab.app` or of an AppImage.
const OTHERS: [&str; 7] = [
    "Toolcrab.app",
    "Toolcrab Beta.app",
    ".toolcrab-old-Toolcrab Beta",
    ".toolcrab-old-",
    ".toolcrab-updates",
    "toolcrab-update-Toolcrab-1.1.0-macos-arm64",
    ".DS_Store",
];
const BY_HAND: &str = "Run this again, or delete it by hand. File managers hide it, because its \
                       name starts with a dot.";
const KEPT: &str = "kept, because it may be the only copy of an installed Toolcrab. Delete it by \
                    hand if you do not need it. File managers hide it, because its name starts \
                    with a dot.";
const STILL_RUNS: &str = "not removed: Toolcrab is still running";

fn in_apps(name: &str) -> PathBuf {
    Path::new(APPS).join(name)
}

fn in_image_folder(name: &str) -> PathBuf {
    Path::new(IMAGE).with_file_name(name)
}

/// A Mac with this copy of the app and `names` beside it.
fn mac(names: &[&str]) -> (FakeSystem, Computer) {
    let system = unix_home().path(in_apps("Toolcrab.app")).program(CLI);
    beside(system, Path::new(APPS), names)
}

/// A Linux computer where this process runs from the AppImage, with `names` beside it.
fn linux(names: &[&str]) -> (FakeSystem, Computer) {
    let folder = Path::new(IMAGE).parent().unwrap();
    let (system, computer) = beside(unix_home().program(IMAGE), folder, names);
    let computer = Computer {
        appimage: Some(IMAGE.into()),
        ..computer
    };
    (system, computer)
}

fn beside(system: FakeSystem, folder: &Path, names: &[&str]) -> (FakeSystem, Computer) {
    let there = |system: FakeSystem, name: &&str| system.path(folder.join(name));
    let system = names.iter().fold(system, there);
    let computer = Computer {
        beside: Ok(names.iter().map(OsString::from).collect()),
        reset: || PermissionsReset::Done,
        ..Computer::new(Some(None), || EntryRemoval::NothingThere)
    };
    (system, computer)
}

fn real<'a>(os: Os, system: &'a FakeSystem, outside: &'a Computer) -> Real<'a> {
    let cli = if os == Os::Linux { IMAGE } else { CLI };
    Real {
        os,
        system,
        detections: &[],
        cli: Path::new(cli),
        saved: Path::new("/data/saved.json"),
        outside,
    }
}

fn found(path: PathBuf, fate: Fate) -> Leftover {
    Leftover { path, fate }
}

/// Each path of a leftover in `text` with what is said of it.
fn lines(text: Vec<u8>) -> Vec<(PathBuf, String)> {
    let text = String::from_utf8(text).unwrap();
    text.lines()
        .filter_map(|line| line.strip_prefix("Update leftover "))
        .map(|line| {
            let (path, said) = line.split_once(": ").unwrap();
            (path.into(), said.into())
        })
        .collect()
}

fn previewed(scope: Scope, real: &Real) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    dry_run(scope, real, &mut out);
    lines(out)
}

/// The exit code of a whole uninstall, and what it says of the leftovers on stdout and on stderr.
type Said = (i32, Vec<(PathBuf, String)>, Vec<(PathBuf, String)>);

fn uninstalled(real: &mut Real) -> Said {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let exit = remove(Scope::Everything, real, &mut out, &mut err);
    (exit, lines(out), lines(err))
}

#[test]
fn each_leftover_of_the_mac_app_is_found_and_no_other_file() {
    let cases = [
        (vec![], vec![]),
        (vec![HIDDEN], vec![(HIDDEN, Fate::Trash)]),
        (vec![SHARED], vec![(SHARED, Fate::Keep)]),
        (vec![STAGED], vec![(STAGED, Fate::Delete)]),
        (vec![MOVED], vec![(MOVED, Fate::Delete)]),
        (
            vec![MOVED, SHARED, STAGED, HIDDEN],
            vec![
                (HIDDEN, Fate::Trash),
                (SHARED, Fate::Keep),
                (STAGED, Fate::Delete),
                (MOVED, Fate::Delete),
            ],
        ),
    ];
    for (names, expected) in cases {
        let with_others: Vec<&str> = OTHERS.into_iter().chain(names.iter().copied()).collect();
        for names in [names, with_others] {
            let (system, outside) = mac(&names);
            let seen = leftovers(Os::Mac, &system, &outside, Path::new(CLI));
            let expected = expected.iter();
            let expected = expected.map(|(name, fate)| found(in_apps(name), fate.clone()));
            assert_eq!(seen, Some(expected.collect()), "{names:?}");
        }
    }
}

#[test]
fn beside_an_appimage_only_the_prepared_files_are_leftovers() {
    let names = [
        OTHERS.as_slice(),
        &[HIDDEN, SHARED, IMAGE_PART, IMAGE_FILE, "Toolcrab.AppImage"],
    ];
    for (names, expected) in [
        (vec![], vec![]),
        (vec![IMAGE_PART], vec![IMAGE_PART]),
        (names.concat(), vec![IMAGE_FILE, IMAGE_PART]),
    ] {
        let (system, outside) = linux(&names);
        let seen = leftovers(Os::Linux, &system, &outside, Path::new(IMAGE));
        let expected = expected.into_iter();
        let expected = expected.map(|name| found(in_image_folder(name), Fate::Delete));
        assert_eq!(seen, Some(expected.collect()), "{names:?}");
    }
}

#[test]
fn a_renamed_app_has_only_the_hidden_app_of_its_own_name() {
    let beta = ".toolcrab-old-Toolcrab Beta";
    let (system, outside) = mac(&["Toolcrab Beta.app", beta, HIDDEN]);
    let cli = in_apps("Toolcrab Beta.app/Contents/MacOS/toolcrab");
    let seen = leftovers(Os::Mac, &system, &outside, &cli);
    assert_eq!(seen, Some(vec![found(in_apps(beta), Fate::Trash)]));
}

#[test]
fn without_an_app_at_its_place_the_hidden_one_is_kept_and_the_downloads_go() {
    let system = unix_home().path(in_apps(HIDDEN)).path(in_apps(SHARED));
    let (_, outside) = mac(&[HIDDEN, SHARED, STAGED]);
    let mut real = real(Os::Mac, &system, &outside);
    let open = run_as_told("stranded", &system, Scope::Everything, &mut real);
    assert_eq!(open, []);
    assert_eq!(outside.taken.take(), [("delete", in_apps(STAGED))]);
    let (exit, out, err) = uninstalled(&mut real);
    let kept = [HIDDEN, SHARED].map(|name| (in_apps(name), KEPT.to_string()));
    assert_eq!((exit, err.as_slice()), (EXIT_COMMAND_ERROR, &kept[..]));
    assert_eq!(out[..2], kept);
}

#[test]
fn a_copy_that_is_never_replaced_has_no_step() {
    let (system, outside) = mac(&[HIDDEN, STAGED, MOVED]);
    let none = |os, outside: &Computer, cli: &str| {
        assert_eq!(leftovers(os, &system, outside, Path::new(cli)), None);
    };
    none(Os::Mac, &outside, "/Applications/toolcrab");
    none(Os::Mac, &outside, "toolcrab");
    let from_hidden = format!("{APPS}/{HIDDEN}/Contents/MacOS/toolcrab");
    none(Os::Mac, &outside, &from_hidden);
    none(Os::Linux, &outside, "/usr/bin/toolcrab");
    none(Os::Windows, &outside, CLI);
}

#[test]
fn the_step_is_between_the_permissions_and_the_program_and_only_in_the_whole_uninstall() {
    let left = |name: &str, fate| found(name.into(), fate);
    let facts = Facts {
        permissions: Some(Permissions::Ours),
        leftovers: Some(vec![
            left("/trash", Fate::Trash),
            left("/delete", Fate::Delete),
            left("/keep", Fate::Keep),
            left("/unknown", Fate::Unknown("No.".into())),
        ]),
        program: Some(Program {
            path: "/program".into(),
            end: End::Delete,
        }),
        ..Facts::default()
    };
    let item = |name: &str| Item::Leftover(name.into());
    let all = plan(&facts, Scope::Everything);
    let works: Vec<Work> = all.steps.iter().map(|step| step.work).collect();
    let expected = [
        Work::Backups,
        Work::Quit,
        Work::Permissions,
        Work::Leftovers,
        Work::Program,
    ];
    assert_eq!(works, expected);
    assert_eq!(
        all.steps[3].items,
        [
            (item("/trash"), Expect::Remove),
            (item("/delete"), Expect::Remove),
            (item("/unknown"), Expect::Unsure)
        ]
    );
    assert_eq!(all.kept, [(item("/keep"), Keep::MaybeOnlyCopy)]);
    assert_eq!(all.notes, [(item("/trash"), Note::InTrash)]);
    let only = plan(&facts, Scope::Integrations);
    assert_eq!(
        (only.steps.len(), only.kept, only.notes),
        (1, vec![], vec![])
    );
}

#[test]
fn the_run_does_with_the_leftovers_what_the_preview_told() {
    let trash = |name| ("trash", in_apps(name));
    let delete = |name| ("delete", in_apps(name));
    let image = |name| ("delete", in_image_folder(name));
    for (os, (system, outside), expected) in [
        (Os::Mac, mac(&[]), vec![]),
        (Os::Mac, mac(&OTHERS), vec![]),
        (Os::Mac, mac(&[HIDDEN]), vec![trash(HIDDEN)]),
        (Os::Mac, mac(&[SHARED]), vec![]),
        (
            Os::Mac,
            mac(&[HIDDEN, SHARED, STAGED, MOVED]),
            vec![trash(HIDDEN), delete(STAGED), delete(MOVED)],
        ),
        (
            Os::Linux,
            linux(&[IMAGE_FILE, IMAGE_PART]),
            vec![image(IMAGE_FILE), image(IMAGE_PART)],
        ),
    ] {
        let name = format!("{os:?}, {:?}", outside.beside);
        for scope in [Scope::Integrations, Scope::Everything] {
            let mut real = real(os, &system, &outside);
            let open = run_as_told(&name, &system, scope, &mut real);
            assert_eq!(open, [], "{name}");
            let expected = match scope {
                Scope::Integrations => vec![],
                Scope::Everything => expected.clone(),
            };
            assert_eq!(outside.taken.take(), expected, "{name}, {scope:?}");
        }
    }
}

#[test]
fn the_preview_and_the_report_say_the_same_of_each_leftover() {
    let (system, outside) = mac(&[HIDDEN, SHARED, STAGED]);
    let mut real = real(Os::Mac, &system, &outside);
    let said = |name, text: &str| (in_apps(name), text.to_string());
    let trashed = "would be removed, it would be in the Trash";
    assert_eq!(
        previewed(Scope::Everything, &real),
        [
            said(HIDDEN, trashed),
            said(STAGED, "would be removed"),
            said(SHARED, KEPT)
        ]
    );
    assert_eq!(outside.taken.take(), [], "a preview changes nothing");
    assert_eq!(previewed(Scope::Integrations, &real), []);
    let (exit, out, err) = uninstalled(&mut real);
    let done = [
        said(HIDDEN, "removed, it is in the Trash"),
        said(SHARED, KEPT),
        said(STAGED, "removed"),
    ];
    assert_eq!((exit, out.as_slice()), (EXIT_COMMAND_ERROR, &done[..]));
    assert_eq!(err, [said(SHARED, KEPT)]);
}

#[test]
fn leftovers_that_can_go_are_a_success() {
    let (system, outside) = mac(&[HIDDEN, STAGED]);
    let (exit, out, err) = uninstalled(&mut real(Os::Mac, &system, &outside));
    assert_eq!((exit, out.len(), err), (EXIT_OK, 2, vec![]));
}

#[test]
fn a_leftover_that_cannot_be_removed_is_named_and_the_others_are_still_tried() {
    let (system, outside) = mac(&[HIDDEN, STAGED]);
    let outside = Computer {
        files_stay: true,
        ..outside
    };
    let (exit, out, err) = uninstalled(&mut real(Os::Mac, &system, &outside));
    let failed = |name, why: &str| (in_apps(name), format!("not removed: {why} {BY_HAND}"));
    assert_eq!(
        out,
        [failed(HIDDEN, "no Trash."), failed(STAGED, "in use.")]
    );
    assert_eq!((exit, err), (EXIT_COMMAND_ERROR, out));
    let tried = [("trash", in_apps(HIDDEN)), ("delete", in_apps(STAGED))];
    assert_eq!(outside.taken.take(), tried, "no second way after a failure");
}

#[test]
fn a_folder_that_cannot_be_listed_is_told_unless_it_is_gone() {
    let (system, outside) = mac(&[HIDDEN]);
    let denied = Computer {
        beside: Err(io::ErrorKind::PermissionDenied),
        ..outside
    };
    let mut real_one = real(Os::Mac, &system, &denied);
    let any = in_apps(".toolcrab-update-*");
    let open = run_as_told("denied", &system, Scope::Everything, &mut real_one);
    assert_eq!(open, [Item::Leftover(any.clone())]);
    let (exit, out, err) = uninstalled(&mut real_one);
    let failed = format!("not removed: permission denied. {BY_HAND}");
    assert_eq!(out[0].0, in_apps(HIDDEN));
    assert_eq!((exit, err), (EXIT_COMMAND_ERROR, vec![(any, failed)]));

    let gone = Computer {
        beside: Err(io::ErrorKind::NotFound),
        ..denied
    };
    let seen = leftovers(Os::Mac, &system, &gone, Path::new(CLI));
    assert_eq!(seen, Some(vec![found(in_apps(HIDDEN), Fate::Trash)]));
}

#[test]
fn an_app_that_stays_keeps_every_leftover_and_the_report_names_each() {
    let (system, outside) = mac(&[HIDDEN, SHARED, STAGED]);
    let outside = Computer {
        app_stays: true,
        ..outside
    };
    let (exit, out, err) = uninstalled(&mut real(Os::Mac, &system, &outside));
    let left = [HIDDEN, STAGED, SHARED].map(|name| (in_apps(name), STILL_RUNS.to_string()));
    assert_eq!((exit, out.as_slice()), (EXIT_COMMAND_ERROR, &left[..]));
    assert_eq!(out, err);
    assert_eq!(outside.taken.take(), []);
}

#[test]
fn an_app_that_goes_from_its_place_after_the_plan_keeps_the_hidden_one() {
    let (before, outside) = mac(&[HIDDEN]);
    let plan = planned(Scope::Everything, &real(Os::Mac, &before, &outside));
    let after = unix_home().path(in_apps(HIDDEN));
    let results = results_of(&plan, &mut real(Os::Mac, &after, &outside));
    let kept = Outcome::Kept(Keep::MaybeOnlyCopy);
    assert_eq!(
        results.last(),
        Some(&(Item::Leftover(in_apps(HIDDEN)), kept))
    );
    assert_eq!(outside.taken.take(), []);
}

#[test]
fn on_a_real_folder_only_the_prepared_files_and_folders_are_deleted() {
    let dir = toolcrab_core::testing::TempDir::new("uninstall-leftovers");
    let app = dir.join("Toolcrab.app");
    let kept = dir.join("kept");
    for folder in [&app, &kept, &dir.join(STAGED), &dir.join(SHARED)] {
        std::fs::create_dir_all(folder.join("Contents")).unwrap();
        std::fs::write(folder.join("Contents/file"), "x").unwrap();
    }
    std::fs::write(dir.join(IMAGE_PART), "x").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&kept, dir.join(MOVED)).unwrap();
    let here = Here {
        endpoint: toolcrab_ipc::Endpoint::UnixPath(dir.join("t.sock")),
    };
    let mut real = Real {
        os: Os::Mac,
        system: &RealSystem,
        detections: &[],
        cli: &app.join("Contents/MacOS/toolcrab"),
        saved: &dir.join("saved.json"),
        outside: &here,
    };
    let gone = |name| {
        let item = Item::Leftover(dir.join(name));
        (item, Outcome::Removed(Vec::new()))
    };
    let shared = Item::Leftover(dir.join(SHARED));
    let shared = (shared, Outcome::Kept(Keep::MaybeOnlyCopy));
    let mut expected = vec![shared.clone(), gone(IMAGE_PART), gone(STAGED)];
    if cfg!(unix) {
        expected.push(gone(MOVED));
    }
    assert_eq!(real.leftovers(), expected);
    let mut left: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    left.sort();
    assert_eq!(left, [SHARED, "Toolcrab.app", "kept"]);
    assert!(
        kept.join("Contents/file").exists(),
        "a link is not followed"
    );
    assert_eq!(real.leftovers(), [shared], "a second run");
    assert!(real.outside.delete(&dir.join(STAGED)).is_ok());
}
