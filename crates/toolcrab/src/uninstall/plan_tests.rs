use std::path::{Path, PathBuf};

use super::copies::Permissions;
use super::facts::{AgentFacts, BackupFact, Facts, Left, Seen, look};
use super::leftovers::{Fate, Leftover};
use super::plan::{Expect, Item, Keep, Note, OsEntry, Plan, Work, plan};
use super::program::{End, Program};
use super::quit_tests::Untouched;
use super::run::{Actions, Outcome, run};
use super::*;
use crate::agents::backups::{self, LeftTemp};
use crate::agents::config_file::{FileError, desktop_entry};
use crate::agents::connect::Owner;
use crate::agents::detect::{Detection, Found, Source};
use crate::agents::tests::{CLI, FakeSystem, under, unix_home, windows_home};
use crate::agents::{AGENTS, AgentId, Os, Ran, status_bridge};

const SETTINGS: &str = "/home/me/.claude/settings.json";
const CLAUDE_JSON: &str = "/home/me/.claude.json";
const DESKTOP: &str = "/home/me/.config/Claude/claude_desktop_config.json";
const CODEX: &str = "/home/me/.codex/config.toml";
/// A Codex config with an entry that names no program.
const CODEX_UNTOLD: &str = "[mcp_servers.toolcrab]\nurl = \"x\"\n";
const HERMES: &str = "/home/me/.hermes/config.yaml";
const OPENCODE_JSON: &str = "/home/me/.config/opencode/opencode.json";
const OPENCODE_JSONC: &str = "/home/me/.config/opencode/opencode.jsonc";
const SAVED: &str = "/data/claude-status-line.json";
const OTHER: &str = "/other/toolcrab";

fn agent(id: AgentId, bridge: Option<Seen>, entry: Seen) -> AgentFacts {
    AgentFacts {
        id,
        bridge,
        entry,
        notes: Vec::new(),
    }
}

fn backup(left: Left) -> BackupFact {
    let path = PathBuf::from("/b");
    BackupFact { path, left }
}

fn missing(id: AgentId) -> Detection {
    Detection {
        id,
        installed: false,
        program: None,
        config: None,
        chatgpt_app: false,
    }
}

fn with_cli(id: AgentId) -> Detection {
    let program = Some(Found {
        path: "/bin/agent".into(),
        source: Source::Path,
    });
    Detection {
        installed: true,
        program,
        ..missing(id)
    }
}

fn found(system: &FakeSystem, detections: &[Detection]) -> Facts {
    found_on(Os::Linux, system, detections)
}

fn found_on(os: Os, system: &FakeSystem, detections: &[Detection]) -> Facts {
    look(os, system, detections, Path::new(CLI), Path::new(SAVED))
}

fn previewed(system: &FakeSystem, detections: &[Detection], out: &mut Vec<u8>) -> i32 {
    let real = Real {
        os: Os::Linux,
        system,
        detections,
        cli: Path::new(CLI),
        saved: Path::new(SAVED),
        outside: &Untouched,
    };
    dry_run(Scope::Integrations, &real, out)
}

#[test]
fn the_plan_has_every_agent_then_the_backups_and_names_what_stays() {
    use AgentId::{ClaudeCode, ClaudeDesktop, Codex};
    use Expect::{ByHand, NothingThere, Remove, Unsure};
    let bridge = Item::Bridge(ClaudeCode);
    let entry = Item::Entry;
    let file = Item::Backup("/b".into());
    let other = |item: &Item| (item.clone(), Keep::OtherCopy);
    type Case = (Facts, Vec<(Work, Vec<(Item, Expect)>)>, Vec<(Item, Keep)>);
    let cases: Vec<Case> = vec![
        (Facts::default(), vec![(Work::Backups, vec![])], vec![]),
        (
            Facts {
                agents: vec![agent(ClaudeCode, Some(Seen::Ours), Seen::Ours)],
                backups: vec![],
                ..Facts::default()
            },
            vec![
                (
                    Work::Agent(ClaudeCode),
                    vec![(bridge.clone(), Remove), (entry(ClaudeCode), Remove)],
                ),
                (Work::Backups, vec![]),
            ],
            vec![],
        ),
        (
            Facts {
                agents: vec![
                    agent(ClaudeCode, Some(Seen::Nothing), Seen::Unsure),
                    agent(ClaudeDesktop, None, Seen::Ours),
                    agent(Codex, None, Seen::Nothing),
                    agent(AgentId::Hermes, None, Seen::ByHand),
                ],
                backups: vec![backup(Left::Nothing), backup(Left::LineLost)],
                ..Facts::default()
            },
            vec![
                (
                    Work::Agent(ClaudeCode),
                    vec![(bridge.clone(), NothingThere), (entry(ClaudeCode), Unsure)],
                ),
                (
                    Work::Agent(ClaudeDesktop),
                    vec![(entry(ClaudeDesktop), Remove)],
                ),
                (Work::Agent(Codex), vec![(entry(Codex), NothingThere)]),
                (
                    Work::Agent(AgentId::Hermes),
                    vec![(entry(AgentId::Hermes), ByHand)],
                ),
                (Work::Backups, vec![(file.clone(), Remove)]),
            ],
            vec![(file.clone(), Keep::LineLost)],
        ),
        (
            Facts {
                agents: vec![
                    agent(ClaudeCode, Some(Seen::OtherCopy), Seen::Ours),
                    agent(Codex, None, Seen::OtherCopy),
                ],
                backups: vec![backup(Left::OtherCopy), backup(Left::Unsure)],
                ..Facts::default()
            },
            vec![
                (Work::Agent(ClaudeCode), vec![(entry(ClaudeCode), Remove)]),
                (Work::Agent(Codex), vec![]),
                (Work::Backups, vec![(file.clone(), Unsure)]),
            ],
            vec![other(&bridge), other(&entry(Codex)), other(&file)],
        ),
    ];
    for (facts, steps, kept) in cases {
        let plan = plan(&facts, Scope::Integrations);
        let got: Vec<_> = plan
            .steps
            .into_iter()
            .map(|step| (step.work, step.items))
            .collect();
        assert_eq!(got, steps, "{facts:?}");
        assert_eq!(plan.kept, kept, "{facts:?}");
    }
}

#[test]
fn the_plan_gives_each_item_its_own_notes_in_their_order() {
    use AgentId::{ClaudeCode, OpenCode};
    let (bridge, entry) = (Item::Bridge(ClaudeCode), Item::Entry(ClaudeCode));
    let claude = AgentFacts {
        notes: vec![
            (bridge.clone(), Note::LineBack),
            (bridge.clone(), Note::OtherCopyStays),
        ],
        ..agent(ClaudeCode, Some(Seen::Ours), Seen::Ours)
    };
    let opencode = AgentFacts {
        notes: vec![(Item::Entry(OpenCode), Note::OtherCopyStays)],
        ..agent(OpenCode, None, Seen::Ours)
    };
    let facts = Facts {
        agents: vec![claude, opencode],
        ..Facts::default()
    };
    let plan = plan(&facts, Scope::Everything);
    for (item, notes) in [
        (bridge, vec![Note::LineBack, Note::OtherCopyStays]),
        (entry, vec![]),
        (Item::Entry(OpenCode), vec![Note::OtherCopyStays]),
        (Item::App, vec![]),
    ] {
        assert_eq!(plan.notes_of(&item), notes, "{item}");
    }
}

