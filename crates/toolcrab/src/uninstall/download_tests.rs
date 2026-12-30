use std::fs;
use std::path::{Path, PathBuf};

use toolcrab_core::testing::TempDir;
use toolcrab_platform::{AppDirs, EntryRemoval, PermissionsReset, macos_dirs};
use toolcrab_update::install::{Install, MacApp};

use super::data::{Folder, OwnData};
use super::entry_tests::Computer;
use super::plan_tests::run_as_told;
use super::*;
use crate::agents::Os;
use crate::agents::tests::{FakeSystem, unix_home};

const APP: &str = "/Applications/Toolcrab.app";
const CLI: &str = "/Applications/Toolcrab.app/Contents/MacOS/toolcrab";
/// Absolute on the system that the tests run on, like the next two.
const DATA: &str = if cfg!(windows) {
    "C:/me/toolcrab"
} else {
    "/home/me/toolcrab"
};
const MODELS: &str = if cfg!(windows) {
    "C:/me/toolcrab/models"
} else {
    "/home/me/toolcrab/models"
};
const UPDATES: &str = if cfg!(windows) {
    "C:/me/toolcrab/updates"
} else {
    "/home/me/toolcrab/updates"
};
#[cfg(unix)]
const LINK: &str = "kept, because it is a link to another place. Delete what it leads to yourself.";
const PROGRAM_STAYS: &str = "Program /Applications/Toolcrab.app: kept, because a step above \
                             failed. Fix that, then run `toolcrab uninstall` again.";

fn system() -> FakeSystem {
    unix_home().path(APP).program(CLI)
}

fn folder(path: &str, bytes: Option<u64>) -> Folder {
    Folder {
        path: path.into(),
        is_link: false,
        bytes,
    }
}

/// A Mac with the app in its place and `downloads` in Toolcrab's folder.
fn computer(downloads: Vec<Folder>) -> Computer {
    Computer {
        install: Install::MacApp(MacApp {
            bundle: APP.into(),
            in_place: true,
        }),
        reset: || PermissionsReset::Done,
        own_data: Some(OwnData {
            own: vec![folder(DATA, None)],
            downloads,
        }),
        ..Computer::new(Some(None), || EntryRemoval::NothingThere)
    }
}

