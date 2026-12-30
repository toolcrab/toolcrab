use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

use super::*;
use crate::owner_only::testing::{TestDir, test_dir};
use crate::removal_watch::trigger::{
    Action, InstalledApp, WatcherPlaces, install_or_renew, remove_from_inside, remove_from_outside,
};

/// A stand-in for `launchctl`: it notes its arguments, and the file `loaded` is its launchd.
fn fake(dir: &Path, print_code: i32) -> Launchd {
    let launchctl = dir.join("launchctl");
    let script = format!(
        "#!/bin/sh\ncd '{}' || exit 99\necho \"$*\" >> calls\ncase $1 in\n\
         print) [ -e loaded ] || exit {print_code} ;;\n\
         bootstrap) [ -e refuse ] && {{ echo 'no way' >&2; exit 5; }}; touch loaded ;;\n\
         bootout) rm loaded ;;\nesac\n",
        dir.display()
    );
    fs::write(&launchctl, script).unwrap();
    fs::set_permissions(&launchctl, fs::Permissions::from_mode(0o700)).unwrap();
    Launchd {
        label: "org.toolcrab.test".into(),
        launchctl,
    }
}

fn calls(dir: &Path) -> Vec<String> {
    let text = fs::read_to_string(dir.join("calls")).unwrap_or_default();
    let _ = fs::remove_file(dir.join("calls"));
    text.lines().map(str::to_string).collect()
}

fn bundle(dir: &TestDir) -> InstalledApp {
    let place = dir.join("My Apps/Toolcrab.app");
    let program = place.join("Contents/MacOS/toolcrab");
    fs::create_dir_all(program.parent().unwrap()).unwrap();
    fs::create_dir_all(place.join("Contents/Resources/empty")).unwrap();
    fs::write(&program, vec![7; 100_000]).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(place.join("Contents/Info.plist"), "info").unwrap();
    symlink("../Info.plist", place.join("Contents/Resources/link")).unwrap();
    InstalledApp {
        place,
        program,
        version: "0.5.0".into(),
    }
}

#[test]
fn the_copy_of_a_bundle_is_equal() {
    let dir = test_dir("removal-copy");
    let app = bundle(&dir);
    let copy = dir.join("Toolcrab-new");
    fake(&dir, NO_JOB).copy_app(&app.place, &copy).unwrap();
    let program = copy.join("Contents/MacOS/toolcrab");
    assert_eq!(fs::read(&program).unwrap(), fs::read(&app.program).unwrap());
    assert_eq!(fs::metadata(&program).unwrap().mode() & 0o777, 0o755);
    assert_eq!(
        fs::read_link(copy.join("Contents/Resources/link")).unwrap(),
        Path::new("../Info.plist")
    );
    assert!(copy.join("Contents/Resources/empty").is_dir());
    assert!(!copy.join("Toolcrab.app").exists(), "itself, not inside");

    fs::write(&program, "changed").unwrap();
    assert_eq!(fs::read(&app.program).unwrap().len(), 100_000);
}

#[test]
fn a_copy_of_nothing_is_an_error() {
    let dir = test_dir("removal-copy-nothing");
    let error = fake(&dir, NO_JOB)
        .copy_app(&dir.join("gone.app"), &dir.join("copy"))
        .unwrap_err();
    assert!(error.to_string().contains("gone.app"), "{error}");
}