/// Records its calls; the call at `fails` gives a failure, the one at `ends` never returns, and every
/// other one `gives`.
pub(super) struct Fake {
    calls: Vec<Work>,
    fails: Option<usize>,
    pub ends: Option<usize>,
    gives: Outcome,
    /// What the step of the program was told, once it ran.
    pub earlier_failure: Option<bool>,
}

impl Fake {
    pub fn new(fails: Option<usize>, gives: Outcome) -> Self {
        let calls = Vec::new();
        Fake {
            calls,
            fails,
            ends: None,
            gives,
            earlier_failure: None,
        }
    }

    fn act(&mut self, work: Work, item: Item) -> Vec<(Item, Outcome)> {
        assert_ne!(self.ends, Some(self.calls.len()), "the process ends here");
        let outcome = if self.fails == Some(self.calls.len()) {
            failure()
        } else {
            self.gives.clone()
        };
        self.calls.push(work);
        vec![(item, outcome)]
    }
}

impl Actions for Fake {
    fn agent(&mut self, id: AgentId) -> Vec<(Item, Outcome)> {
        self.act(Work::Agent(id), Item::Entry(id))
    }

    fn backups(&mut self) -> Vec<(Item, Outcome)> {
        self.act(Work::Backups, Item::Backup("/b".into()))
    }

    fn quit(&mut self) -> Vec<(Item, Outcome)> {
        self.act(Work::Quit, Item::App)
    }

    fn volumes(&mut self) -> Vec<(Item, Outcome)> {
        self.act(Work::Volumes, Item::Volumes)
    }

    fn os_entry(&mut self, entry: OsEntry) -> Vec<(Item, Outcome)> {
        self.act(Work::OsEntry(entry), Item::OsEntry(entry))
    }

    fn permissions(&mut self) -> Vec<(Item, Outcome)> {
        self.act(Work::Permissions, Item::Permissions)
    }

    fn leftovers(&mut self) -> Vec<(Item, Outcome)> {
        self.act(Work::Leftovers, Item::Leftover("/l".into()))
    }

    fn downloads(&mut self) -> Vec<(Item, Outcome)> {
        self.act(Work::Downloads, Item::Downloads(None))
    }

    fn own_files(&mut self) -> Vec<(Item, Outcome)> {
        self.act(Work::OwnFiles, Item::OwnFiles("/d".into()))
    }

    fn program(&mut self, earlier_failure: bool) -> Vec<(Item, Outcome)> {
        self.earlier_failure = Some(earlier_failure);
        self.act(Work::Program, Item::Program("/p".into()))
    }
}

pub(super) fn failure() -> Outcome {
    Outcome::Failed {
        why: Some("Boom.".into()),
        by_hand: "Do it.".into(),
        cause: None,
    }
}

/// A plan with a step for every agent, and one of every other kind but [`Work::OsEntry`].
pub(super) fn full_plan() -> Plan {
    let agents = AGENTS
        .iter()
        .map(|known| agent(known.id, None, Seen::Ours))
        .collect();
    let backups = vec![backup(Left::Nothing)];
    let facts = Facts {
        agents,
        backups,
        volumes: Some(Seen::Unsure),
        permissions: Some(Permissions::Ours),
        leftovers: Some(vec![Leftover {
            path: "/l".into(),
            fate: Fate::Delete,
        }]),
        program: Some(Program {
            path: "/p".into(),
            end: End::Delete,
        }),
        ..Facts::default()
    };
    plan(&facts, Scope::Everything)
}

/// What a run of `plan` tells, in that order.
pub(super) fn results_of(plan: &Plan, actions: &mut dyn Actions) -> Vec<(Item, Outcome)> {
    let mut results = Vec::new();
    run(plan, actions, &mut |item, outcome| {
        results.push((item, outcome));
    });
    results
}

/// The exit code of a run with these `results`, and what goes to stdout and to stderr.
pub(super) fn written(results: &[(Item, Outcome)]) -> (i32, String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut report = Report::new(&mut out);
    for (item, outcome) in results {
        report.tell(item, outcome);
    }
    let exit = report.end(&mut err);
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (exit, text(out), text(err))
}

#[test]
fn a_step_that_fails_stops_no_other_and_the_exit_code_tells_it() {
    let plan = full_plan();
    let works: Vec<Work> = plan.steps.iter().map(|step| step.work).collect();
    assert_eq!(works.len(), AGENTS.len() + 6);
    assert_eq!(works.last(), Some(&Work::Program));
    for failed in 0..works.len() {
        let mut fake = Fake::new(Some(failed), Outcome::Removed(Vec::new()));
        let results = results_of(&plan, &mut fake);
        let stops = works[failed] == Work::Quit;
        let ran = if stops { failed + 1 } else { works.len() };
        assert_eq!(fake.calls, works[..ran], "step {failed} failed");
        let told = (!stops).then_some(works[failed] != Work::Program);
        assert_eq!(fake.earlier_failure, told, "step {failed} failed");
        for (at, ((item, outcome), step)) in results.iter().zip(&plan.steps).enumerate() {
            assert_eq!(item, &step.items[0].0);
            assert_eq!(*outcome == failure(), at == failed, "{item}");
            assert_eq!(
                *outcome == Outcome::Kept(Keep::AppRuns),
                at >= ran,
                "{item}"
            );
        }
        let (exit, out, err) = written(&results);
        assert_eq!(exit, EXIT_COMMAND_ERROR);
        assert_eq!(out.lines().count(), works.len());
        assert_eq!(err.lines().count(), 1 + works.len() - ran, "{err}");
        assert_eq!(out.lines().nth(failed), err.lines().next());
    }
}

#[test]
fn nothing_there_anywhere_is_a_success() {
    let mut fake = Fake::new(None, Outcome::NothingThere);
    let (exit, out, err) = written(&results_of(&full_plan(), &mut fake));
    assert_eq!((exit, err.as_str()), (EXIT_OK, ""));
    let lines: Vec<&str> = out.lines().collect();
    let (others, last) = lines.split_at(lines.len() - 5);
    assert!(others.iter().all(|line| line.ends_with(": nothing there")));
    assert_eq!(
        last,
        [
            "Toolcrab: not running",
            "Volumes of other apps: nothing to give back",
            "macOS permissions: nothing to reset",
            "Update leftover /l: nothing there",
            "Program /p: nothing there"
        ]
    );
    assert_eq!(written(&[]), (EXIT_OK, String::new(), String::new()));
}

