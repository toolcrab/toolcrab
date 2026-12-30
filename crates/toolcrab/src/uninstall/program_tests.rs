use std::ffi::OsString;
use std::path::{Path, PathBuf};

use toolcrab_platform::{EntryRemoval, KeptFor, PermissionsReset};
use toolcrab_update::install::{Install, MacApp};

use super::entry_tests::Computer;
use super::plan::{Item, Keep, Note, OsEntry, Plan, Step, Work};
use super::plan_tests::{failure, full_plan, results_of, run_as_told};
use super::program::{End, Program, program, target};
use super::run::{Actions, Outcome};
use super::*;
use crate::agents::config_file::FileError;
use crate::agents::tests::{FakeSystem, unix_home};
use crate::agents::{AgentId, Os, RealSystem};

const APP: &str = "/Applications/Toolcrab.app";
const IN_APP: &str = "/Applications/Toolcrab.app/Contents/MacOS/toolcrab";
const IMAGE: &str = "/home/me/apps/Toolcrab.AppImage";
const DEB: &str = "/usr/bin/toolcrab";
const BUILD: &str = "/home/me/src/target/release/toolcrab";
const BUILT_APP: &str = "/home/me/src/target/debug/Toolcrab.app";
const IN_BUILT_APP: &str = "/home/me/src/target/debug/Toolcrab.app/Contents/MacOS/toolcrab";
const EXE: &str = "/programs/Toolcrab/toolcrab.exe";

const BY_APT: &str = "kept, because it was installed as a package. To remove it, run `sudo apt \
                      remove toolcrab`.";
const BY_USER: &str = "kept, because it is a development build or was put there by hand. Delete it \
                       yourself if you do not need it.";

/// One way to have Toolcrab, and what the uninstall says and does.
struct Case {
    os: Os,
    install: Install,
    cli: &'static str,
    /// The path in the line, its text in the preview and in the report; `None`: no line.
    line: Option<(&'static str, &'static str, &'static str)>,
    taken: Option<(&'static str, &'static str)>,
}

fn mac_app(in_place: bool) -> Install {
    Install::MacApp(MacApp {
        bundle: APP.into(),
        in_place,
    })
}

fn cases() -> Vec<Case> {
    let case = |os, install, cli, line, taken| Case {
        os,
        install,
        cli,
        line,
        taken,
    };
    let trashed = (
        APP,
        "would be removed, it would be in the Trash. If a step before it fails, it would be kept",
        "removed, it is in the Trash",
    );
    let deleted = (
        IMAGE,
        "would be removed. If a step before it fails, it would be kept",
        "removed",
    );
    let kept = |path, text| Some((path, text, text));
    let mut cases = vec![
        case(
            Os::Linux,
            Install::AppImage(IMAGE.into()),
            IMAGE,
            Some(deleted),
            Some(("delete", IMAGE)),
        ),
        case(Os::Linux, Install::Deb, DEB, kept(DEB, BY_APT), None),
        case(Os::Windows, Install::WindowsInstaller, EXE, None, None),
        case(
            Os::Mac,
            Install::Unmanaged,
            IN_BUILT_APP,
            kept(BUILT_APP, BY_USER),
            None,
        ),
    ];
    for in_place in [true, false] {
        let taken = Some(("trash", APP));
        cases.push(case(
            Os::Mac,
            mac_app(in_place),
            IN_APP,
            Some(trashed),
            taken,
        ));
    }
    for os in [Os::Mac, Os::Linux, Os::Windows] {
        let line = kept(BUILD, BY_USER);
        cases.push(case(os, Install::Unmanaged, BUILD, line, None));
    }
    cases
}

/// The computer of a copy at `cli`, with the program there.
fn at(install: &Install, cli: &str) -> (FakeSystem, Computer) {
    let system = unix_home().path(APP).path(BUILT_APP).program(cli);
    let appimage = match install {
        Install::AppImage(path) => Some(path.clone()),
        _ => None,
    };
    let outside = Computer {
        install: install.clone(),
        appimage,
        reset: || PermissionsReset::Done,
        ..Computer::new(Some(None), || EntryRemoval::NothingThere)
    };
    (system, outside)
}

fn real<'a>(os: Os, system: &'a FakeSystem, outside: &'a Computer, cli: &'a str) -> Real<'a> {
    Real {
        os,
        system,
        detections: &[],
        cli: Path::new(cli),
        saved: Path::new("/data/saved.json"),
        outside,
    }
}