#[test]
fn the_job_is_installed_renewed_and_removed_with_these_calls() {
    let dir = test_dir("removal-job");
    let mut app = bundle(&dir);
    let system = fake(&dir, NO_JOB);
    let places = WatcherPlaces::macos(&dir.join("home"), &dir.join("data"));
    let domain = Launchd::domain();
    let print = format!("print {domain}/org.toolcrab.test");
    let bootout = format!("bootout {domain}/org.toolcrab.test");
    let bootstrap = format!("bootstrap {domain} {}", places.job_files[0].display());
    let run = |app: &InstalledApp| {
        let action = install_or_renew(Some(app), &["x"], &places, &system).unwrap();
        (action, calls(&dir))
    };

    let (action, made) = run(&app);
    assert_eq!(action, Action::Install);
    assert_eq!(made, [&print, &print, &bootstrap].map(String::clone));
    assert_eq!(run(&app), (Action::Leave, vec![print.clone()]));
    app.version = "0.6.0".into();
    let (action, made) = run(&app);
    assert_eq!(action, Action::Renew);
    assert_eq!(
        made,
        [&print, &print, &bootout, &print, &bootstrap].map(String::clone)
    );

    remove_from_outside(&places, &system).unwrap();
    assert_eq!(calls(&dir), [&print, &bootout, &print].map(String::clone));
    assert!(!places.job_files[0].exists() && !places.kept_folder.exists());
    remove_from_outside(&places, &system).unwrap();
    remove_from_inside(&places, &system).unwrap();
    assert_eq!(calls(&dir), [&print, &print].map(String::clone));
    assert!(app.program.is_file());
}

#[test]
fn a_refused_load_tells_what_launchd_said() {
    let dir = test_dir("removal-refused");
    fs::write(dir.join("refuse"), "").unwrap();
    let error = fake(&dir, NO_JOB).load(&["/job".into()]).unwrap_err();
    assert!(error.to_string().contains("no way"), "{error}");
}

#[test]
fn only_the_two_known_answers_mean_not_loaded() {
    let dir = test_dir("removal-print");
    for code in [NO_DOMAIN, NO_JOB] {
        assert!(!fake(&dir, code).is_loaded(&[]).unwrap(), "{code}");
        assert!(!fake(&dir, code).is_any_part_left(&[]).unwrap(), "{code}");
    }
    for code in [1, 5, 125] {
        assert!(fake(&dir, code).is_loaded(&[]).is_err(), "{code}");
        assert!(fake(&dir, code).is_any_part_left(&[]).is_err(), "{code}");
    }
    fs::write(dir.join("loaded"), "").unwrap();
    assert!(fake(&dir, NO_JOB).is_loaded(&[]).unwrap());
    assert!(fake(&dir, NO_JOB).is_any_part_left(&[]).unwrap());
    let mut missing = fake(&dir, NO_JOB);
    missing.launchctl = dir.join("none");
    assert!(missing.is_loaded(&[]).is_err());
    assert!(missing.is_any_part_left(&[]).is_err());
}

#[test]
fn the_system_reads_odd_paths_back_as_they_were() {
    let dir = test_dir("removal-plist");
    let file = dir.join("job.plist");
    let long = format!("/Applications/{}/Toolcrab.app", "a".repeat(900));
    for path in [
        "/Applications/My Tools/Toolcrab.app",
        "/Applications/Tom & Jerry's \"tools\"/<new>/100%/Toolcrab.app",
        "/Applications/Інструменти/ツール/🦀.app",
        "/Applications/&amp;literal/a;b&#38;c",
        "/A</string><true/>]]>&B",
        " /leading and trailing ",
        long.as_str(),
    ] {
        let text = launch_agent("l&<", Path::new(path), &[path], &[Path::new(path); 2]).unwrap();
        fs::write(&file, text).unwrap();
        let read = |key: &str| {
            let output = Command::new("/usr/bin/plutil")
                .args(["-extract", key, "raw", "-n", "-o", "-"])
                .arg(&file)
                .output()
                .unwrap();
            assert!(output.status.success(), "{key} {path}");
            String::from_utf8(output.stdout).unwrap()
        };
        for key in [
            "ProgramArguments.0",
            "ProgramArguments.1",
            "WatchPaths.0",
            "WatchPaths.1",
        ] {
            assert_eq!(read(key), path, "{key}");
        }
        assert_eq!(read("Label"), "l&<");
        assert_eq!(read("RunAtLoad"), "true");
    }
}