#[test]
fn every_outcome_has_its_words_and_its_weight() {
    let bridge = Item::Bridge(AgentId::ClaudeCode);
    let entry = Item::Entry(AgentId::Codex);
    let file = Item::Backup("/b".into());
    let failed = |why: Option<&str>| Outcome::Failed {
        why: why.map(Into::into),
        by_hand: "Do it.".into(),
        cause: None,
    };
    let lost = Note::LineLost {
        why: FileError::NotUtf8("/s".into()),
        kept: "/s".into(),
        settings: "/c".into(),
    };
    let ok = |item: &Item, outcome, text: &str| {
        let (exit, out, err) = written(&[(item.clone(), outcome)]);
        assert_eq!(
            (exit, out, err),
            (EXIT_OK, format!("{text}\n"), String::new())
        );
    };
    ok(
        &bridge,
        Outcome::Removed(vec![Note::LineBack, Note::OtherCopyStays]),
        "Claude Code status line and hooks: removed, your earlier status line is back; what another \
         copy of Toolcrab added is kept",
    );
    ok(
        &bridge,
        Outcome::Removed(vec![Note::OtherCopyStays]),
        "Claude Code status line and hooks: removed; what another copy of Toolcrab added is kept",
    );
    ok(
        &bridge,
        Outcome::Kept(Keep::OtherCopy),
        "Claude Code status line and hooks: kept, they run another copy of Toolcrab",
    );
    ok(
        &entry,
        Outcome::Kept(Keep::OtherCopy),
        "Codex MCP server: kept, it runs another copy of Toolcrab",
    );
    ok(
        &file,
        Outcome::Kept(Keep::OtherCopy),
        "Backup /b: kept, the file it was made of still has another copy of Toolcrab in it",
    );
    for (item, outcome, exit, start, end) in [
        (
            &bridge,
            failed(Some("Boom.")),
            1,
            "failed: Boom. Do it.",
            "",
        ),
        (&entry, failed(Some("Boom.")), 1, "failed: Boom. Do it.", ""),
        (&entry, failed(None), 1, "not removed. Do it.", ""),
        (
            &file,
            failed(Some("Boom.")),
            1,
            "not removed: Boom. Do it.",
            "",
        ),
        (
            &bridge,
            Outcome::Removed(vec![lost]),
            0,
            "removed. Your earlier status line could not be read, so Claude Code has none now. ",
            " What was kept is still in /s. To set your line again, open /c",
        ),
        (
            &file,
            Outcome::Kept(Keep::StillHeld),
            1,
            "kept, because Toolcrab is still in the file it was made of. ",
            "a copy of the program's settings.",
        ),
        (
            &file,
            Outcome::Kept(Keep::Unchecked(FileError::NotUtf8("/s".into()))),
            1,
            "kept, because the file it was made of could not be checked. ",
            "a copy of the program's settings.",
        ),
        (
            &file,
            Outcome::Kept(Keep::LineLost),
            0,
            "kept, because your earlier status line could not be read. ",
            "Delete it when you no longer need it.",
        ),
    ] {
        let (code, out, err) = written(&[(item.clone(), outcome)]);
        assert_eq!(code, exit, "{out}");
        assert_eq!(out, err, "the user has to see it");
        assert!(out.starts_with(&format!("{item}: {start}")), "{out}");
        assert!(out.ends_with(&format!("{end}\n")), "{out}");
    }
}

fn bridge_of(cli: &str) -> String {
    let system = unix_home().path("/home/me/.claude");
    status_bridge::install(Os::Linux, &system, cli, Path::new(SAVED)).unwrap();
    system.text(Path::new(SETTINGS)).unwrap()
}

#[test]
fn the_status_line_and_hooks_are_told_as_far_as_they_can_be() {
    let claude = [missing(AgentId::ClaudeCode)];
    let copied = format!(
        "{{\"hooks\": {{\"Elsewhere\": [{{\"hooks\": [{{\"command\": \"'{CLI}' claude-hook\"}}]}}]}}}}"
    );
    for (text, seen) in [
        (None, Seen::Nothing),
        (Some(String::new()), Seen::Nothing),
        (
            Some("{\"statusLine\": {\"command\": \"line.sh\"}}".into()),
            Seen::Nothing,
        ),
        (Some(bridge_of(CLI)), Seen::Ours),
        (Some(bridge_of(OTHER)), Seen::OtherCopy),
        (Some(bridge_of("/old/toolcrab")), Seen::Ours),
        (Some(copied), Seen::Ours),
        (Some("{".into()), Seen::Unsure),
    ] {
        let mut system = unix_home().program(OTHER);
        if let Some(text) = &text {
            system = system.file(SETTINGS, text);
        }
        let facts = found(&system, &claude);
        assert_eq!(facts.agents[0].bridge, Some(seen), "{text:?}");
    }
    let homeless = found(&FakeSystem::default(), &claude);
    let unknown = agent(AgentId::ClaudeCode, Some(Seen::Unsure), Seen::Unsure);
    assert_eq!(homeless.agents, [unknown]);
}

#[test]
fn an_mcp_entry_is_told_by_whose_it_is_and_who_can_remove_it() {
    let claude = |cli: &str| {
        format!(
            "{{\"mcpServers\": {{\"toolcrab\": {{\"command\": \"{cli}\", \"args\": [\"mcp\"]}}}}}}"
        )
    };
    let codex = |cli: &str| format!("[mcp_servers.toolcrab]\ncommand = \"{cli}\"\n");
    use AgentId::{ClaudeCode, ClaudeDesktop, Codex, Hermes};
    for (detection, file, text, seen) in [
        (missing(ClaudeCode), CLAUDE_JSON, claude(CLI), Seen::Ours),
        (
            missing(ClaudeCode),
            CLAUDE_JSON,
            claude(OTHER),
            Seen::OtherCopy,
        ),
        (
            missing(ClaudeCode),
            CLAUDE_JSON,
            claude("/gone"),
            Seen::Ours,
        ),
        (missing(ClaudeCode), CLAUDE_JSON, "{}".into(), Seen::Nothing),
        (
            missing(ClaudeDesktop),
            DESKTOP,
            desktop_entry(CLI),
            Seen::Ours,
        ),
        (missing(ClaudeDesktop), DESKTOP, "{".into(), Seen::Unsure),
        (with_cli(Codex), CODEX, codex(CLI), Seen::Ours),
        (missing(Codex), CODEX, codex(CLI), Seen::Ours),
        (missing(Codex), CODEX, codex("/gone"), Seen::Ours),
        (missing(Codex), CODEX, "[".into(), Seen::Unsure),
        (missing(Codex), CODEX, CODEX_UNTOLD.into(), Seen::ByHand),
        (with_cli(Codex), CODEX, CODEX_UNTOLD.into(), Seen::Unsure),
        (missing(Hermes), HERMES, "toolcrab:\n".into(), Seen::ByHand),
        (missing(Codex), CODEX, codex(OTHER), Seen::OtherCopy),
        (missing(Codex), CODEX, "# toolcrab\n".into(), Seen::Nothing),
        (with_cli(Hermes), HERMES, "toolcrab:\n".into(), Seen::Unsure),
        (with_cli(Hermes), HERMES, "other:\n".into(), Seen::Nothing),
    ] {
        let id = detection.id;
        let system = unix_home().program(OTHER).file(file, &text);
        let facts = found(&system, &[detection]);
        assert_eq!(facts.agents[0].entry, seen, "{id:?}: {text}");
        assert!(system.runs.borrow().is_empty(), "no agent is run");
    }
}

#[test]
fn of_two_config_files_the_one_that_matters_more_counts() {
    let entry =
        |cli: &str| format!("{{\"mcp\": {{\"toolcrab\": {{\"command\": [\"{cli}\", \"mcp\"]}}}}}}");
    for (json, jsonc, seen) in [
        ("{}".to_string(), entry(CLI), Seen::Ours),
        (entry(CLI), entry(OTHER), Seen::Ours),
        ("{}".into(), entry(OTHER), Seen::OtherCopy),
        (entry(CLI), "{".into(), Seen::Unsure),
    ] {
        let system = unix_home()
            .program(OTHER)
            .file(OPENCODE_JSON, &json)
            .file(OPENCODE_JSONC, &jsonc);
        let facts = found(&system, &[missing(AgentId::OpenCode)]);
        assert_eq!(facts.agents[0].entry, seen, "{json} {jsonc}");
    }
}