/// The lines of the program in `text`.
fn lines(text: Vec<u8>) -> Vec<String> {
    let text = String::from_utf8(text).unwrap();
    let of_program = text.lines().filter(|line| line.starts_with("Program "));
    of_program.map(Into::into).collect()
}

fn previewed(scope: Scope, real: &Real) -> Vec<String> {
    let mut out = Vec::new();
    dry_run(scope, real, &mut out);
    lines(out)
}

/// The exit code, the last line on stdout, and the lines of the program on stdout and on stderr.
fn uninstalled(scope: Scope, real: &mut Real) -> (i32, String, Vec<String>, Vec<String>) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let exit = remove(scope, real, &mut out, &mut err);
    let last = String::from_utf8_lossy(&out).lines().last().map(Into::into);
    (exit, last.unwrap_or_default(), lines(out), lines(err))
}

/// How each path was asked to go, in that order.
type Taken = Vec<(&'static str, PathBuf)>;

fn taken(outside: &Computer) -> Taken {
    outside.taken.take()
}

#[test]
fn each_install_is_removed_or_told_who_removes_it_and_the_preview_says_the_same() {
    for case in cases() {
        let name = format!("{:?}, {:?}, {}", case.os, case.install, case.cli);
        let (system, outside) = at(&case.install, case.cli);
        let mut real = real(case.os, &system, &outside, case.cli);
        let line = |text: &str, path: &str| vec![format!("Program {path}: {text}")];
        let (before, after) = match case.line {
            Some((path, before, after)) => (line(before, path), line(after, path)),
            None => (vec![], vec![]),
        };
        assert_eq!(previewed(Scope::Everything, &real), before, "{name}");
        assert_eq!(taken(&outside), [], "{name}: a preview changes nothing");
        let (exit, last, out, err) = uninstalled(Scope::Everything, &mut real);
        assert_eq!((exit, &out), (EXIT_OK, &after), "{name}");
        if let [line] = &after[..] {
            assert_eq!(&last, line, "{name}: the last line of the report");
        }
        let to_read = if case.taken.is_none() { after } else { vec![] };
        assert_eq!(err, to_read, "{name}");
        let expected: Vec<_> = case
            .taken
            .map(|(how, path)| (how, path.into()))
            .into_iter()
            .collect();
        assert_eq!(taken(&outside), expected, "{name}");

        for (scope, expected) in [(Scope::Everything, expected), (Scope::Integrations, vec![])] {
            assert_eq!(run_as_told(&name, &system, scope, &mut real), [], "{name}");
            assert_eq!(taken(&outside), expected, "{name}, {scope:?}");
        }
        assert_eq!(previewed(Scope::Integrations, &real), [""; 0], "{name}");
        let (_, _, out, err) = uninstalled(Scope::Integrations, &mut real);
        assert_eq!((out, err), (vec![], vec![]), "{name}");
    }
}

#[test]
fn the_target_is_the_bundle_or_the_appimage_that_the_program_is_in() {
    let (_, in_image) = at(&Install::AppImage(IMAGE.into()), IMAGE);
    let (_, outside) = at(&Install::Unmanaged, BUILD);
    let of = |os, outside, cli: &str| target(os, outside, Path::new(cli));
    assert_eq!(of(Os::Mac, &outside, IN_APP), Some(APP.into()));
    let beta = "/home/me/Applications/Toolcrab Beta.app";
    let in_beta = format!("{beta}/Contents/MacOS/toolcrab");
    assert_eq!(of(Os::Mac, &outside, &in_beta), Some(beta.into()));
    for cli in [
        BUILD,
        "toolcrab",
        "/Applications/toolcrab",
        "/Applications/Toolcrab.app/toolcrab",
        "/Applications/Toolcrab.app/Contents/Resources/toolcrab",
        "/Applications/.toolcrab-old-Toolcrab/Contents/MacOS/toolcrab",
    ] {
        assert_eq!(of(Os::Mac, &outside, cli), None, "{cli}");
    }
    assert_eq!(of(Os::Linux, &in_image, IMAGE), Some(IMAGE.into()));
    assert_eq!(of(Os::Linux, &outside, IMAGE), None, "started without it");
    assert_eq!(of(Os::Linux, &outside, DEB), None);
    assert_eq!(of(Os::Windows, &in_image, IN_APP), None);
}

#[test]
fn a_program_without_a_target_is_named_and_kept_whatever_its_kind_says() {
    for (os, install, cli) in [
        (Os::Mac, mac_app(true), "/links/toolcrab"),
        (
            Os::Linux,
            Install::AppImage(IMAGE.into()),
            "/tmp/.mount_T/usr/bin/toolcrab",
        ),
    ] {
        let (system, outside) = at(&install, cli);
        let outside = Computer {
            appimage: None,
            ..outside
        };
        let expected = Program {
            path: cli.into(),
            end: End::Keep(Keep::Unmanaged),
        };
        let seen = program(os, &system, &outside, Path::new(cli));
        assert_eq!(seen, Some(expected), "{cli}");
        let mut real = real(os, &system, &outside, cli);
        assert_eq!(run_as_told(cli, &system, Scope::Everything, &mut real), []);
        assert_eq!(taken(&outside), [], "{cli}");
    }
}

#[test]
fn the_program_goes_after_everything_else_that_is_removed() {
    let hidden = "/Applications/.toolcrab-old-Toolcrab";
    let staged = ".toolcrab-update-Toolcrab-1.1.0-macos-arm64";
    let (system, outside) = at(&mac_app(true), IN_APP);
    let system = system.path(hidden);
    let outside = Computer {
        beside: Ok(vec![OsString::from(staged)]),
        ..outside
    };
    let mut real = real(Os::Mac, &system, &outside, IN_APP);
    let works = planned(Scope::Everything, &real).steps;
    assert_eq!(works.last().map(|step| step.work), Some(Work::Program));
    let (exit, last, _, _) = uninstalled(Scope::Everything, &mut real);
    let expected = [
        ("trash", hidden.into()),
        ("delete", Path::new(APP).with_file_name(staged)),
        ("trash", APP.into()),
    ];
    assert_eq!((exit, taken(&outside).as_slice()), (EXIT_OK, &expected[..]));
    assert_eq!(last, format!("Program {APP}: removed, it is in the Trash"));
}

#[test]
fn a_program_that_cannot_be_removed_is_a_failure_that_names_it_and_what_to_do() {
    for (os, install, cli, path, why, tried) in [
        (
            Os::Mac,
            mac_app(false),
            IN_APP,
            APP,
            "no Trash. Run this again, or move it to the Trash yourself.",
            "trash",
        ),
        (
            Os::Linux,
            Install::AppImage(IMAGE.into()),
            IMAGE,
            IMAGE,
            "in use. Run this again, or delete it yourself.",
            "delete",
        ),
    ] {
        let (system, outside) = at(&install, cli);
        let outside = Computer {
            files_stay: true,
            ..outside
        };
        let mut real = real(os, &system, &outside, cli);
        let (exit, last, out, err) = uninstalled(Scope::Everything, &mut real);
        let line = format!("Program {path}: not removed: {why}");
        assert_eq!((exit, &last), (EXIT_COMMAND_ERROR, &line));
        assert_eq!((out, err), (vec![line.clone()], vec![line]));
        assert_eq!(taken(&outside), [(tried, path.into())], "no second way");
    }
}

#[test]
fn a_program_that_is_gone_is_nothing_there() {
    for (os, install, cli, path) in [
        (Os::Mac, mac_app(true), IN_APP, APP),
        (Os::Linux, Install::AppImage(IMAGE.into()), IMAGE, IMAGE),
    ] {
        let (before, outside) = at(&install, cli);
        let gone = unix_home();
        let mut after = real(os, &gone, &outside, cli);
        let line = vec![format!("Program {path}: nothing there")];
        assert_eq!(previewed(Scope::Everything, &after), line);
        assert_eq!(run_as_told(path, &gone, Scope::Everything, &mut after), []);
        let plan = planned(Scope::Everything, &real(os, &before, &outside, cli));
        let results = results_of(&plan, &mut after);
        let expected = (Item::Program(path.into()), Outcome::NothingThere);
        assert_eq!(results.last(), Some(&expected), "gone after the plan");
        assert_eq!(taken(&outside), []);
    }
}

#[test]
fn an_app_that_stays_keeps_the_program_of_every_kind() {
    for case in cases() {
        let (system, outside) = at(&case.install, case.cli);
        let outside = Computer {
            app_stays: true,
            ..outside
        };
        let mut real = real(case.os, &system, &outside, case.cli);
        let (exit, _, out, err) = uninstalled(Scope::Everything, &mut real);
        let text = "not removed: Toolcrab is still running";
        let line = case
            .line
            .map(|(path, ..)| format!("Program {path}: {text}"));
        let line: Vec<_> = line.into_iter().collect();
        assert_eq!((exit, &out, &err), (EXIT_COMMAND_ERROR, &line, &line));
        assert_eq!(taken(&outside), []);
    }
}

const STEP_FAILED: &str = "kept, because a step above failed. Fix that, then run `toolcrab \
                           uninstall` again.";

/// A run in which the step `work` tells only `item` with `outcome`, the other steps nothing, and the
/// program is that of `real`.
struct Earlier<'a> {
    work: Work,
    item: Item,
    outcome: Outcome,
    real: Real<'a>,
}