/// 6.5 GB of models, and updates of a size that is not known.
fn both() -> Vec<Folder> {
    vec![folder(MODELS, Some(13 << 29)), folder(UPDATES, None)]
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

fn of_downloads(lines: &[String]) -> Vec<&str> {
    let lines = lines.iter().map(String::as_str);
    lines
        .filter(|line| line.starts_with("Downloaded"))
        .collect()
}

/// What was deleted; the app, which goes to the Trash, is left out.
fn deleted(outside: &Computer) -> Vec<PathBuf> {
    let taken = outside.taken.take().into_iter();
    taken
        .filter(|(how, _)| *how == "delete")
        .map(|(_, path)| path)
        .collect()
}

#[test]
fn the_downloads_are_deleted_and_named_with_their_size() {
    let outside = computer(both());
    let preview = previewed(Scope::Everything, &outside);
    assert_eq!(
        of_downloads(&preview),
        [
            format!("Downloaded models {MODELS} (6.5 GB): would be deleted"),
            format!("Downloaded updates {UPDATES}: would be deleted"),
        ]
    );
    assert_eq!(outside.taken.take(), [], "a preview deletes nothing");
    let (exit, out, err) = uninstalled(Scope::Everything, &outside);
    assert_eq!(
        of_downloads(&out),
        [
            format!("Downloaded models {MODELS} (6.5 GB): deleted"),
            format!("Downloaded updates {UPDATES}: deleted"),
        ]
    );
    assert_eq!((exit, err), (EXIT_OK, vec![]));
    let taken = outside.taken.take();
    let expected = [("delete", MODELS), ("delete", UPDATES), ("trash", APP)];
    assert_eq!(taken, expected.map(|(how, path)| (how, path.into())));
}

#[test]
fn without_downloads_it_says_that_nothing_is_there() {
    let outside = computer(Vec::new());
    let expected = ["Downloaded files: nothing there"];
    let preview = previewed(Scope::Everything, &outside);
    assert_eq!(of_downloads(&preview), expected);
    let (exit, out, err) = uninstalled(Scope::Everything, &outside);
    assert_eq!(of_downloads(&out), expected);
    assert_eq!((exit, err), (EXIT_OK, vec![]));
    assert!(deleted(&outside).is_empty());
}

#[test]
fn a_folder_that_is_not_deleted_is_a_failure_and_the_program_stays() {
    let by_hand = "Run this again, or delete this folder yourself.";
    let models = || vec![folder(MODELS, Some(1))];
    let fails = Computer {
        files_stay: true,
        ..computer(models())
    };
    let lies = Computer {
        delete_lies: true,
        ..computer(models())
    };
    for (outside, why) in [(fails, "in use."), (lies, "it is still there.")] {
        let (exit, out, err) = uninstalled(Scope::Everything, &outside);
        let line = format!("Downloaded models {MODELS} (1 B): not removed: {why} {by_hand}");
        assert_eq!(of_downloads(&out), [line.as_str()]);
        assert_eq!(out.last().unwrap(), PROGRAM_STAYS);
        assert_eq!(exit, EXIT_COMMAND_ERROR);
        assert_eq!(err, [line.as_str(), PROGRAM_STAYS]);
        let taken = outside.taken.take();
        assert_eq!(taken, [("delete", MODELS.into())], "the app is not taken");
    }
}

#[test]
fn a_folder_without_an_absolute_path_is_never_deleted() {
    let outside = computer(vec![folder("toolcrab/models", None)]);
    let (exit, out, err) = uninstalled(Scope::Everything, &outside);
    let line = "Downloaded models toolcrab/models: not removed: this is not an absolute path. Run \
                this again, or delete this folder yourself.";
    assert_eq!(of_downloads(&out), [line]);
    assert_eq!(err, [line, PROGRAM_STAYS]);
    assert_eq!(exit, EXIT_COMMAND_ERROR);
    assert_eq!(outside.taken.take(), []);
}

#[test]
fn folders_that_cannot_be_told_any_more_are_a_failure_and_nothing_is_deleted() {
    let system = system();
    let plan = planned(Scope::Everything, &real(&system, &computer(both())));
    let outside = Computer {
        own_data: None,
        ..computer(Vec::new())
    };
    let results = super::plan_tests::results_of(&plan, &mut real(&system, &outside));
    let (exit, out, _) = super::plan_tests::written(&results);
    let line = "Downloaded files: not removed: their folders cannot be told. Run this again.";
    assert!(out.lines().any(|one| one == line), "{out}");
    assert!(out.ends_with(&format!("{PROGRAM_STAYS}\n")), "{out}");
    assert_eq!(exit, EXIT_COMMAND_ERROR);
    assert_eq!(outside.taken.take(), []);
}

#[test]
fn an_app_that_stays_keeps_the_downloads() {
    let outside = Computer {
        app_stays: true,
        ..computer(both())
    };
    let (exit, out, err) = uninstalled(Scope::Everything, &outside);
    let expected = [
        format!("Downloaded models {MODELS} (6.5 GB): not removed: Toolcrab is still running"),
        format!("Downloaded updates {UPDATES}: not removed: Toolcrab is still running"),
    ];
    assert_eq!(of_downloads(&out), expected);
    assert_eq!(of_downloads(&err), expected);
    assert_eq!(exit, EXIT_COMMAND_ERROR);
    assert_eq!(outside.taken.take(), []);
}

#[test]
fn the_integrations_alone_never_touch_the_downloads() {
    let outside = computer(both());
    let preview = previewed(Scope::Integrations, &outside);
    assert!(of_downloads(&preview).is_empty(), "{preview:?}");
    let (exit, out, err) = uninstalled(Scope::Integrations, &outside);
    assert!(of_downloads(&out).is_empty(), "{out:?}");
    assert_eq!((exit, err), (EXIT_OK, vec![]));
    assert_eq!(outside.taken.take(), []);
}

#[test]
fn the_run_does_with_the_downloads_what_the_preview_told() {
    let system = system();
    let mut linked = both();
    linked[0].is_link = true;
    linked[0].bytes = None;
    for downloads in [Vec::new(), both(), linked] {
        for scope in [Scope::Integrations, Scope::Everything] {
            let outside = computer(downloads.clone());
            let name = format!("{downloads:?}, {scope:?}");
            let open = run_as_told(&name, &system, scope, &mut real(&system, &outside));
            assert_eq!(open, [], "{name}");
        }
    }
}

/// The folders of a Mac in `root`, with a file in each place that Toolcrab keeps something in, and
/// 10 bytes of models and 3 of updates.
fn on_disk(root: &TempDir) -> (AppDirs, Computer) {
    let dirs = macos_dirs(root.path());
    for (name, text) in [
        ("config.toml", "x"),
        ("claude-status-line.json", "x"),
        ("clipboard/history", "x"),
        ("dictation/one.wav", "x"),
        ("models/voice/one.bin", "1234567890"),
        ("updates/new.zip", "123"),
    ] {
        let file = dirs.data.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }
    let outside = Computer {
        on_disk: Some(dirs.clone()),
        ..computer(Vec::new())
    };
    (dirs, outside)
}

fn names_in(folder: &Path) -> Vec<String> {
    let entries = fs::read_dir(folder).unwrap();
    let mut names: Vec<_> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

const CONTENT: [&str; 4] = [
    "claude-status-line.json",
    "clipboard",
    "config.toml",
    "dictation",
];

#[test]
fn on_a_real_folder_only_the_downloads_go() {
    let root = TempDir::new("uninstall-downloads");
    let (dirs, outside) = on_disk(&root);
    let before = names_in(&dirs.data);
    previewed(Scope::Everything, &outside);
    assert_eq!(names_in(&dirs.data), before, "a preview deletes nothing");

    let (models, updates) = (dirs.data.join("models"), dirs.data.join("updates"));
    let (exit, out, err) = uninstalled(Scope::Everything, &outside);
    let expected = [
        format!("Downloaded models {} (10 B): deleted", models.display()),
        format!("Downloaded updates {} (3 B): deleted", updates.display()),
    ];
    assert_eq!(of_downloads(&out), expected);
    assert_eq!((exit, err), (EXIT_OK, vec![]));
    assert_eq!(names_in(&dirs.data), CONTENT);
    assert!(dirs.data.join("clipboard/history").exists());
    assert!(dirs.data.join("dictation/one.wav").exists());

    let (exit, out, _) = uninstalled(Scope::Everything, &outside);
    assert_eq!(of_downloads(&out), ["Downloaded files: nothing there"]);
    assert_eq!(exit, EXIT_OK, "a second run");
}

#[cfg(unix)]
#[test]
fn the_target_of_a_link_in_the_models_stays() {
    let root = TempDir::new("uninstall-link-in-models");
    let (dirs, outside) = on_disk(&root);
    let elsewhere = root.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    fs::write(elsewhere.join("big.bin"), "x").unwrap();
    std::os::unix::fs::symlink(&elsewhere, dirs.data.join("models/linked")).unwrap();
    let (exit, _, err) = uninstalled(Scope::Everything, &outside);
    assert_eq!((exit, err), (EXIT_OK, vec![]));
    assert_eq!(names_in(&dirs.data), CONTENT);
    assert!(elsewhere.join("big.bin").exists());
}

#[cfg(unix)]
#[test]
fn a_linked_models_folder_is_kept_and_named() {
    let root = TempDir::new("uninstall-linked-models");
    let (dirs, outside) = on_disk(&root);
    let (models, elsewhere) = (dirs.data.join("models"), root.join("elsewhere"));
    fs::rename(&models, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &models).unwrap();
    let line = format!("Downloaded models {}: {LINK}", models.display());
    let preview = previewed(Scope::Everything, &outside);
    assert!(preview.contains(&line), "{preview:?}");

    let (exit, out, err) = uninstalled(Scope::Everything, &outside);
    assert_eq!(of_downloads(&out)[0], line);
    assert_eq!((exit, err), (EXIT_OK, vec![line]));
    assert!(models.is_symlink(), "the link itself stays");
    assert!(elsewhere.join("voice/one.bin").exists());
    assert_eq!(deleted(&outside), [dirs.data.join("updates")]);
}

#[cfg(unix)]
#[test]
fn downloads_in_a_linked_folder_of_toolcrab_stay() {
    let root = TempDir::new("uninstall-linked-data");
    let (dirs, outside) = on_disk(&root);
    let elsewhere = root.join("elsewhere");
    fs::rename(&dirs.data, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &dirs.data).unwrap();
    let before = names_in(&elsewhere);
    let (exit, out, _) = uninstalled(Scope::Everything, &outside);
    let downloads = of_downloads(&out);
    assert_eq!(downloads.len(), 2, "{out:?}");
    assert!(downloads.iter().all(|line| line.ends_with(LINK)));
    assert_eq!(exit, EXIT_OK);
    assert_eq!(names_in(&elsewhere), before);
    assert!(deleted(&outside).is_empty());
}