#[test]
fn the_backups_found_are_the_ones_the_removal_meets() {
    let not_edited = format!("{HERMES}.toolcrab-backup");
    let edited = [
        CLAUDE_JSON,
        CODEX,
        DESKTOP,
        OPENCODE_JSON,
        OPENCODE_JSONC,
        SETTINGS,
    ];
    let mut system = unix_home().file(not_edited, "");
    for file in edited {
        system = system.file(format!("{file}.toolcrab-backup"), "{}");
    }
    let facts = found(&system, &[]);
    let paths: Vec<PathBuf> = facts.backups.iter().map(|one| one.path.clone()).collect();
    let owner = Owner::This(Path::new(CLI));
    let cleared: Vec<PathBuf> = backups::clear(Os::Linux, &system, Path::new(SAVED), owner)
        .into_iter()
        .map(|one| one.path)
        .collect();
    assert_eq!(cleared.len(), edited.len());
    assert_eq!(paths, cleared);
    assert_eq!(found(&system, &[]).backups, []);
}

#[test]
fn what_a_crash_left_beside_the_config_files_goes_as_the_preview_told() {
    let ends = [
        ".12-0.toolcrab-tmp",
        ".toolcrab-backup.tmp",
        ".toolcrab-backup.toolcrab-tmp",
        ".toolcrab-tmp",
    ];
    let foreign = [
        format!("{CODEX}.tmp"),
        format!("{CODEX}.12-0.tmp"),
        format!("{DESKTOP}.tmp"),
        format!("{HERMES}.toolcrab-tmp"),
        "/home/me/.codex/auth.json.toolcrab-tmp".into(),
    ];
    let mut system = connected();
    let mut expected = Vec::new();
    for file in [
        CLAUDE_JSON,
        CODEX,
        DESKTOP,
        OPENCODE_JSON,
        OPENCODE_JSONC,
        SETTINGS,
    ] {
        for end in ends {
            let path = format!("{file}{end}");
            expected.push(PathBuf::from(&path));
            system = system.file(path, "{");
        }
    }
    for file in &foreign {
        system = system.file(file, "x");
    }
    let mut told: Vec<PathBuf> = found(&system, &three())
        .temps
        .into_iter()
        .map(|temp| match temp {
            LeftTemp::File(path) => path,
            LeftTemp::Unlisted(..) => panic!("{temp:?}"),
        })
        .collect();
    told.sort();
    expected.sort();
    assert_eq!(told, expected);
    let mut out = Vec::new();
    previewed(&system, &three(), &mut out);
    let out = String::from_utf8(out).unwrap();
    let line = format!("Unfinished copy {CODEX}.12-0.toolcrab-tmp: would be removed\n");
    assert!(out.contains(&line), "{out}");

    assert_eq!(as_told("crash", &system, &three()), []);
    for path in &expected {
        assert_eq!(system.text(path), None, "{}", path.display());
    }
    for path in &foreign {
        assert_eq!(system.text(Path::new(path)).as_deref(), Some("x"), "{path}");
    }
    assert_eq!(found(&system, &three()).temps, []);
}

#[test]
fn a_folder_that_cannot_be_searched_is_told_once_and_left_to_the_user() {
    let mut system = unix_home().file(CODEX, "");
    system
        .unlisted
        .insert(Path::new(CODEX).parent().unwrap().into());
    system
        .unlisted
        .insert(Path::new(OPENCODE_JSON).parent().unwrap().into());
    let folders = ["/home/me/.codex", "/home/me/.config/opencode"];
    let items = folders.map(|folder| Item::Temp(folder.into()));
    let facts = found(&system, &[]);
    let steps = plan(&facts, Scope::Integrations).steps;
    let unsure = items.clone().map(|item| (item, Expect::Unsure));
    assert_eq!(steps[0].items, unsure);
    assert_eq!(as_told("unlisted", &system, &[]), items);
}

/// Claude Code and Claude Desktop connected to this copy, Codex to another, with old backups.
fn connected() -> FakeSystem {
    unix_home()
        .program(OTHER)
        .file(SETTINGS, &bridge_of(CLI))
        .file(DESKTOP, &desktop_entry(CLI))
        .file(format!("{DESKTOP}.toolcrab-backup"), "{}")
        .file(
            CODEX,
            &format!("[mcp_servers.toolcrab]\ncommand = \"{OTHER}\"\n"),
        )
}

fn three() -> [Detection; 3] {
    [AgentId::ClaudeCode, AgentId::ClaudeDesktop, AgentId::Codex].map(missing)
}

/// The text of the path `parts` under the home of [`unix_home`], with the separators of this host.
fn shown(parts: &[&str]) -> String {
    under("/home/me", parts).display().to_string()
}

#[test]
fn a_dry_run_tells_the_plan_and_changes_nothing() {
    let system = connected();
    let files = system.files.borrow().clone();
    let mut out = Vec::new();
    let exit = previewed(&system, &three(), &mut out);
    assert_eq!(exit, EXIT_OK);
    let desktop = shown(&[".config", "Claude", "claude_desktop_config.json"]);
    assert_eq!(
        String::from_utf8(out).unwrap(),
        format!(
            "Dry run, nothing is changed.\n\
             Claude Code status line and hooks: would be removed\n\
             Claude Code MCP server: nothing there\n\
             Claude Desktop MCP server: would be removed\n\
             Backup {desktop}.toolcrab-backup: would be removed once nothing of Toolcrab is left in \
             the file it was made of\n\
             Codex MCP server: kept, it runs another copy of Toolcrab\n"
        )
    );
    assert_eq!(*system.files.borrow(), files);
    assert!(system.runs.borrow().is_empty());

    let broken = unix_home().file(DESKTOP, "{");
    let mut out = Vec::new();
    let desktop = [missing(AgentId::ClaudeDesktop)];
    let exit = previewed(&broken, &desktop, &mut out);
    assert_eq!(exit, EXIT_OK, "also when the removal would fail");
    let out = String::from_utf8(out).unwrap();
    assert!(
        out.contains("Claude Desktop MCP server: would be checked"),
        "{out}"
    );
}

#[test]
fn the_same_plan_twice_changes_nothing_the_second_time() {
    let system = connected();
    let detections = three();
    let plan = plan(&found(&system, &detections), Scope::Integrations);
    let mut actions = Real {
        os: Os::Linux,
        system: &system,
        detections: &detections,
        cli: Path::new(CLI),
        saved: Path::new(SAVED),
        outside: &Untouched,
    };
    let first = results_of(&plan, &mut actions);
    let removed = |results: &[(Item, Outcome)]| {
        let gone = |(_, outcome): &&(Item, Outcome)| matches!(outcome, Outcome::Removed(_));
        results.iter().filter(gone).count()
    };
    assert_eq!(
        removed(&first),
        4,
        "the backup of the settings is new: {first:?}"
    );
    let files = system.files.borrow().clone();
    let second = results_of(&plan, &mut actions);
    assert_eq!(removed(&second), 0, "{second:?}");
    assert_eq!(written(&second).0, EXIT_OK);
    assert_eq!(*system.files.borrow(), files);
}

fn said(code: i32, stdout: &str) -> Result<Ran, String> {
    Ok(Ran {
        code: Some(code),
        stdout: stdout.into(),
        stderr: String::new(),
    })
}

fn as_told(name: &str, system: &FakeSystem, detections: &[Detection]) -> Vec<Item> {
    as_told_on(Os::Linux, name, system, detections)
}

