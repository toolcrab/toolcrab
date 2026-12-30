use std::path::{Path, PathBuf};

use toolcrab_platform::{EntryProgram, KeptFor};

use super::copies::Permissions;
use super::data::{Folder, OwnData};
use super::entry_tests::Computer;
use super::facts::{AgentFacts, BackupFact, EntrySeen, Facts, Left, Running, Seen};
use super::leftovers::{Fate, Leftover};
use super::plan::{Expect, Work, plan, plan_after_removal};
use super::plan_tests::{Fake, failure, results_of};
use super::program::{End, Program};
use super::quit::Outside;
use super::*;
use crate::agents::backups::LeftTemp;
use crate::agents::config_file::desktop_entry;
use crate::agents::tests::{CLI, FakeSystem, unix_home};
use crate::agents::{AGENTS, AgentId, detect, status_bridge};

/// A computer on which every step of an uninstall has something to do.
fn everything() -> Facts {
    let agents = AGENTS.iter().map(|known| {
        let bridged = known.id == AgentId::ClaudeCode;
        let back = (Item::Bridge(known.id), Note::LineBack);
        AgentFacts {
            id: known.id,
            bridge: bridged.then_some(Seen::Ours),
            entry: Seen::Ours,
            notes: bridged.then_some(back).into_iter().collect(),
        }
    });
    Facts {
        agents: agents.collect(),
        temps: vec![LeftTemp::File("/t".into())],
        backups: vec![
            BackupFact {
                path: "/b".into(),
                left: Left::Nothing,
            },
            BackupFact {
                path: "/kept".into(),
                left: Left::LineLost,
            },
        ],
        running: Running {
            app: Seen::Ours,
            helpers: Seen::Ours,
        },
        volumes: Some(Seen::Unsure),
        entries: vec![
            (OsEntry::Watcher, EntrySeen::Ours),
            (OsEntry::Login, EntrySeen::Ours),
            (OsEntry::Menu, EntrySeen::Ours),
        ],
        permissions: Some(Permissions::Ours),
        leftovers: Some(vec![Leftover {
            path: "/l".into(),
            fate: Fate::Trash,
        }]),
        own_data: Some(OwnData {
            own: vec![Folder {
                path: "/d".into(),
                is_link: false,
                bytes: None,
            }],
            downloads: vec![Folder {
                path: "/d/models".into(),
                is_link: false,
                bytes: Some(1),
            }],
        }),
        program: Some(Program {
            path: "/p".into(),
            end: End::Trash,
        }),
    }
}

fn works(plan: &Plan) -> Vec<Work> {
    plan.steps.iter().map(|step| step.work).collect()
}

#[test]
fn after_a_removal_the_plan_has_every_agent_the_start_at_login_the_downloads_and_nothing_else() {
    let facts = everything();
    let plan = plan_after_removal(&facts);
    let mut wanted: Vec<Work> = AGENTS.iter().map(|known| Work::Agent(known.id)).collect();
    wanted.extend([Work::OsEntry(OsEntry::Login), Work::Downloads]);
    assert_eq!(works(&plan), wanted);

    let items: Vec<_> = plan.steps.iter().flat_map(|step| &step.items).collect();
    let mut expected = Vec::new();
    for known in &AGENTS {
        if known.id == AgentId::ClaudeCode {
            expected.push((Item::Bridge(known.id), Expect::Remove));
        }
        expected.push((Item::Entry(known.id), Expect::Remove));
    }
    expected.push((Item::OsEntry(OsEntry::Login), Expect::Remove));
    let models = facts.own_data.unwrap().downloads.remove(0);
    expected.push((Item::Downloads(Some(models)), Expect::Remove));
    assert_eq!(items, expected.iter().collect::<Vec<_>>());
    assert_eq!(plan.kept, []);
    assert_eq!(
        plan.notes,
        [(Item::Bridge(AgentId::ClaudeCode), Note::LineBack)]
    );
}

