use std::path::Path;

use toolcrab_platform::{EntryRemoval, PermissionsReset};
use toolcrab_update::install::{Install, MacApp};

use super::data::{Folder, OwnData};
use super::entry_tests::Computer;
use super::plan::Work;
use super::plan_tests::run_as_told;
use super::*;
use crate::agents::Os;
use crate::agents::tests::{FakeSystem, unix_home};

const APP: &str = "/Applications/Toolcrab.app";
const CLI: &str = "/Applications/Toolcrab.app/Contents/MacOS/toolcrab";
const CONFIG: &str = "/home/me/.config/toolcrab";
const DATA: &str = "/home/me/.local/share/toolcrab";

fn system() -> FakeSystem {
    unix_home().path(APP).program(CLI)
}

/// A Mac with the app in its place and `own` as Toolcrab's folders, with nothing downloaded.
fn computer(own: &[&str]) -> Computer {
    let folder = |path: &Path| Folder {
        path: path.into(),
        is_link: false,
        bytes: None,
    };
    Computer {
        install: Install::MacApp(MacApp {
            bundle: APP.into(),
            in_place: true,
        }),
        reset: || PermissionsReset::Done,
        own_data: Some(OwnData {
            own: own.iter().map(|path| folder(Path::new(path))).collect(),
            downloads: Vec::new(),
        }),
        ..Computer::new(Some(None), || EntryRemoval::NothingThere)
    }
}

fn real<'a>(system: &'a FakeSystem, outside: &'a Computer) -> Real<'a> {
    Real {
        os: Os::Mac,
        system,
        detections: &[],
        cli: Path::new(CLI),
        saved: Path::new("/data/saved.json"),
        outside,
    }
}

fn previewed(scope: Scope, outside: &Computer) -> Vec<String> {
    let mut out = Vec::new();
    dry_run(scope, &real(&system(), outside), &mut out);
    lines(out)
}

/// The exit code of an uninstall, and its lines on stdout and on stderr.
fn uninstalled(scope: Scope, outside: &Computer) -> (i32, Vec<String>, Vec<String>) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let exit = remove(scope, &mut real(&system(), outside), &mut out, &mut err);
    (exit, lines(out), lines(err))
}

fn lines(text: Vec<u8>) -> Vec<String> {
    let text = String::from_utf8(text).unwrap();
    text.lines().map(str::to_string).collect()
}

fn of_folders(lines: &[String]) -> Vec<&str> {
    let lines = lines.iter().map(String::as_str);
    lines
        .filter(|line| line.starts_with("Toolcrab's own files"))
        .collect()
}

fn stays(path: &str) -> String {
    format!(
        "Toolcrab's own files {path}: kept, because your settings, history or recordings can be in \
         it. Delete this folder yourself if you do not need them."
    )
}

#[test]
fn the_report_names_the_folder_that_stays() {
    for own in [&[DATA][..], &[CONFIG, DATA]] {
        let outside = computer(own);
        let expected: Vec<String> = own.iter().map(|path| stays(path)).collect();
        let preview = previewed(Scope::Everything, &outside);
        assert_eq!(of_folders(&preview), expected);
        let (exit, out, err) = uninstalled(Scope::Everything, &outside);
        assert_eq!(of_folders(&out), expected);
        assert_eq!((exit, err), (EXIT_OK, vec![]), "{own:?}");
        let taken = outside.taken.take();
        assert_eq!(taken, [("trash", APP.into())], "only the app goes");
    }
}

#[test]
fn the_run_does_with_the_folders_what_the_preview_told() {
    let system = system();
    for own in [&[][..], &[DATA], &[CONFIG, DATA]] {
        for scope in [Scope::Integrations, Scope::Everything] {
            let outside = computer(own);
            let name = format!("{own:?}, {scope:?}");
            let open = run_as_told(&name, &system, scope, &mut real(&system, &outside));
            assert_eq!(open, [], "{name}");
        }
    }
}

#[test]
fn the_folders_are_named_after_the_leftovers_and_before_the_program() {
    let system = system();
    let outside = Computer {
        beside: Ok(vec![".toolcrab-update-Toolcrab-1.1.0-macos-arm64".into()]),
        ..computer(&[CONFIG, DATA])
    };
    let steps = planned(Scope::Everything, &real(&system, &outside)).steps;
    let works: Vec<Work> = steps.iter().map(|step| step.work).collect();
    let last = [
        Work::Leftovers,
        Work::Downloads,
        Work::OwnFiles,
        Work::Program,
    ];
    assert!(works.ends_with(&last), "{works:?}");

    let (_, out, _) = uninstalled(Scope::Everything, &outside);
    let [.., leftover, downloads, config, data, program] = &out[..] else {
        panic!("{out:?}");
    };
    assert!(leftover.starts_with("Update leftover "), "{out:?}");
    assert_eq!(downloads, "Downloaded files: nothing there");
    assert_eq!([config, data], [&stays(CONFIG), &stays(DATA)]);
    assert!(program.starts_with("Program "), "{out:?}");
}

#[test]
fn without_a_folder_or_with_the_integrations_only_there_is_no_line() {
    for (scope, own) in [
        (Scope::Everything, &[][..]),
        (Scope::Integrations, &[CONFIG, DATA]),
    ] {
        let outside = computer(own);
        assert!(of_folders(&previewed(scope, &outside)).is_empty());
        let (exit, out, err) = uninstalled(scope, &outside);
        assert!(of_folders(&out).is_empty(), "{out:?}");
        assert_eq!((exit, err), (EXIT_OK, vec![]));
    }
}

#[test]
fn an_app_that_stays_changes_nothing_in_what_is_said_of_the_folders() {
    let outside = Computer {
        app_stays: true,
        ..computer(&[CONFIG, DATA])
    };
    let (exit, out, err) = uninstalled(Scope::Everything, &outside);
    assert_eq!(exit, EXIT_COMMAND_ERROR, "the app still runs");
    assert_eq!(of_folders(&out), [stays(CONFIG), stays(DATA)]);
    assert!(of_folders(&err).is_empty(), "{err:?}");
    assert_eq!(outside.taken.take(), []);
}

#[test]
fn folders_that_cannot_be_told_are_logged_and_stop_nothing() {
    toolcrab_core::testing::capture_logs();
    let outside = Computer {
        own_data: None,
        ..computer(&[])
    };
    assert!(of_folders(&previewed(Scope::Everything, &outside)).is_empty());
    let (exit, out, err) = uninstalled(Scope::Everything, &outside);
    assert!(of_folders(&out).is_empty(), "{out:?}");
    assert_eq!((exit, err), (EXIT_OK, vec![]));
    assert_eq!(outside.taken.take(), [("trash", APP.into())]);
    let logged = toolcrab_core::testing::logged_here();
    let why = "Toolcrab's own folders cannot be told: data is not an absolute path";
    assert!(logged.iter().any(|line| line.contains(why)), "{logged:?}");
}