/// Runs the plan of the preview on the same `system` and compares every item, its notes included.
/// The items that the preview left open.
fn as_told_on(os: Os, name: &str, system: &FakeSystem, detections: &[Detection]) -> Vec<Item> {
    let mut real = Real {
        os,
        system,
        detections,
        cli: Path::new(CLI),
        saved: Path::new(SAVED),
        outside: &Untouched,
    };
    run_as_told(name, system, Scope::Integrations, &mut real)
}

/// [`as_told_on`] for `real`, which changes `system`, and any `scope`.
pub(super) fn run_as_told(
    name: &str,
    system: &FakeSystem,
    scope: Scope,
    real: &mut Real,
) -> Vec<Item> {
    let files = system.files.borrow().clone();
    let plan = planned(scope, real);
    assert_eq!(*system.files.borrow(), files, "{name}");
    assert!(system.runs.borrow().is_empty(), "{name}: no agent is run");
    let results = results_of(&plan, real);
    assert!(system.replies.borrow().is_empty(), "{name}");
    let outcome = |item: &Item| {
        let mut met = results.iter().filter(|(one, _)| one == item);
        let (_, outcome) = met.next().unwrap_or_else(|| panic!("{name}: {item}"));
        assert_eq!(met.count(), 0, "{name}: {item}");
        outcome
    };
    let mut open = Vec::new();
    for (item, expect) in plan.steps.iter().flat_map(|step| &step.items) {
        let outcome = outcome(item);
        let same = match expect {
            Expect::Remove => *outcome == Outcome::Removed(plan.notes_of(item)),
            Expect::NothingThere => *outcome == Outcome::NothingThere,
            Expect::ByHand => matches!(outcome, Outcome::Failed { .. }),
            Expect::Unsure => {
                open.push(item.clone());
                true
            }
        };
        let notes = plan.notes_of(item);
        assert!(same, "{name}: {item}: {expect:?} {notes:?} but {outcome:?}");
        assert!(notes.is_empty() || *expect == Expect::Remove, "{name}");
    }
    for (item, keep) in &plan.kept {
        assert_eq!(
            outcome(item),
            &Outcome::Kept(keep.clone()),
            "{name}: {item}"
        );
    }
    open
}

#[test]
fn the_run_does_with_the_status_line_what_the_preview_told() {
    let claude = [missing(AgentId::ClaudeCode)];
    let hook = |event: &str, cli: &str| {
        format!("\"{event}\": [{{\"hooks\": [{{\"command\": \"'{cli}' claude-hook\"}}]}}]")
    };
    let hooks = |list: &[String]| format!("{{\"hooks\": {{{}}}}}", list.join(", "));
    let backup = format!("{SETTINGS}.toolcrab-backup");
    for (name, text) in [
        ("this copy", bridge_of(CLI)),
        ("another copy", bridge_of(OTHER)),
        ("an old path", bridge_of("/old/toolcrab")),
        ("a copied hook", hooks(&[hook("Elsewhere", CLI)])),
        (
            "both copies",
            hooks(&[hook("Stop", CLI), hook("Elsewhere", OTHER)]),
        ),
        ("nothing", "{}".into()),
    ] {
        let system = unix_home()
            .program(OTHER)
            .file(SETTINGS, &text)
            .file(&backup, "{}");
        assert_eq!(as_told(name, &system, &claude), [], "{name}");
    }
    let mut read_only = unix_home()
        .file(SETTINGS, &bridge_of(CLI))
        .file(&backup, "{}");
    read_only.read_only.insert(SETTINGS.into());
    let open = [
        Item::Bridge(AgentId::ClaudeCode),
        Item::Backup(backup.into()),
    ];
    assert_eq!(as_told("read-only", &read_only, &claude), open);
}

#[test]
fn a_lost_status_line_keeps_the_backup_in_the_preview_too() {
    let claude = [missing(AgentId::ClaudeCode)];
    let backup = format!("{SETTINGS}.toolcrab-backup");
    let half_written = format!("{backup}.tmp");
    for (settings, keep) in [
        (Some(bridge_of(CLI)), Keep::LineLost),
        (Some("{}".into()), Keep::LineLost),
        (None, Keep::LineLost),
        (Some(bridge_of(OTHER)), Keep::OtherCopy),
    ] {
        let mut system = unix_home()
            .program(OTHER)
            .file(SAVED, "{")
            .file(&backup, "{}")
            .file(&half_written, "{");
        if let Some(text) = &settings {
            system = system.file(SETTINGS, text);
        }
        let kept = plan(&found(&system, &claude), Scope::Integrations).kept;
        let item = Item::Backup(backup.clone().into());
        assert_eq!(kept.last(), Some(&(item, keep)), "{settings:?}");
        assert_eq!(as_told("lost line", &system, &claude), []);
    }
}

pub(super) fn claude_entry(cli: &str) -> String {
    format!("{{\"toolcrab\": {{\"command\": \"{cli}\", \"args\": [\"mcp\"]}}}}")
}

pub(super) fn codex_entry(cli: &str) -> String {
    format!("[mcp_servers.toolcrab]\ncommand = \"{cli}\"\n")
}

#[test]
fn without_a_cli_the_run_does_with_the_file_what_the_preview_told() {
    let servers = |cli: &str| format!("{{\"mcpServers\": {}}}", claude_entry(cli));
    let both = format!(
        "{{\"mcp\": {{\"toolcrab\": {{\"command\": [\"{CLI}\"]}}, \"servers\": {{\"toolcrab\": \
         {{\"command\": [\"{OTHER}\"]}}}}}}}}"
    );
    use AgentId::{ClaudeCode, Codex, Hermes, OpenCode};
    for (id, file, text) in [
        (ClaudeCode, CLAUDE_JSON, servers(CLI)),
        (ClaudeCode, CLAUDE_JSON, servers(OTHER)),
        (ClaudeCode, CLAUDE_JSON, servers("/gone")),
        (OpenCode, OPENCODE_JSON, both),
        (Codex, CODEX, codex_entry(CLI)),
        (Codex, CODEX, codex_entry(OTHER)),
        (Codex, CODEX, codex_entry("/gone")),
        (
            Codex,
            CODEX,
            format!("mcp_servers = {{ toolcrab = {{ command = \"{CLI}\" }} }}"),
        ),
        (Codex, CODEX, String::new()),
        (Hermes, HERMES, "toolcrab:\n".into()),
        (Hermes, HERMES, "other:\n".into()),
    ] {
        let mut system = unix_home().program(OTHER).file(file, &text);
        if id != Hermes {
            system = system.file(format!("{file}.toolcrab-backup"), "{}");
        }
        assert_eq!(as_told(&text, &system, &[missing(id)]), [], "{id:?}");
    }
    let backup = Item::Backup(format!("{CODEX}.toolcrab-backup").into());
    let server = Item::Entry(Codex);
    for (text, open, line) in [
        (codex_entry(CLI), vec![], "would be removed"),
        (
            CODEX_UNTOLD.into(),
            vec![backup.clone()],
            "would not be removed: ",
        ),
        ("[".into(), vec![server, backup], "would be checked: "),
    ] {
        let system = unix_home()
            .file(CODEX, &text)
            .file(format!("{CODEX}.toolcrab-backup"), "");
        let codex = [missing(Codex)];
        let mut out = Vec::new();
        previewed(&system, &codex, &mut out);
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains(&format!("Codex MCP server: {line}")), "{out}");
        assert_eq!(as_told(&text, &system, &codex), open);
    }
}

