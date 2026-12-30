use super::*;

const APP: &str = "/usr/bin/toolcrab";
const KEPT: &str = "/home/me/.local/share/toolcrab/removal/Toolcrab-0.5.0-kept/toolcrab";

#[test]
fn the_units_have_the_proven_shape() {
    assert_eq!(
        path_unit(Path::new(APP)).unwrap(),
        "[Path]
PathChanged=/usr/bin/toolcrab
[Install]
WantedBy=default.target
"
    );
    assert_eq!(
        service_unit(Path::new(KEPT), &["removal-watch"], Path::new(APP)).unwrap(),
        "[Unit]
ConditionPathExists=!/usr/bin/toolcrab
ConditionEnvironment=|WAYLAND_DISPLAY
ConditionEnvironment=|DISPLAY
PartOf=graphical-session.target
After=graphical-session.target
StartLimitIntervalSec=0
[Service]
Type=exec
ExecStart=/home/me/.local/share/toolcrab/removal/Toolcrab-0.5.0-kept/toolcrab removal-watch
[Install]
WantedBy=graphical-session.target
"
    );
}

#[test]
fn a_watched_path_stands_as_it_is_but_for_the_percent_sign() {
    for (path, written) in [
        ("/a b/T.AppImage", "/a b/T.AppImage"),
        ("/100%/%h/T", "/100%%/%%h/T"),
        ("/%%", "/%%%%"),
        ("/$HOME/${X}/T", "/$HOME/${X}/T"),
        ("/it's/\"q\"/T", "/it's/\"q\"/T"),
        ("/b\\s/T", "/b\\s/T"),
        ("/two\\\\", "/two\\\\"),
        ("/tab\there/#;T", "/tab\there/#;T"),
        ("/Інструменти/ツール/🦀", "/Інструменти/ツール/🦀"),
    ] {
        let program = Path::new(path);
        let unit = path_unit(program).unwrap();
        assert!(
            unit.contains(&format!("\nPathChanged={written}\n")),
            "{unit}"
        );
        let unit = service_unit(Path::new(KEPT), &[], program).unwrap();
        assert!(
            unit.contains(&format!("\nConditionPathExists=!{written}\n")),
            "{unit}"
        );
    }
}

#[test]
fn a_watched_path_that_would_be_read_as_another_is_refused() {
    for path in [
        "",
        "toolcrab",
        "./toolcrab",
        "/a\nb",
        "/a\n[Service]\nExecStart=/bin/x",
        "/a\rb",
        "/a\0b",
        "/a ",
        "/a\t",
        "/a\n",
        "/one\\",
        "/three\\\\\\",
    ] {
        let program = Path::new(path);
        assert!(path_unit(program).is_err(), "{path:?}");
        assert!(
            service_unit(Path::new(KEPT), &[], program).is_err(),
            "{path:?}"
        );
    }
}

fn exec(kept: &str, args: &[&str]) -> Result<String> {
    let unit = service_unit(Path::new(kept), args, Path::new(APP))?;
    let line = unit
        .lines()
        .find_map(|line| line.strip_prefix("ExecStart="));
    Ok(line.unwrap().to_string())
}

#[test]
fn the_kept_program_is_quoted_and_its_dollar_sign_stays_one() {
    for (path, written) in [
        ("/k/toolcrab", "/k/toolcrab"),
        ("/my data/toolcrab", "\"/my data/toolcrab\""),
        ("/100%/t", "/100%%/t"),
        ("/$HOME/t", "/$HOME/t"),
        ("/a;b/#c/t", "\"/a;b/#c/t\""),
        ("/Дані/t", "\"/Дані/t\""),
    ] {
        assert_eq!(exec(path, &[]).unwrap(), written);
    }
    for path in [
        "k/t",
        "",
        "/it's/t",
        "/\"q\"/t",
        "/b\\s/t",
        "/a\tb",
        "/a\nb",
        "/a\rb",
        "/a\0b",
        "/a\u{7f}b",
    ] {
        assert!(exec(path, &[]).is_err(), "{path:?}");
    }
}