impl Earlier<'_> {
    fn met(&self, work: Work) -> Vec<(Item, Outcome)> {
        let one = (self.item.clone(), self.outcome.clone());
        (work == self.work).then_some(one).into_iter().collect()
    }
}

impl Actions for Earlier<'_> {
    fn agent(&mut self, id: AgentId) -> Vec<(Item, Outcome)> {
        self.met(Work::Agent(id))
    }

    fn backups(&mut self) -> Vec<(Item, Outcome)> {
        self.met(Work::Backups)
    }

    fn quit(&mut self) -> Vec<(Item, Outcome)> {
        self.met(Work::Quit)
    }

    fn volumes(&mut self) -> Vec<(Item, Outcome)> {
        self.met(Work::Volumes)
    }

    fn os_entry(&mut self, entry: OsEntry) -> Vec<(Item, Outcome)> {
        self.met(Work::OsEntry(entry))
    }

    fn permissions(&mut self) -> Vec<(Item, Outcome)> {
        self.met(Work::Permissions)
    }

    fn leftovers(&mut self) -> Vec<(Item, Outcome)> {
        self.met(Work::Leftovers)
    }

    fn downloads(&mut self) -> Vec<(Item, Outcome)> {
        self.met(Work::Downloads)
    }

    fn own_files(&mut self) -> Vec<(Item, Outcome)> {
        self.met(Work::OwnFiles)
    }

    fn program(&mut self, earlier_failure: bool) -> Vec<(Item, Outcome)> {
        self.real.program(earlier_failure)
    }
}

