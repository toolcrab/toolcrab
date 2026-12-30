use std::path::{Path, PathBuf};

use toolcrab_platform::{APP_ID, EntryProgram, EntryRemoval, PermissionsReset};
use toolcrab_update::install::Install;

use super::copies::{Permissions, permissions};
use super::entry_tests::Computer;
use super::plan::{Expect, Item, Keep, OsEntry, Work};
use super::plan_tests::{claude_entry, codex_entry, results_of, run_as_told, settings};
use super::run::Outcome;
use super::*;
use crate::agents::Os;
use crate::agents::tests::{CLI, FakeSystem, unix_home};

const APP: &str = "/Applications/Tool Crab.app";
const SECOND: &str = "/home/me/Applications/Toolcrab.app";
const ELSEWHERE: &str = "/home/me/Downloads/Toolcrab.app";
const DEV: &str = "org.example.dev";

fn program(app: &str) -> String {
    format!("{app}/Contents/MacOS/toolcrab")
}

/// A Mac with this copy of the app.
fn mac() -> FakeSystem {
    with_app(unix_home(), APP)
}

fn with_app(system: FakeSystem, app: &str) -> FakeSystem {
    system.path(app).program(program(app))
}

/// A computer without a login entry, on which nothing of Toolcrab runs.
fn computer() -> Computer {
    Computer::new(Some(None), || EntryRemoval::NothingThere)
}

fn starts_at_login(app: &str) -> Computer {
    let entry = EntryProgram::Path(program(app).into());
    Computer::new(Some(Some(entry)), || EntryRemoval::NothingThere)
}

fn runs(path: impl Into<PathBuf>) -> Computer {
    Computer {
        running: vec![path.into()],
        ..computer()
    }
}

fn seen(system: &FakeSystem, outside: &Computer) -> Option<Permissions> {
    permissions(Os::Mac, system, outside, Path::new(CLI))
}

fn shared(app: &str) -> Option<Permissions> {
    Some(Permissions::Shared(app.into()))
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

/// The line of the permissions in `text`; none or one.
fn line(text: Vec<u8>) -> Option<String> {
    let text = String::from_utf8(text).unwrap();
    let mut lines = text
        .lines()
        .filter_map(|line| line.strip_prefix("macOS permissions: "));
    let line = lines.next().map(Into::into);
    assert_eq!(lines.next(), None, "{text}");
    line
}

/// The exit code of a whole uninstall on a Mac, and what it says of the permissions on stdout and on
/// stderr.
fn uninstalled(system: &FakeSystem, outside: &Computer) -> (i32, Option<String>, Option<String>) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut real = real(Os::Mac, system, outside, CLI);
    let exit = remove(Scope::Everything, &mut real, &mut out, &mut err);
    (exit, line(out), line(err))
}

fn previewed(scope: Scope, os: Os, system: &FakeSystem, outside: &Computer) -> Option<String> {
    let mut out = Vec::new();
    dry_run(scope, &real(os, system, outside, CLI), &mut out);
    line(out)
}

#[test]
fn another_copy_is_found_in_each_place_that_can_name_one() {
    let elsewhere = || with_app(mac(), ELSEWHERE);
    let other = program(ELSEWHERE);
    let helper = format!("{ELSEWHERE}/Contents/MacOS/toolcrab-tts");
    let servers = format!("{{\"mcpServers\": {}}}", claude_entry(&other));
    let status = "/home/me/.claude/settings.json";
    let cases = [
        ("installed", with_app(mac(), SECOND), computer(), SECOND),
        (
            "renamed",
            with_app(mac(), "/Applications/Toolcrab 2.app"),
            computer(),
            "/Applications/Toolcrab 2.app",
        ),
        ("running", elsewhere(), runs(&other), ELSEWHERE),
        ("its helper", elsewhere(), runs(helper), ELSEWHERE),
        (
            "at login",
            elsewhere(),
            starts_at_login(ELSEWHERE),
            ELSEWHERE,
        ),
        (
            "Claude Code",
            elsewhere().file("/home/me/.claude.json", &servers),
            computer(),
            ELSEWHERE,
        ),
        (
            "Codex",
            elsewhere().file("/home/me/.codex/config.toml", &codex_entry(&other)),
            computer(),
            ELSEWHERE,
        ),
        (
            "status line",
            elsewhere().file(status, &settings(Some(&other), None)),
            computer(),
            ELSEWHERE,
        ),
        (
            "hook, beside our status line",
            elsewhere().file(status, &settings(Some(CLI), Some(&other))),
            computer(),
            ELSEWHERE,
        ),
    ];
    for (name, system, outside, app) in cases {
        assert_eq!(seen(&system, &outside), shared(app), "{name}");
        for os in [Os::Linux, Os::Windows] {
            let none = permissions(os, &system, &outside, Path::new(CLI));
            assert_eq!(none, None, "{name}");
        }
        let gone = mac();
        *gone.files.borrow_mut() = system.files.borrow().clone();
        assert_eq!(
            seen(&gone, &outside),
            Some(Permissions::Ours),
            "{name}: gone"
        );
    }
    assert_eq!(
        seen(&elsewhere(), &computer()),
        Some(Permissions::Ours),
        "a copy that nothing names is not found"
    );
}