#[test]
fn its_steps_are_those_of_the_whole_uninstall_in_the_same_order() {
    let facts = everything();
    let whole = plan(&facts, Scope::Everything);
    let shared = |work: &Work| {
        matches!(
            work,
            Work::Agent(_) | Work::OsEntry(OsEntry::Login) | Work::Downloads
        )
    };
    let of_whole = whole.steps.into_iter().filter(|step| shared(&step.work));
    let of_whole: Vec<_> = of_whole.collect();
    assert_eq!(plan_after_removal(&facts).steps, of_whole);
}

#[test]
fn a_start_at_login_that_stays_is_named_with_its_reason_and_looked_at_again() {
    let of = |seen| {
        plan_after_removal(&Facts {
            entries: vec![
                (OsEntry::Watcher, EntrySeen::Kept(KeptFor::NotUnderstood)),
                (OsEntry::Login, seen),
                (OsEntry::Menu, EntrySeen::Kept(KeptFor::NotUnderstood)),
            ],
            ..Facts::default()
        })
    };
    let login = Item::OsEntry(OsEntry::Login);
    for (seen, expect) in [
        (EntrySeen::Ours, Expect::Remove),
        (EntrySeen::Nothing, Expect::NothingThere),
        (EntrySeen::Unsure, Expect::Unsure),
    ] {
        let plan = of(seen);
        assert_eq!(plan.steps[0].items, [(login.clone(), expect)]);
        assert_eq!(plan.kept, []);
    }
    let kept = of(EntrySeen::Kept(KeptFor::OtherProgram("/o".into())));
    assert_eq!(works(&kept), [Work::OsEntry(OsEntry::Login)]);
    assert_eq!(kept.steps[0].items, []);
    let reason = Keep::Entry(KeptFor::OtherProgram("/o".into()));
    assert_eq!(kept.kept, [(login, reason)]);
}

#[test]
fn each_step_that_fails_stops_no_other() {
    let plan = plan_after_removal(&everything());
    for failed in 0..plan.steps.len() {
        let mut fake = Fake::new(Some(failed), Outcome::Removed(Vec::new()));
        let results = results_of(&plan, &mut fake);
        assert_eq!(results.len(), plan.steps.len(), "step {failed} failed");
        for (at, ((item, outcome), step)) in results.iter().zip(&plan.steps).enumerate() {
            match step.work {
                Work::Downloads => assert_eq!(item, &Item::Downloads(None), "of the fake"),
                _ => assert_eq!(item, &step.items.last().unwrap().0),
            }
            assert_eq!(*outcome == failure(), at == failed, "{item}");
        }
        assert_eq!(fake.earlier_failure, None, "the program has no step");
    }
}

const SAVED: &str = "/data/claude-status-line.json";
const CLAUDE_JSON: &str = "/home/me/.claude.json";

/// A computer whose login entry starts `login`, with a watcher of this copy.
fn starting(login: Option<PathBuf>) -> Computer {
    let mut computer = Computer::new(Some(login.map(EntryProgram::Path)), || unreachable!());
    let watched = Some(Some(EntryProgram::Path(computer.program().unwrap())));
    computer.watcher = Some((watched, || unreachable!()));
    computer
}

/// The answer for this computer. Panics when a program was run or searched for in the login shell; the
/// fake does not tell a look at the shell's variables.
fn to_clean(system: &FakeSystem, computer: &Computer) -> bool {
    let detections = [];
    let real = Real {
        os: Os::Linux,
        system,
        detections: &detections,
        cli: Path::new(CLI),
        saved: Path::new(SAVED),
        outside: computer,
    };
    let answer = anything_to_clean(&real);
    assert_eq!(system.runs.borrow().len(), 0);
    assert_eq!(system.version_runs.borrow().len(), 0);
    assert_eq!(system.shell_calls.borrow().len(), 0);
    answer
}

fn claude_entry(program: &str) -> String {
    format!("{{\"mcpServers\": {{\"toolcrab\": {{\"command\": \"{program}\"}}}}}}")
}

#[test]
fn with_nothing_but_the_watcher_there_is_nothing_to_clean() {
    let mut computer = starting(None);
    let seen = facts::os_entries(Os::Linux, &computer);
    assert_eq!(seen[0], (OsEntry::Watcher, EntrySeen::Ours));
    assert!(!to_clean(&unix_home(), &computer), "the watcher alone");
    computer.watcher = Some((None, || unreachable!()));
    assert!(!to_clean(&unix_home(), &computer), "one that is not read");
    computer.watcher = Some((Some(None), || unreachable!()));
    assert!(!to_clean(&unix_home(), &computer), "no watcher");
}