#[test]
fn of_two_config_files_the_run_names_those_with_the_entry_and_does_what_the_preview_told() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum File {
        Clean,
        Ours,
        /// Our entry, in a file that cannot be changed.
        OursReadOnly,
        Others,
        Broken,
        Unreadable,
    }
    use File::*;
    const CHECKED: &str = "would be checked: what can be removed shows only when it is done";
    const NOTHING: &str = "nothing there";
    let [json, jsonc] =
        ["opencode.json", "opencode.jsonc"].map(|name| shown(&[".config", "opencode", name]));
    let (json, jsonc) = (&*json, &*jsonc);
    let both = format!("{json} and {jsonc}");
    let entry =
        |cli: &str| format!("{{\"mcp\": {{\"toolcrab\": {{\"command\": [\"{cli}\", \"mcp\"]}}}}}}");
    let home = |states: [File; 2]| {
        let mut system = unix_home().program(OTHER);
        for (path, state) in [json, jsonc].into_iter().zip(states) {
            let text = match state {
                Clean | Unreadable => "{}".into(),
                Ours | OursReadOnly => entry(CLI),
                Others => entry(OTHER),
                Broken => "{".into(),
            };
            system = system.file(path, &text);
            match state {
                OursReadOnly => system.read_only.insert(path.into()),
                Unreadable => system.unreadable.insert(path.into()),
                Clean | Ours | Others | Broken => false,
            };
        }
        system
    };
    let opencode = [missing(AgentId::OpenCode)];
    let item = Item::Entry(AgentId::OpenCode);
    let start = format!("{item}: ");
    let line = |out: Vec<u8>| {
        let out = String::from_utf8(out).unwrap();
        let mut lines = out.lines().filter_map(|line| line.strip_prefix(&start));
        let line = lines.next().unwrap_or_else(|| panic!("{start}: {out}"));
        assert_eq!(lines.count(), 0, "{out}");
        line.to_string()
    };
    for (states, preview, named) in [
        ([OursReadOnly, Clean], CHECKED, Ok(json)),
        ([Clean, OursReadOnly], CHECKED, Ok(jsonc)),
        ([OursReadOnly, OursReadOnly], CHECKED, Ok(&*both)),
        ([OursReadOnly, Ours], CHECKED, Ok(json)),
        ([OursReadOnly, Others], CHECKED, Ok(json)),
        ([Others, OursReadOnly], CHECKED, Ok(jsonc)),
        ([Unreadable, Clean], CHECKED, Ok(json)),
        ([Clean, Unreadable], CHECKED, Ok(jsonc)),
        ([Unreadable, OursReadOnly], CHECKED, Ok(&*both)),
        ([Unreadable, Unreadable], CHECKED, Ok(&*both)),
        ([Broken, Others], CHECKED, Ok(json)),
        ([Clean, Clean], NOTHING, Err(NOTHING)),
        ([Ours, Clean], "would be removed", Err("removed")),
        ([Clean, Ours], "would be removed", Err("removed")),
        ([Ours, Ours], "would be removed", Err("removed")),
    ] {
        let name = format!("{states:?}");
        let mut out = Vec::new();
        previewed(&home(states), &opencode, &mut out);
        assert_eq!(line(out), preview, "{name}");
        let open = as_told(&name, &home(states), &opencode);
        assert_eq!(open.contains(&item), preview == CHECKED, "{name}");

        let system = home(states);
        let mut real = Real {
            os: Os::Linux,
            system: &system,
            detections: &opencode,
            cli: Path::new(CLI),
            saved: Path::new(SAVED),
            outside: &Untouched,
        };
        let mut out = Vec::new();
        remove(Scope::Integrations, &mut real, &mut out, &mut Vec::new());
        let told = line(out);
        match named {
            Ok(files) => {
                let by_hand =
                    format!(" To finish by hand, delete the `toolcrab` server in {files}.");
                assert!(told.starts_with("failed: "), "{name}: {told}");
                assert!(told.ends_with(&by_hand), "{name}: {told}");
            }
            Err(text) => assert_eq!(told, text, "{name}"),
        }
    }
}

/// A `.claude.json` with the entry of `user` in the user scope and the one of `local` in the local
/// scope of `folder`.
fn scopes(folder: &str, local: Option<&str>, user: Option<&str>) -> String {
    let servers = |cli: Option<&str>| cli.map_or_else(|| "{}".into(), claude_entry);
    let (local, user) = (servers(local), servers(user));
    format!(
        "{{\"mcpServers\": {user}, \"projects\": {{\"{folder}\": {{\"mcpServers\": {local}}}}}}}"
    )
}