#[test]
fn each_argument_stays_one_word_with_its_own_text() {
    for (arg, written) in [
        ("removal-watch", "removal-watch"),
        ("", "\"\""),
        ("two words", "\"two words\""),
        ("$HOME", "$$HOME"),
        ("${A} 5%", "\"$${A} 5%%\""),
        ("say \"hi\"", "\"say \\\"hi\\\"\""),
        ("it's", "\"it's\""),
        ("a\\b", "\"a\\\\b\""),
        (";", "\";\""),
        ("a\tb", "\"a\tb\""),
        ("ю", "\"ю\""),
    ] {
        assert_eq!(exec("/k", &[arg, "x"]).unwrap(), format!("/k {written} x"));
    }
    for arg in ["a\nb", "\n", "a\rb", "a\0b"] {
        assert!(exec("/k", &[arg]).is_err(), "{arg:?}");
    }
}

/// Decision record: `docs/adr/0019-unix-only-path-tests.md`.
#[cfg(unix)]
mod on_unix {
    use std::ffi::OsStr;
    use std::fs;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use super::*;
    use crate::EntryRemoval;
    use crate::owner_only::testing::{TestDir, test_dir};
    use crate::removal_watch::reader;
    use crate::removal_watch::trigger::tests::{identity, look_and_run};
    use crate::removal_watch::trigger::{
        Action, WatcherPlaces, install_or_renew, remove_from_inside, remove_from_outside,
        remove_own,
    };