#[test]
fn the_start_at_login_alone_is_something_to_clean_unless_it_is_another_copys() {
    let own = starting(None).program().unwrap();
    assert!(to_clean(&unix_home(), &starting(Some(own))));
    let other = std::env::current_exe().unwrap();
    assert!(!to_clean(&unix_home(), &starting(Some(other))));
    let mut unread = starting(None);
    unread.starts = None;
    assert!(to_clean(&unix_home(), &unread));
}

#[test]
fn the_downloads_alone_are_something_to_clean_unless_empty_or_behind_a_link() {
    for (is_link, bytes, wanted) in [
        (false, Some(1), true),
        (false, None, true),
        (false, Some(0), false),
        (true, None, false),
    ] {
        let mut computer = starting(None);
        let mut data = everything().own_data.unwrap();
        data.downloads[0].is_link = is_link;
        data.downloads[0].bytes = bytes;
        computer.own_data = Some(data);
        let name = format!("link: {is_link}, {bytes:?}");
        assert_eq!(to_clean(&unix_home(), &computer), wanted, "{name}");
    }
}

#[test]
fn one_agent_alone_is_something_to_clean() {
    let opencode = format!("{{\"mcp\": {{\"toolcrab\": {{\"command\": [\"{CLI}\", \"mcp\"]}}}}}}");
    for (path, text) in [
        (CLAUDE_JSON, claude_entry(CLI)),
        (
            "/home/me/.config/Claude/claude_desktop_config.json",
            desktop_entry(CLI),
        ),
        (
            "/home/me/.codex/config.toml",
            format!("[mcp_servers.toolcrab]\ncommand = \"{CLI}\"\n"),
        ),
        ("/home/me/.config/opencode/opencode.json", opencode),
        (
            "/home/me/.hermes/config.yaml",
            format!("mcp_servers:\n  toolcrab:\n    command: {CLI}\n"),
        ),
    ] {
        let system = unix_home().file(path, &text);
        assert!(to_clean(&system, &starting(None)), "{path}");
    }
}

#[test]
fn the_bridge_alone_is_something_to_clean() {
    let system = unix_home().path("/home/me/.claude");
    status_bridge::install(Os::Linux, &system, CLI, Path::new(SAVED)).unwrap();
    assert!(to_clean(&system, &starting(None)));
}

#[test]
fn what_another_copy_added_is_nothing_to_clean() {
    const OTHER: &str = "/other/toolcrab";
    let system = unix_home()
        .program(OTHER)
        .path("/home/me/.claude")
        .file(CLAUDE_JSON, &claude_entry(OTHER));
    status_bridge::install(Os::Linux, &system, OTHER, Path::new(SAVED)).unwrap();
    let other = std::env::current_exe().unwrap();
    assert!(!to_clean(&system, &starting(Some(other))));
}

#[test]
fn a_config_that_cannot_be_read_is_something_to_clean() {
    let mut system = unix_home().file(CLAUDE_JSON, "{}");
    assert!(!to_clean(&system, &starting(None)), "readable and empty");
    system.unreadable.insert(CLAUDE_JSON.into());
    assert!(to_clean(&system, &starting(None)));
}

#[test]
fn a_program_that_only_the_login_shell_knows_is_not_searched_for() {
    let mut system = unix_home().env("SHELL", "/bin/zsh").program("/bin/zsh");
    system.shell_output = Some(String::new());
    assert!(!to_clean(&system, &starting(None)));
    detect::detect(Os::Linux, &system);
    assert_eq!(system.shell_calls.borrow().len(), 1, "a detection asks it");
}

#[test]
fn a_config_folder_that_only_the_login_shell_knows_is_looked_in() {
    let system = unix_home()
        .shell_var("CLAUDE_CONFIG_DIR", "/moved")
        .file("/moved/.claude.json", &claude_entry(CLI));
    assert!(to_clean(&system, &starting(None)));
}