/// A plan with every kind of step.
fn every_step() -> Plan {
    let mut plan = full_plan();
    let last = plan.steps.len() - 1;
    let entries = [OsEntry::Watcher, OsEntry::Login, OsEntry::Menu].map(Work::OsEntry);
    for work in entries.into_iter().chain([Work::Downloads, Work::OwnFiles]) {
        let step = Step {
            work,
            items: Vec::new(),
        };
        plan.steps.insert(last, step);
    }
    plan
}

/// What a run says of the program of `case` after `item` of the step `work` ended with `outcome`: the
/// exit code, the lines of the program on stdout and on stderr, and what was taken.
fn after(
    case: &Case,
    (work, item, outcome): (Work, Item, Outcome),
) -> (i32, Vec<String>, Vec<String>, Taken) {
    let (system, outside) = at(&case.install, case.cli);
    let mut run = Earlier {
        work,
        item,
        outcome,
        real: real(case.os, &system, &outside, case.cli),
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let exit = reported(&every_step(), &mut run, &mut out, &mut err);
    (exit, lines(out), lines(err), taken(&outside))
}

#[test]
fn a_failure_of_any_earlier_step_keeps_the_program_of_every_kind() {
    let unread = || FileError::NotUtf8("/s".into());
    let codex = AgentId::Codex;
    let claude = AgentId::ClaudeCode;
    let backup = || Item::Backup("/b".into());
    let by_hand = Outcome::Failed {
        why: None,
        by_hand: "Do it.".into(),
        cause: None,
    };
    let failures = [
        (Work::Agent(claude), Item::Bridge(claude), failure()),
        (Work::Agent(codex), Item::Entry(codex), failure()),
        (Work::Agent(codex), Item::Entry(codex), by_hand),
        (Work::Backups, Item::Temp("/t".into()), failure()),
        (Work::Backups, backup(), failure()),
        (Work::Backups, backup(), Outcome::Kept(Keep::StillHeld)),
        (
            Work::Backups,
            backup(),
            Outcome::Kept(Keep::Unchecked(unread())),
        ),
        (Work::Quit, Item::Helpers, failure()),
        (Work::Volumes, Item::Volumes, failure()),
        (
            Work::OsEntry(OsEntry::Watcher),
            Item::OsEntry(OsEntry::Watcher),
            failure(),
        ),
        (
            Work::OsEntry(OsEntry::Login),
            Item::OsEntry(OsEntry::Login),
            failure(),
        ),
        (
            Work::OsEntry(OsEntry::Menu),
            Item::OsEntry(OsEntry::Menu),
            failure(),
        ),
        (Work::Permissions, Item::Permissions, failure()),
        (Work::Leftovers, Item::Leftover("/l".into()), failure()),
    ];
    for case in cases() {
        let line = case
            .line
            .map(|(path, ..)| format!("Program {path}: {STEP_FAILED}"));
        let line: Vec<_> = line.into_iter().collect();
        for failed in &failures {
            let told = after(&case, failed.clone());
            let expected = (EXIT_COMMAND_ERROR, line.clone(), line.clone(), vec![]);
            assert_eq!(told, expected, "{:?}, {failed:?}", case.install);
        }
    }
}

#[test]
fn what_an_earlier_step_keeps_by_design_does_not_keep_the_program() {
    let claude = AgentId::ClaudeCode;
    let login = || (Work::OsEntry(OsEntry::Login), Item::OsEntry(OsEntry::Login));
    let lost = Note::LineLost {
        why: FileError::NotUtf8("/s".into()),
        kept: "/s".into(),
        settings: "/c".into(),
    };
    let kept = |(work, item), keep, exit| ((work, item, Outcome::Kept(keep)), exit);
    let ends = [
        kept(
            (Work::Agent(claude), Item::Entry(claude)),
            Keep::OtherCopy,
            EXIT_OK,
        ),
        kept(
            (Work::Backups, Item::Backup("/b".into())),
            Keep::LineLost,
            EXIT_OK,
        ),
        kept(
            (
                Work::OsEntry(OsEntry::Watcher),
                Item::OsEntry(OsEntry::Watcher),
            ),
            Keep::Entry(KeptFor::OtherProgram("/o".into())),
            EXIT_OK,
        ),
        kept(
            login(),
            Keep::Entry(KeptFor::OtherProgram("/o".into())),
            EXIT_OK,
        ),
        kept(
            login(),
            Keep::Entry(KeptFor::NotUnderstood),
            EXIT_COMMAND_ERROR,
        ),
        kept(
            (Work::Volumes, Item::Volumes),
            Keep::NotReached(vec!["a".into()]),
            EXIT_OK,
        ),
        kept(
            (Work::Permissions, Item::Permissions),
            Keep::Shared("/o.app".into()),
            EXIT_OK,
        ),
        kept(
            (Work::Leftovers, Item::Leftover("/l".into())),
            Keep::MaybeOnlyCopy,
            EXIT_COMMAND_ERROR,
        ),
        kept(
            (Work::Downloads, Item::Downloads(None)),
            Keep::Link,
            EXIT_OK,
        ),
        kept(
            (Work::OwnFiles, Item::OwnFiles("/d".into())),
            Keep::PersonsContent,
            EXIT_OK,
        ),
        (
            (
                Work::Agent(claude),
                Item::Bridge(claude),
                Outcome::Removed(vec![lost]),
            ),
            EXIT_OK,
        ),
        ((Work::Quit, Item::App, Outcome::NothingThere), EXIT_OK),
    ];
    for case in cases() {
        let line = case
            .line
            .map(|(path, _, text)| format!("Program {path}: {text}"));
        let expected: Vec<_> = case
            .taken
            .map(|(how, path)| (how, path.into()))
            .into_iter()
            .collect();
        for (end, code) in &ends {
            let (exit, out, _, taken) = after(&case, end.clone());
            let name = format!("{:?}, {end:?}", case.install);
            assert_eq!((exit, out), (*code, Vec::from_iter(line.clone())), "{name}");
            assert_eq!(taken, expected, "{name}");
        }
    }
}

#[test]
fn a_second_run_after_the_failure_is_fixed_removes_the_program() {
    let broken: [fn(&mut Computer); 3] = [
        |computer| computer.reset = || PermissionsReset::Failed(anyhow::anyhow!("no")),
        |computer| computer.removal = || EntryRemoval::Failed(anyhow::anyhow!("no")),
        |computer| computer.beside = Err(std::io::ErrorKind::PermissionDenied),
    ];
    for (at_case, fail) in broken.into_iter().enumerate() {
        let (system, mut outside) = at(&mac_app(true), IN_APP);
        fail(&mut outside);
        let mut first = real(Os::Mac, &system, &outside, IN_APP);
        let line = format!("Program {APP}: {STEP_FAILED}");
        let (exit, last, out, err) = uninstalled(Scope::Everything, &mut first);
        assert_eq!((exit, &last), (EXIT_COMMAND_ERROR, &line), "{at_case}");
        assert_eq!((out, err), (vec![line.clone()], vec![line]), "{at_case}");
        assert_eq!(taken(&outside), [], "{at_case}");

        let (_, fixed) = at(&mac_app(true), IN_APP);
        let mut second = real(Os::Mac, &system, &fixed, IN_APP);
        let (exit, ..) = uninstalled(Scope::Everything, &mut second);
        assert_eq!(exit, EXIT_OK, "{at_case}");
        assert_eq!(taken(&fixed), [("trash", APP.into())], "{at_case}");
    }
}

#[test]
fn a_program_that_is_gone_is_not_called_kept_after_a_failure() {
    let (_, outside) = at(&mac_app(true), IN_APP);
    let gone = unix_home();
    let mut real = real(Os::Mac, &gone, &outside, IN_APP);
    let nothing = (Item::Program(APP.into()), Outcome::NothingThere);
    assert_eq!(real.program(true), [nothing]);
}

#[test]
fn a_build_that_runs_here_never_removes_the_app_it_is_pointed_at() {
    let dir = toolcrab_core::testing::TempDir::new("uninstall-program");
    let app = dir.join("Toolcrab.app");
    let cli = app.join("Contents/MacOS/toolcrab");
    std::fs::create_dir_all(cli.parent().unwrap()).unwrap();
    std::fs::write(&cli, "x").unwrap();
    let here = Here {
        endpoint: toolcrab_ipc::Endpoint::UnixPath(dir.join("t.sock")),
    };
    let mut real = Real {
        os: Os::Mac,
        system: &RealSystem,
        detections: &[],
        cli: &cli,
        saved: &dir.join("saved.json"),
        outside: &here,
    };
    let kept = Outcome::Kept(Keep::Unmanaged);
    assert_eq!(real.program(false), [(Item::Program(app), kept)]);
    assert!(cli.exists());
}