#[test]
fn what_is_not_another_copy_of_the_app_does_not_count() {
    let build = "/home/me/target/debug/toolcrab";
    let other_app = "/Applications/Other.app/Contents/MacOS/other";
    let cases = [
        ("nothing else", mac(), computer()),
        ("this copy runs", mac(), runs(CLI)),
        ("this copy at login", mac(), starts_at_login(APP)),
        (
            "a build outside a bundle",
            mac().program(build),
            runs(build),
        ),
        (
            "another app",
            mac().path("/Applications/Other.app").program(other_app),
            runs(other_app),
        ),
        (
            "a folder without the program",
            mac().path(SECOND),
            computer(),
        ),
        (
            "an update's hidden bundle",
            with_app(mac(), "/Applications/.toolcrab-old-Toolcrab"),
            computer(),
        ),
        (
            "a login entry that cannot be read",
            mac(),
            Computer::new(None, || EntryRemoval::NothingThere),
        ),
        (
            "configs that cannot be read",
            mac()
                .file("/home/me/.claude.json", "{")
                .file("/home/me/.claude/settings.json", "{")
                .file("/home/me/.codex/config.toml", "["),
            computer(),
        ),
    ];
    for (name, system, outside) in cases {
        assert_eq!(seen(&system, &outside), Some(Permissions::Ours), "{name}");
    }
    let system = mac().program(build);
    for cli in [build, "toolcrab", "/usr/local/bin/toolcrab"] {
        let none = permissions(Os::Mac, &system, &computer(), Path::new(cli));
        assert_eq!(none, None, "{cli}");
    }
}