    /// A `systemctl` that notes its arguments. Its systemd is the folder `state`: `<unit>.on` holds
    /// the unit's ActiveState, `<unit>.wanted` is there from its enabling to the first reload
    /// without its link, and a unit is enabled while its link is there.
    const SYSTEMCTL: &str = r#"#!/bin/sh
cd "$XDG_RUNTIME_DIR" || exit 99
shift
echo "$*" >> calls
[ -e "refuse-$1" ] && { echo 'no way' >&2; exit 1; }
units=../config/systemd/user
case $1 in
show)
    case $2 in
    --property=ActiveState)
        on=inactive; [ -e "state/$3.on" ] && read -r on < "state/$3.on"
        echo "ActiveState=$on" ;;
    --property=UnitFileState)
        on=; for link in "$units"/*.wants/"$3"; do [ -e "$link" ] && on=enabled; done
        echo "UnitFileState=$on" ;;
    --property=LoadState)
        on=not-found; [ -f "$units/$3" ] || [ -e "state/$3.wanted" ] && on=loaded
        echo "LoadState=$on" ;;
    esac ;;
daemon-reload)
    for wanted in state/*.wanted; do
        unit=${wanted#state/}; unit=${unit%.wanted}
        on=; for link in "$units"/*.wants/"$unit"; do [ -L "$link" ] && on=1; done
        [ "$on" ] || rm -f "$wanted"
    done ;;
stop) [ -e "state/$2.on" ] || exit 5; rm "state/$2.on" ;;
reset-failed) rm "state/$2.on" ;;
enable)
    for unit in "$3" "$4"; do
        [ -f "$units/$unit" ] || exit 1
        wants=$units/$(sed -n 's/^WantedBy=//p' "$units/$unit").wants
        mkdir -p "$wants"; ln -sf "../$unit" "$wants/$unit"; : > "state/$unit.wanted"
    done
    echo active > "state/$3.on" ;;
esac
"#;

    struct Setup {
        dir: TestDir,
        system: Systemd,
        places: WatcherPlaces,
    }

    fn setup(name: &str) -> Setup {
        let dir = test_dir(name);
        let runtime = dir.join("runtime");
        fs::create_dir_all(runtime.join("systemd")).unwrap();
        fs::create_dir_all(runtime.join("state")).unwrap();
        let systemctl = dir.join("systemctl");
        fs::write(&systemctl, SYSTEMCTL).unwrap();
        fs::set_permissions(&systemctl, fs::Permissions::from_mode(0o700)).unwrap();
        let places = WatcherPlaces::linux(&dir.join("config"), &dir.join("data"));
        Setup {
            dir,
            system: Systemd { systemctl, runtime },
            places,
        }
    }

    impl Setup {
        fn app(&self, path: &str, version: &str) -> InstalledApp {
            let program = self.dir.join(path);
            fs::create_dir_all(program.parent().unwrap()).unwrap();
            fs::write(&program, version).unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
            InstalledApp {
                place: program.clone(),
                program,
                version: version.into(),
            }
        }

        fn run(&self, app: &InstalledApp) -> Action {
            install_or_renew(Some(app), &["x"], &self.places, &self.system).unwrap()
        }

        /// The calls since the last look, without the questions.
        fn calls(&self) -> Vec<String> {
            let file = self.system.runtime.join("calls");
            let text = fs::read_to_string(&file).unwrap_or_default();
            let _ = fs::remove_file(file);
            text.lines()
                .filter(|line| !line.starts_with("show"))
                .map(str::to_string)
                .collect()
        }

        fn set(&self, unit: &str, state: &str) {
            let file = format!("state/toolcrab-removal.{unit}.on");
            fs::write(self.system.runtime.join(file), format!("{state}\n")).unwrap();
        }

        fn units(&self) -> [String; 2] {
            [0, 1].map(|at| fs::read_to_string(&self.places.job_files[at]).unwrap())
        }

        fn links(&self) -> [bool; 2] {
            [0, 1].map(|at| {
                fs::symlink_metadata(wanted_link(&self.places.job_files[at]).unwrap()).is_ok()
            })
        }

        fn kept(&self) -> Vec<PathBuf> {
            fs::read_dir(&self.places.kept_folder)
                .unwrap()
                .map(|entry| entry.unwrap().path().join("toolcrab"))
                .collect()
        }

        fn assert_nothing_left(&self) {
            assert_eq!(self.links(), [false, false]);
            assert!(!self.places.job_files.iter().any(|file| file.exists()));
            assert!(!self.places.kept_folder.exists());
        }
    }

    const RELOAD: &str = "daemon-reload";
    const ENABLE: &str = "enable --now toolcrab-removal.path toolcrab-removal.service";
    const STOP_PATH: &str = "stop toolcrab-removal.path";
    const STOP_SERVICE: &str = "stop toolcrab-removal.service";

    #[test]
    fn the_units_are_installed_left_and_renewed_with_these_calls() {
        let setup = setup("units-calls");
        let app = setup.app("My Apps/T 100%.AppImage", "0.5.0");
        assert_eq!(setup.run(&app), Action::Install);
        assert_eq!(setup.calls(), [RELOAD, RELOAD, ENABLE]);
        assert_eq!(setup.links(), [true, true]);
        let kept = setup
            .places
            .kept_folder
            .join("Toolcrab-0.5.0-kept/toolcrab");
        assert_eq!(setup.kept(), std::slice::from_ref(&kept));
        assert_eq!(fs::read_to_string(&kept).unwrap(), "0.5.0");
        assert_eq!(fs::metadata(&kept).unwrap().mode() & 0o777, 0o755);
        assert_eq!(
            setup.units(),
            [
                path_unit(&app.program).unwrap(),
                service_unit(&kept, &["x"], &app.program).unwrap()
            ]
        );
        assert_eq!(setup.run(&app), Action::Leave);
        assert!(setup.calls().is_empty());

        let updated = setup.app("My Apps/T 100%.AppImage", "0.6.0");
        assert_eq!(setup.run(&updated), Action::Renew);
        assert_eq!(setup.calls(), [STOP_PATH, RELOAD, RELOAD, ENABLE]);
        let kept = setup
            .places
            .kept_folder
            .join("Toolcrab-0.6.0-kept/toolcrab");
        assert_eq!(setup.kept(), [kept]);
        assert_eq!(setup.run(&updated), Action::Leave);
    }

    #[test]
    fn a_moved_appimage_is_watched_at_its_new_path_only() {
        let setup = setup("units-moved");
        let old = setup.app("Downloads/T.AppImage", "0.5.0");
        assert_eq!(setup.run(&old), Action::Install);
        let new = setup.app("Apps/T.AppImage", "0.5.0");
        fs::remove_file(&old.program).unwrap();
        assert_eq!(setup.run(&new), Action::Renew);
        for unit in setup.units() {
            assert!(unit.contains("/Apps/T.AppImage\n"), "{unit}");
            assert!(!unit.contains("Downloads"), "{unit}");
        }
        let folder = setup.places.job_files[0].parent().unwrap();
        assert_eq!(
            fs::read_dir(folder).unwrap().count(),
            4,
            "2 units, 2 targets"
        );
        assert_eq!(setup.run(&new), Action::Leave);
    }

    #[test]
    fn a_job_that_is_not_whole_in_systemd_is_renewed() {
        let setup = setup("units-parts");
        let app = setup.app("T.AppImage", "0.5.0");
        setup.run(&app);
        for at in [0, 1] {
            fs::remove_file(wanted_link(&setup.places.job_files[at]).unwrap()).unwrap();
            assert_eq!(setup.run(&app), Action::Renew, "link {at}");
            fs::remove_file(&setup.places.job_files[at]).unwrap();
            assert_eq!(setup.run(&app), Action::Renew, "file {at}");
            assert_eq!(setup.run(&app), Action::Leave);
        }
        setup.calls();
        setup.set("path", "failed");
        assert_eq!(setup.run(&app), Action::Renew);
        assert_eq!(
            setup.calls(),
            ["reset-failed toolcrab-removal.path", RELOAD, RELOAD, ENABLE]
        );
    }

    #[test]
    fn from_outside_a_running_watcher_is_ended_and_nothing_is_left() {
        let setup = setup("units-outside");
        let app = setup.app("T.AppImage", "0.5.0");
        setup.run(&app);
        setup.set("service", "active");
        let units = setup.places.job_files[0].parent().unwrap();
        let other = units.join("default.target.wants/other.service");
        fs::write(&other, "").unwrap();
        setup.calls();
        remove_from_outside(&setup.places, &setup.system).unwrap();
        assert_eq!(setup.calls(), [STOP_PATH, STOP_SERVICE, RELOAD]);
        setup.assert_nothing_left();
        assert!(app.program.is_file());
        assert!(other.is_file(), "the unit of another program stays");
        assert_eq!(fs::read_dir(units).unwrap().count(), 1, "no empty folder");
        remove_from_outside(&setup.places, &setup.system).unwrap();
        assert_eq!(setup.calls(), [RELOAD]);
    }

    #[test]
    fn from_inside_the_own_service_is_never_stopped() {
        let setup = setup("units-inside");
        let app = setup.app("T.AppImage", "0.5.0");
        setup.run(&app);
        setup.set("service", "active");
        setup.calls();
        remove_from_inside(&setup.places, &setup.system).unwrap();
        assert_eq!(setup.calls(), [STOP_PATH, RELOAD]);
        setup.assert_nothing_left();
        remove_from_inside(&setup.places, &setup.system).unwrap();
        assert_eq!(setup.calls(), [RELOAD]);
    }

    #[test]
    fn from_inside_a_unit_file_that_stays_keeps_the_login_check() {
        for at in [0, 1] {
            let setup = setup(&format!("units-inside-stays-{at}"));
            setup.run(&setup.app("T.AppImage", "0.5.0"));
            setup.calls();
            fs::remove_file(&setup.places.job_files[at]).unwrap();
            fs::create_dir(&setup.places.job_files[at]).unwrap();
            assert!(remove_from_inside(&setup.places, &setup.system).is_err());
            assert!(setup.calls().is_empty());
            assert!(setup.links()[1] && setup.places.job_files[1].exists());
            assert_eq!(setup.kept().len(), 1);
        }
    }

    #[test]
    fn a_failing_stop_does_not_keep_the_units() {
        let setup = setup("units-refused");
        setup.run(&setup.app("T.AppImage", "0.5.0"));
        fs::write(setup.system.runtime.join("refuse-stop"), "").unwrap();
        let error = remove_from_outside(&setup.places, &setup.system).unwrap_err();
        assert!(error.to_string().contains("no way"), "{error}");
        setup.assert_nothing_left();
    }

    #[test]
    fn without_a_systemd_of_the_user_nothing_is_made_and_leftovers_go() {
        let setup = setup("units-no-systemd");
        let app = setup.app("T.AppImage", "0.5.0");
        fs::remove_dir(setup.system.runtime.join("systemd")).unwrap();
        assert_eq!(setup.run(&app), Action::NotHere);
        assert!(!setup.places.kept_folder.exists());
        remove_from_outside(&setup.places, &setup.system).unwrap();

        fs::create_dir(setup.system.runtime.join("systemd")).unwrap();
        setup.run(&app);
        setup.calls();
        fs::remove_dir(setup.system.runtime.join("systemd")).unwrap();
        remove_from_outside(&setup.places, &setup.system).unwrap();
        assert!(setup.calls().is_empty());
        setup.assert_nothing_left();
    }

    impl Setup {
        fn remove(&self) -> EntryRemoval {
            remove_own(
                &self.places,
                &self.system,
                &self.dir.join("asking/toolcrab"),
            )
        }

        #[track_caller]
        fn assert_removal_fails(&self, expected: &str) {
            match self.remove() {
                EntryRemoval::Failed(error) => {
                    assert!(error.to_string().contains(expected), "{error}");
                }
                outcome => panic!("{outcome:?}"),
            }
        }

        #[track_caller]
        fn assert_removed_then_nothing_there(&self, calls: &[&str]) {
            self.calls();
            let outcome = self.remove();
            assert!(matches!(outcome, EntryRemoval::Removed), "{outcome:?}");
            assert_eq!(self.calls(), calls);
            self.assert_nothing_left();
            let state = self.system.runtime.join("state");
            assert_eq!(fs::read_dir(state).unwrap().count(), 0);
            let outcome = self.remove();
            assert!(matches!(outcome, EntryRemoval::NothingThere), "{outcome:?}");
            assert!(self.calls().is_empty());
        }

        /// Makes the link of the job file `at`, which is not there itself.
        fn leave_link(&self, at: usize) {
            let link = wanted_link(&self.places.job_files[at]).unwrap();
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink("../gone", link).unwrap();
        }

        fn allow_writing(&self, folder: &Path, allowed: bool) {
            let mode = if allowed { 0o700 } else { 0o500 };
            fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
        }
    }

    #[test]
    fn what_systemd_refused_is_tried_again_by_the_next_removal() {
        for (refused, state, calls) in [
            ("stop", "active", &[STOP_PATH, RELOAD][..]),
            (
                "reset-failed",
                "failed",
                &["reset-failed toolcrab-removal.path", RELOAD][..],
            ),
            ("daemon-reload", "active", &[RELOAD][..]),
        ] {
            let setup = setup(&format!("units-again-{refused}"));
            setup.run(&setup.app("T.AppImage", "0.5.0"));
            setup.set("path", state);
            let refusal = setup.system.runtime.join(format!("refuse-{refused}"));
            fs::write(&refusal, "").unwrap();
            for _ in 0..2 {
                setup.assert_removal_fails("no way");
                setup.assert_nothing_left();
            }
            fs::remove_file(refusal).unwrap();
            setup.assert_removed_then_nothing_there(calls);
        }
    }

    #[test]
    fn a_link_that_could_not_be_deleted_goes_with_the_next_removal() {
        for at in [0, 1] {
            let setup = setup(&format!("units-link-stays-{at}"));
            setup.run(&setup.app("T.AppImage", "0.5.0"));
            let link = wanted_link(&setup.places.job_files[at]).unwrap();
            let folder = link.parent().unwrap();
            setup.allow_writing(folder, false);
            for _ in 0..2 {
                setup.assert_removal_fails("cannot remove");
                assert_eq!(setup.links(), [at == 0, at == 1]);
                assert!(!setup.places.job_files.iter().any(|file| file.exists()));
            }
            setup.allow_writing(folder, true);
            setup.assert_removed_then_nothing_there(&[RELOAD]);
        }
    }

    /// Installs a watcher whose saved identity says that it watches the program at `path`.
    fn install_for(setup: &Setup, path: &str) {
        let app = setup.app(path, "0.5.0");
        setup.run(&app);
        let file = setup.places.kept_folder.join(reader::IDENTITY_FILE);
        fs::write(file, identity(&app.program, 1)).unwrap();
    }

    #[test]
    fn the_look_says_what_the_removal_then_does_for_every_part_that_is_left() {
        type State = fn(&Setup);
        let states: [(&str, State, &str); 11] = [
            ("nothing", |_| {}, "nothing"),
            (
                "own",
                |setup| install_for(setup, "asking/toolcrab"),
                "removed",
            ),
            (
                "of-another",
                |setup| install_for(setup, "other/toolcrab"),
                "kept",
            ),
            ("path-runs", |setup| setup.set("path", "active"), "removed"),
            (
                "path-failed",
                |setup| setup.set("path", "failed"),
                "removed",
            ),
            (
                "service-runs",
                |setup| setup.set("service", "active"),
                "removed",
            ),
            ("path-link", |setup| setup.leave_link(0), "removed"),
            ("service-link", |setup| setup.leave_link(1), "removed"),
            (
                "link-without-systemd",
                |setup| {
                    setup.leave_link(1);
                    fs::remove_dir(setup.system.runtime.join("systemd")).unwrap();
                },
                "removed",
            ),
            (
                "no-systemd",
                |setup| {
                    fs::write(setup.system.runtime.join("refuse-show"), "").unwrap();
                    fs::remove_dir(setup.system.runtime.join("systemd")).unwrap();
                },
                "nothing",
            ),
            (
                "no-answer",
                |setup| fs::write(setup.system.runtime.join("refuse-show"), "").unwrap(),
                "failed",
            ),
        ];
        for (name, state, expected) in states {
            let setup = setup(&format!("units-look-{name}"));
            let asking = setup.app("asking/toolcrab", "0.5.0").program;
            state(&setup);
            let both = look_and_run(&setup.places, &setup.system, &asking);
            assert_eq!(both, [expected; 2], "{name}");
            if expected == "removed" {
                setup.assert_nothing_left();
                let again = look_and_run(&setup.places, &setup.system, &asking);
                assert_eq!(again, ["nothing"; 2], "{name}, again");
            }
        }
    }

    #[test]
    fn a_path_that_is_not_unicode_is_refused_before_anything_is_made() {
        let setup = setup("units-not-unicode");
        let program = PathBuf::from(OsStr::from_bytes(b"/tool\xffcrab"));
        let app = InstalledApp {
            place: program.clone(),
            program,
            version: "0.5.0".into(),
        };
        assert!(install_or_renew(Some(&app), &[], &setup.places, &setup.system).is_err());
        assert!(!setup.places.kept_folder.exists() && setup.calls().is_empty());
    }

    #[test]
    fn a_copy_of_nothing_is_an_error() {
        let setup = setup("units-copy-nothing");
        let gone = setup.dir.join("gone.AppImage");
        let error = setup.system.copy_app(&gone, &setup.dir.join("copy"));
        assert!(error.unwrap_err().to_string().contains("gone.AppImage"));
    }
}