#[test]
fn without_a_cli_the_plan_looks_into_the_local_scope_of_the_home_folder_too() {
    let claude = [missing(AgentId::ClaudeCode)];
    let entry = Item::Entry(AgentId::ClaudeCode);
    let (linux, windows) = (r"/home/me", r"C:\\Users\\me");
    let other = |os| match os {
        Os::Windows => r"C:\\other\\toolcrab.exe",
        Os::Mac | Os::Linux => OTHER,
    };
    #[derive(Clone, Copy, Debug)]
    enum By {
        Us,
        Gone,
        Other,
        Nobody,
    }
    use By::{Gone, Nobody, Other, Us};
    for (os, folder, local, user, seen, left) in [
        (Os::Linux, linux, Us, Nobody, Seen::Ours, Left::Nothing),
        (Os::Linux, linux, Gone, Nobody, Seen::Ours, Left::Nothing),
        (Os::Linux, linux, Us, Us, Seen::Ours, Left::Nothing),
        (Os::Linux, linux, Us, Other, Seen::Ours, Left::OtherCopy),
        (Os::Linux, linux, Other, Us, Seen::Ours, Left::OtherCopy),
        (
            Os::Linux,
            linux,
            Other,
            Nobody,
            Seen::OtherCopy,
            Left::OtherCopy,
        ),
        (
            Os::Linux,
            linux,
            Other,
            Other,
            Seen::OtherCopy,
            Left::OtherCopy,
        ),
        (
            Os::Linux,
            linux,
            Nobody,
            Nobody,
            Seen::Nothing,
            Left::Nothing,
        ),
        (
            Os::Linux,
            "/home/me/code",
            Us,
            Nobody,
            Seen::Nothing,
            Left::Nothing,
        ),
        (Os::Windows, windows, Us, Nobody, Seen::Ours, Left::Nothing),
        (
            Os::Windows,
            "C:/Users/me",
            Us,
            Nobody,
            Seen::Ours,
            Left::Nothing,
        ),
        (
            Os::Windows,
            "C:/Users/me",
            Other,
            Us,
            Seen::Ours,
            Left::OtherCopy,
        ),
        (
            Os::Windows,
            windows,
            Other,
            Nobody,
            Seen::OtherCopy,
            Left::OtherCopy,
        ),
    ] {
        let name = format!("{os:?} {folder}: local {local:?}, user {user:?}");
        let cli = |by| match by {
            Us => Some(CLI),
            Gone => Some("/gone"),
            Other => Some(other(os)),
            Nobody => None,
        };
        let home = match os {
            Os::Windows => windows_home(),
            Os::Mac | Os::Linux => unix_home(),
        };
        let file = AgentId::ClaudeCode.agent().config_file(os, &home).unwrap();
        let backup = PathBuf::from(format!("{}.toolcrab-backup", file.display()));
        let system = home
            .program(other(os).replace(r"\\", r"\"))
            .file(&file, &scopes(folder, cli(local), cli(user)))
            .file(&backup, "{}");
        let facts = found_on(os, &system, &claude);
        assert_eq!(facts.agents[0].entry, seen, "{name}");
        assert_eq!(facts.backups, [BackupFact { path: backup, left }], "{name}");
        assert_eq!(as_told_on(os, &name, &system, &claude), [], "{name}");
        let after = found_on(os, &system, &claude);
        assert_ne!(after.agents[0].entry, Seen::Ours, "{name}");
    }

    let backup = format!("{CLAUDE_JSON}.toolcrab-backup");
    let open = [entry.clone(), Item::Backup(backup.clone().into())];
    let twice = format!(
        "{{\"projects\": {{}}, {}",
        &scopes(linux, Some(CLI), None)[1..]
    );
    for text in ["{", "{\"projects\": []}", &twice] {
        let system = unix_home().file(CLAUDE_JSON, text).file(&backup, "{}");
        let plan = plan(&found(&system, &claude), Scope::Integrations);
        let mut items = plan.steps.iter().flat_map(|step| &step.items);
        assert!(
            items.any(|item| *item == (entry.clone(), Expect::Unsure)),
            "{text}"
        );
        assert_eq!(as_told(text, &system, &claude), open, "{text}");
        assert_eq!(system.text(Path::new(CLAUDE_JSON)).as_deref(), Some(text));
        assert!(system.text(Path::new(&backup)).is_some(), "{text}");
    }
}

#[test]
fn an_entry_that_only_the_cli_can_tell_is_left_open() {
    use AgentId::{ClaudeCode, Codex};
    let get = |cli: &str| said(0, &format!("  Command: {cli}\n  Args: mcp\n"));
    let codex_get = |cli: &str| {
        said(
            0,
            &format!("{{\"transport\": {{\"command\": \"{cli}\", \"args\": [\"mcp\"]}}}}"),
        )
    };
    let user = |cli: &str| format!("{{\"mcpServers\": {}}}", claude_entry(cli));
    let local = |folder: &str| scopes(folder, Some(OTHER), Some(CLI));
    let backup = format!("{CLAUDE_JSON}.toolcrab-backup");
    let none = || said(1, "No MCP server found");
    let sure = [
        ("this copy", user(CLI), vec![get(CLI), said(0, "")]),
        ("another copy", user(OTHER), vec![get(OTHER)]),
        ("nothing", "{}".into(), vec![none()]),
        (
            "another folder",
            local("/home/me/code"),
            vec![get(CLI), said(0, "")],
        ),
    ];
    let claude = |text: &str, replies: Vec<Result<Ran, String>>| {
        let mut system = unix_home()
            .program(OTHER)
            .file(CLAUDE_JSON, text)
            .file(&backup, "{}");
        if replies.len() == 2 {
            system.run_writes = Some((CLAUDE_JSON.into(), "{}".into()));
        }
        system.replies.borrow_mut().extend(replies);
        system
    };
    let entry = Item::Entry(ClaudeCode);
    let open = [entry.clone(), Item::Backup(backup.clone().into())];
    for (name, text, replies) in sure {
        let system = claude(&text, replies);
        assert_eq!(as_told(name, &system, &[with_cli(ClaudeCode)]), []);
    }
    let project = claude(&user(CLI), vec![get(OTHER)]).file("/home/me/.mcp.json", &user(OTHER));
    let local_scope = claude(&local("/home/me"), vec![get(OTHER)]);
    for system in [&project, &local_scope] {
        system.replies.borrow_mut().push_back(said(0, ""));
    }
    let managed = claude(&user(CLI), vec![none()]).file("/etc/claude-code/managed-mcp.json", "{}");
    let no_program = "{\"mcpServers\": {\"toolcrab\": {\"url\": \"x\"}}}";
    let only_local = scopes("/home/me", Some(OTHER), None);
    for (name, system) in [
        ("local scope", local_scope),
        ("only local", claude(&only_local, vec![get(OTHER)])),
        ("project file", project),
        ("administrator", managed),
        (
            "a variable",
            claude(&user("${X}/toolcrab"), vec![get(OTHER)]),
        ),
        ("no program", claude(no_program, vec![said(0, "URL: x")])),
    ] {
        assert_eq!(as_told(name, &system, &[with_cli(ClaudeCode)]), open);
    }
    let only_project = claude("{}", vec![get(OTHER)]).file("/home/me/.mcp.json", &user(OTHER));
    let told = as_told("only project", &only_project, &[with_cli(ClaudeCode)]);
    assert_eq!(told, [entry]);

    let codex = |text: &str, replies: Vec<Result<Ran, String>>| {
        let system = unix_home().program(OTHER).file(CODEX, text);
        system.replies.borrow_mut().extend(replies);
        system
    };
    for (name, system) in [
        (
            "this copy",
            codex(&codex_entry(CLI), vec![codex_get(CLI), said(0, "")]),
        ),
        (
            "another copy",
            codex(&codex_entry(OTHER), vec![codex_get(OTHER)]),
        ),
        ("nothing", codex("", vec![none()])),
    ] {
        assert_eq!(as_told(name, &system, &[with_cli(Codex)]), []);
    }
    let open = [Item::Entry(Codex)];
    for file in ["/etc/codex/config.toml", "/etc/codex/managed_config.toml"] {
        let system = codex(&codex_entry(CLI), vec![codex_get(OTHER)]);
        let system = system.file(file, &codex_entry(OTHER));
        assert_eq!(as_told(file, &system, &[with_cli(Codex)]), open);
    }
    let broken = codex("[mcp_servers.toolcrab]\n", vec![said(1, "invalid config")]);
    assert_eq!(as_told("no program", &broken, &[with_cli(Codex)]), open);
}

/// Claude Code's settings with Toolcrab's status line of the program `line` and hook of `hook`.
pub(super) fn settings(line: Option<&str>, hook: Option<&str>) -> String {
    let line =
        line.map(|cli| format!("\"statusLine\": {{\"command\": \"'{cli}' claude-status-line\"}}"));
    let hook = hook.map(|cli| {
        format!(
            "\"hooks\": {{\"Stop\": [{{\"hooks\": [{{\"command\": \"'{cli}' claude-hook\"}}]}}]}}"
        )
    });
    let parts: Vec<String> = line.into_iter().chain(hook).collect();
    format!("{{{}}}", parts.join(", "))
}

fn own_line() -> String {
    status_bridge::saved_text(Some("{\"command\": \"line.sh\"}"))
}

#[test]
fn every_mix_of_status_line_hook_and_kept_line_is_told_as_it_goes() {
    let claude = [missing(AgentId::ClaudeCode)];
    let programs = [None, Some(CLI), Some("/gone/toolcrab"), Some(OTHER)];
    let kept = [
        None,
        Some(own_line()),
        Some(status_bridge::saved_text(None)),
        Some("{".into()),
    ];
    for line in programs {
        for hook in programs {
            for kept in &kept {
                let name = format!("line {line:?}, hook {hook:?}, kept {kept:?}");
                let mut system = unix_home()
                    .program(OTHER)
                    .file(SETTINGS, &settings(line, hook));
                if let Some(text) = kept {
                    system = system.file(SAVED, text);
                }
                assert_eq!(as_told(&name, &system, &claude), [], "{name}");
            }
        }
    }
}

/// What the preview and then the run say of `item`.
fn both_lines(os: Os, system: &FakeSystem, detection: Detection, item: &Item) -> (String, String) {
    let mut real = Real {
        os,
        system,
        detections: &[detection],
        cli: Path::new(CLI),
        saved: Path::new(SAVED),
        outside: &Untouched,
    };
    let (mut before, mut after) = (Vec::new(), Vec::new());
    dry_run(Scope::Integrations, &real, &mut before);
    let exit = remove(Scope::Integrations, &mut real, &mut after, &mut Vec::new());
    assert_eq!(exit, EXIT_OK);
    let start = format!("{item}: ");
    let line = |out: Vec<u8>| {
        let out = String::from_utf8(out).unwrap();
        let mut lines = out.lines().filter_map(|line| line.strip_prefix(&start));
        let line = lines.next().unwrap_or_else(|| panic!("{start}: {out}"));
        assert_eq!(lines.count(), 0, "{out}");
        line.to_string()
    };
    (line(before), line(after))
}

#[test]
fn the_preview_names_another_copys_entry_beside_ours_in_the_words_of_the_run() {
    use AgentId::{ClaudeCode, ClaudeDesktop, OpenCode};
    const WINDOWS_OTHER: &str = r"C:\other\toolcrab.exe";
    let kept = "removed; the MCP server of another copy of Toolcrab is kept";
    let opencode =
        |cli: &str| format!("{{\"mcp\": {{\"toolcrab\": {{\"command\": [\"{cli}\", \"mcp\"]}}}}}}");
    let two_places = |old: &str, new: &str| {
        format!(
            "{{\"mcp\": {{\"toolcrab\": {{\"command\": [\"{old}\"]}}, \"servers\": {{\"toolcrab\": \
             {{\"command\": [\"{new}\"]}}}}}}}}"
        )
    };
    let claude = |local, user| {
        unix_home()
            .program(OTHER)
            .file(CLAUDE_JSON, &scopes("/home/me", local, user))
    };
    let files = |json: &str, jsonc: &str| {
        unix_home()
            .program(OTHER)
            .file(OPENCODE_JSON, json)
            .file(OPENCODE_JSONC, jsonc)
    };
    let desktop = |classic: &str, packaged: &str| {
        let local = r"C:\Users\me\AppData\Local";
        let package = under(local, &["Packages", "Claude_abc"]);
        let packaged_dir = under(
            &package.to_string_lossy(),
            &["LocalCache", "Roaming", "Claude"],
        );
        let classic_dir = under(r"C:\Users\me\AppData\Roaming", &["Claude"]);
        windows_home()
            .env("LOCALAPPDATA", local)
            .program(WINDOWS_OTHER)
            .path(&package)
            .file(
                classic_dir.join("claude_desktop_config.json"),
                &desktop_entry(classic),
            )
            .file(
                packaged_dir.join("claude_desktop_config.json"),
                &desktop_entry(packaged),
            )
    };
    let (ours, other) = (Some(CLI), Some(OTHER));
    let (linux, windows) = (Os::Linux, Os::Windows);
    for (name, os, id, system, run) in [
        ("local", linux, ClaudeCode, claude(ours, other), kept),
        ("user", linux, ClaudeCode, claude(other, ours), kept),
        ("scopes", linux, ClaudeCode, claude(ours, ours), "removed"),
        (
            "json",
            linux,
            OpenCode,
            files(&opencode(CLI), &opencode(OTHER)),
            kept,
        ),
        (
            "jsonc",
            linux,
            OpenCode,
            files(&opencode(OTHER), &opencode(CLI)),
            kept,
        ),
        (
            "both",
            linux,
            OpenCode,
            files(&opencode(CLI), &opencode("/gone")),
            "removed",
        ),
        (
            "old place",
            linux,
            OpenCode,
            files(&two_places(CLI, OTHER), "{}"),
            kept,
        ),
        (
            "new place",
            linux,
            OpenCode,
            files("{}", &two_places(OTHER, CLI)),
            kept,
        ),
        (
            "classic",
            windows,
            ClaudeDesktop,
            desktop(CLI, WINDOWS_OTHER),
            kept,
        ),
        (
            "packaged",
            windows,
            ClaudeDesktop,
            desktop(WINDOWS_OTHER, CLI),
            kept,
        ),
        (
            "folders",
            windows,
            ClaudeDesktop,
            desktop(CLI, CLI),
            "removed",
        ),
    ] {
        let before = system.files.borrow().clone();
        let told = both_lines(os, &system, missing(id), &Item::Entry(id));
        assert_eq!(told, (format!("would be {run}"), run.into()), "{name}");
        system.files.replace(before);
        assert_eq!(as_told_on(os, name, &system, &[missing(id)]), [], "{name}");
    }
}

#[test]
fn with_its_cli_a_mix_of_claude_codes_entries_is_named_or_left_open() {
    let id = AgentId::ClaudeCode;
    let get = |cli: &str| said(0, &format!("  Command: {cli}\n  Args: mcp\n"));
    let kept = "removed; the MCP server of another copy of Toolcrab is kept";
    let unsure = "would be checked: what can be removed shows only when it is done";
    for (folder, local, user, shown, preview, run) in [
        ("/home/me", OTHER, CLI, OTHER, unsure, kept),
        ("/home/me", CLI, OTHER, CLI, unsure, kept),
        (
            "/home/me/code",
            OTHER,
            CLI,
            CLI,
            "would be removed",
            "removed",
        ),
    ] {
        let system = unix_home()
            .program(OTHER)
            .file(CLAUDE_JSON, &scopes(folder, Some(local), Some(user)));
        system
            .replies
            .borrow_mut()
            .extend([get(shown), said(0, "")]);
        let told = both_lines(Os::Linux, &system, with_cli(id), &Item::Entry(id));
        assert_eq!(told, (preview.into(), run.into()), "{folder} {local}");
        assert!(system.replies.borrow().is_empty(), "{folder} {local}");
    }
}

#[test]
fn the_preview_tells_of_the_status_line_and_hooks_what_the_run_tells() {
    let id = AgentId::ClaudeCode;
    let kept = "; what another copy of Toolcrab added is kept";
    let (ours, other) = (Some(CLI), Some(OTHER));
    for (line, hook, saved, back, stays) in [
        (ours, other, None, "", kept),
        (other, ours, None, "", kept),
        (other, ours, Some(own_line()), "", kept),
        (ours, ours, None, "", ""),
        (ours, None, Some(own_line()), ", your earlier", ""),
        (ours, other, Some(own_line()), ", your earlier", kept),
        (ours, None, Some("{".into()), ". Your earlier", ""),
        (ours, other, Some("{".into()), ". Your earlier", kept),
    ] {
        let name = format!("{line:?} {hook:?} {saved:?}");
        for cli in [false, true] {
            let mut system = unix_home()
                .program(OTHER)
                .file(SETTINGS, &settings(line, hook));
            if let Some(text) = &saved {
                system = system.file(SAVED, text);
            }
            let detection = if cli {
                let none = said(1, "No MCP server found");
                system.replies.borrow_mut().push_back(none);
                with_cli(id)
            } else {
                missing(id)
            };
            let (preview, run) = both_lines(Os::Linux, &system, detection, &Item::Bridge(id));
            assert!(run.starts_with(&format!("removed{back}")), "{name}: {run}");
            assert!(run.ends_with(stays), "{name}: {run}");
            let would_be = run
                .replace("removed", "would be removed")
                .replace("status line is back", "status line would be back")
                .replace("Claude Code has none now", "Claude Code would have none");
            assert_eq!(preview, would_be, "{name}");
            if back.is_empty() {
                assert_eq!(run, format!("removed{stays}"), "{name}");
            }
        }
    }
}