#[test]
fn only_a_bundle_known_to_have_another_id_is_passed_over() {
    let system = with_app(with_app(mac(), "/Applications/A.app"), SECOND);
    let with_ids = |ids: &[(&str, &'static str)]| Computer {
        ids: ids.iter().map(|(app, id)| (app.into(), *id)).collect(),
        ..computer()
    };
    let first = "/Applications/A.app";
    for (ids, expected) in [
        (vec![], shared(first)),
        (vec![(first, APP_ID)], shared(first)),
        (vec![(first, DEV)], shared(SECOND)),
        (vec![(first, DEV), (SECOND, APP_ID)], shared(SECOND)),
        (vec![(first, DEV), (SECOND, DEV)], Some(Permissions::Ours)),
    ] {
        assert_eq!(seen(&system, &with_ids(&ids)), expected, "{ids:?}");
    }
}

#[cfg(unix)]
#[test]
fn this_copy_through_a_link_is_not_another_one() {
    let dir = toolcrab_core::testing::TempDir::new("uninstall-copies");
    let (app, link) = (dir.join("real/Toolcrab.app"), dir.join("link"));
    std::fs::create_dir_all(&app).unwrap();
    std::os::unix::fs::symlink(dir.join("real"), &link).unwrap();
    let inside = |app: &Path| app.join("Contents/MacOS/toolcrab");
    let linked = inside(&link.join("Toolcrab.app"));
    let system = unix_home().program(inside(&app)).program(&linked);
    let seen = permissions(Os::Mac, &system, &runs(linked), &inside(&app));
    assert_eq!(seen, Some(Permissions::Ours));
}

#[test]
fn the_step_is_there_only_for_a_whole_uninstall_of_a_mac_app() {
    let build = "/home/me/target/release/toolcrab";
    let image = "/home/me/Toolcrab.AppImage";
    for (kind, cli, is_app) in [
        ("app", CLI, true),
        ("app elsewhere", &program("/home/me/Desktop/T.app"), true),
        ("build", build, false),
        ("AppImage", image, false),
        ("package", "/usr/bin/toolcrab", false),
    ] {
        for other in [false, true] {
            for scope in [Scope::Integrations, Scope::Everything] {
                for os in [Os::Mac, Os::Linux, Os::Windows] {
                    let name = format!("{kind}, other copy {other}, {scope:?}, {os:?}");
                    let mut system = unix_home().program(cli);
                    if other {
                        system = with_app(system, SECOND);
                    }
                    let outside = computer();
                    let plan = planned(scope, &real(os, &system, &outside, cli));
                    let expected = is_app && scope == Scope::Everything && os == Os::Mac;
                    let steps = plan.steps.iter();
                    let steps: Vec<_> = steps
                        .filter(|step| step.work == Work::Permissions)
                        .map(|step| step.items.clone())
                        .collect();
                    let reset = vec![(Item::Permissions, Expect::Remove)];
                    let items = if other { vec![] } else { reset };
                    assert_eq!(steps, Vec::from_iter(expected.then_some(items)), "{name}");
                    let keep = (Item::Permissions, Keep::Shared(SECOND.into()));
                    let kept = Vec::from_iter((expected && other).then_some(keep));
                    assert_eq!(plan.kept, kept, "{name}");
                }
            }
        }
    }
}

#[test]
fn the_permissions_go_after_the_login_entry_then_the_leftovers_and_the_program_last() {
    let system = mac();
    let outside = Computer {
        install: Install::Unmanaged,
        ..computer()
    };
    let plan = planned(Scope::Everything, &real(Os::Mac, &system, &outside, CLI));
    let works: Vec<Work> = plan.steps.iter().map(|step| step.work).collect();
    assert_eq!(
        works,
        [
            Work::Backups,
            Work::Quit,
            Work::OsEntry(OsEntry::Watcher),
            Work::OsEntry(OsEntry::Login),
            Work::Permissions,
            Work::Leftovers,
            Work::Downloads,
            Work::OwnFiles,
            Work::Program
        ]
    );
}

#[test]
fn the_run_does_with_the_permissions_what_the_preview_told() {
    let claude = format!("{{\"mcpServers\": {}}}", claude_entry(&program(ELSEWHERE)));
    for (name, system, resets) in [
        ("alone", mac(), 1),
        ("another copy", with_app(mac(), SECOND), 0),
        (
            "a copy that an agent names",
            with_app(mac(), ELSEWHERE).file("/home/me/.claude.json", &claude),
            0,
        ),
    ] {
        let outside = Computer {
            reset: || PermissionsReset::Done,
            ..computer()
        };
        for scope in [Scope::Integrations, Scope::Everything] {
            outside.resets.set(0);
            let mut real = real(Os::Mac, &system, &outside, CLI);
            let open = run_as_told(name, &system, scope, &mut real);
            assert_eq!(open, [], "{name}");
            let expected = if scope == Scope::Everything {
                resets
            } else {
                0
            };
            assert_eq!(outside.resets.get(), expected, "{name}, {scope:?}");
        }
    }
}

#[test]
fn each_end_of_the_reset_has_its_line_and_its_exit_code() {
    let system = mac();
    let done = "reset, so a new install asks for them again";
    let failed = "not reset. tccutil: no: 70. Open System Settings -> Privacy & Security and take \
                  Toolcrab out of the lists there.";
    type Reset = fn() -> PermissionsReset;
    let cases: [(Reset, i32, Option<&str>); 3] = [
        (|| PermissionsReset::Done, EXIT_OK, Some(done)),
        (|| PermissionsReset::Unsupported, EXIT_OK, None),
        (
            || PermissionsReset::Failed(anyhow::anyhow!("70").context("tccutil: no")),
            EXIT_COMMAND_ERROR,
            Some(failed),
        ),
    ];
    for (reset, code, text) in cases {
        let outside = Computer {
            reset,
            ..computer()
        };
        assert_eq!(
            previewed(Scope::Everything, Os::Mac, &system, &outside).as_deref(),
            Some("would be reset, so a new install would ask for them again")
        );
        assert_eq!(outside.resets.get(), 0, "a preview changes nothing");
        let (exit, out, err) = uninstalled(&system, &outside);
        assert_eq!((exit, out.as_deref()), (code, text));
        assert_eq!(err, out.filter(|_| code != EXIT_OK));
        assert_eq!(outside.resets.get(), 1);
    }
}

#[test]
fn permissions_that_another_copy_has_too_are_kept_in_the_same_words() {
    let system = with_app(mac(), SECOND);
    let outside = computer();
    let text = format!("kept, another copy of Toolcrab has the same ones: {SECOND}");
    let told = previewed(Scope::Everything, Os::Mac, &system, &outside);
    assert_eq!(told.as_ref(), Some(&text));
    assert_eq!(uninstalled(&system, &outside), (EXIT_OK, Some(text), None));
    for (scope, os) in [
        (Scope::Integrations, Os::Mac),
        (Scope::Everything, Os::Linux),
        (Scope::Everything, Os::Windows),
    ] {
        assert_eq!(previewed(scope, os, &system, &outside), None, "{os:?}");
    }
}

#[test]
fn an_app_that_stays_keeps_the_permissions_and_the_report_says_so() {
    for system in [mac(), with_app(mac(), SECOND)] {
        let outside = Computer {
            app_stays: true,
            ..computer()
        };
        let text = Some("not reset: Toolcrab is still running".to_string());
        let expected = (EXIT_COMMAND_ERROR, text.clone(), text);
        assert_eq!(uninstalled(&system, &outside), expected);
        assert_eq!(outside.resets.get(), 0);
    }
}

#[test]
fn a_copy_that_appears_after_the_plan_keeps_the_permissions() {
    let (before, after, outside) = (mac(), with_app(mac(), SECOND), computer());
    let plan = planned(Scope::Everything, &real(Os::Mac, &before, &outside, CLI));
    let results = results_of(&plan, &mut real(Os::Mac, &after, &outside, CLI));
    let kept = Outcome::Kept(Keep::Shared(SECOND.into()));
    assert_eq!(results.last(), Some(&(Item::Permissions, kept)));
}
