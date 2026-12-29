use std::path::{Path, PathBuf};

use super::facts::{AgentFacts, BackupFact, Facts, Left, Seen, look};
use super::plan::{Expect, Item, Keep, OsEntry, Plan, Work, plan};
use super::quit_tests::Untouched;
use super::report;
use super::run::{Actions, Note, Outcome, run};
use super::*;
use crate::agents::backups;
use crate::agents::config_file::{FileError, desktop_entry};
use crate::agents::connect::Owner;
use crate::agents::detect::{Detection, Found, Source};
use crate::agents::tests::{CLI, FakeSystem, unix_home};
use crate::agents::{AGENTS, AgentId, Os, Ran, status_bridge};

const SETTINGS: &str = "/home/me/.claude/settings.json";
const CLAUDE_JSON: &str = "/home/me/.claude.json";
const DESKTOP: &str = "/home/me/.config/Claude/claude_desktop_config.json";
const CODEX: &str = "/home/me/.codex/config.toml";
const HERMES: &str = "/home/me/.hermes/config.yaml";
const OPENCODE_JSON: &str = "/home/me/.config/opencode/opencode.json";
const OPENCODE_JSONC: &str = "/home/me/.config/opencode/opencode.jsonc";
const SAVED: &str = "/data/claude-status-line.json";
const OTHER: &str = "/other/toolcrab";

fn agent(id: AgentId, bridge: Option<Seen>, entry: Seen) -> AgentFacts {
    AgentFacts { id, bridge, entry }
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
    look(
        Os::Linux,
        system,
        detections,
        Path::new(CLI),
        Path::new(SAVED),
    )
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

/// Records its calls; the call at `fails` gives a failure, every other one `gives`.
struct Fake {
    calls: Vec<Work>,
    fails: Option<usize>,
    gives: Outcome,
}

impl Fake {
    fn new(fails: Option<usize>, gives: Outcome) -> Self {
        let calls = Vec::new();
        Fake {
            calls,
            fails,
            gives,
        }
    }

    fn act(&mut self, work: Work, item: Item) -> Vec<(Item, Outcome)> {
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

    fn os_entry(&mut self, entry: OsEntry) -> Vec<(Item, Outcome)> {
        self.act(Work::OsEntry(entry), Item::OsEntry(entry))
    }
}

fn failure() -> Outcome {
    Outcome::Failed {
        why: Some("Boom.".into()),
        by_hand: "Do it.".into(),
    }
}

fn full_plan() -> Plan {
    let agents = AGENTS
        .iter()
        .map(|known| agent(known.id, None, Seen::Ours))
        .collect();
    let backups = vec![backup(Left::Nothing)];
    let facts = Facts {
        agents,
        backups,
        ..Facts::default()
    };
    plan(&facts, Scope::Everything)
}

fn written(results: &[(Item, Outcome)]) -> (i32, String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let exit = report::write(results, &mut out, &mut err);
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (exit, text(out), text(err))
}

#[test]
fn a_step_that_fails_stops_no_other_and_the_exit_code_tells_it() {
    let plan = full_plan();
    let works: Vec<Work> = plan.steps.iter().map(|step| step.work).collect();
    assert_eq!(works.len(), AGENTS.len() + 2);
    for failed in 0..works.len() {
        let mut fake = Fake::new(Some(failed), Outcome::Removed(Vec::new()));
        let results = run(&plan, &mut fake);
        assert_eq!(fake.calls, works, "step {failed} failed");
        for (at, ((item, outcome), step)) in results.iter().zip(&plan.steps).enumerate() {
            assert_eq!(item, &step.items[0].0);
            assert_eq!(*outcome == failure(), at == failed, "{item}");
        }
        let (exit, out, err) = written(&results);
        assert_eq!(exit, EXIT_COMMAND_ERROR);
        assert_eq!(out.lines().count(), works.len());
        assert_eq!(err.lines().count(), 1, "{err}");
        assert_eq!(out.lines().nth(failed), err.lines().next());
    }
}

#[test]
fn nothing_there_anywhere_is_a_success() {
    let mut fake = Fake::new(None, Outcome::NothingThere);
    let (exit, out, err) = written(&run(&full_plan(), &mut fake));
    assert_eq!((exit, err.as_str()), (EXIT_OK, ""));
    let (last, others) = out
        .trim_end()
        .rsplit_once('\n')
        .map(|(a, b)| (b, a))
        .unwrap();
    assert!(others.lines().all(|line| line.ends_with(": nothing there")));
    assert_eq!(last, "Toolcrab: not running");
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
        (missing(Codex), CODEX, codex(CLI), Seen::ByHand),
        (missing(Codex), CODEX, "[".into(), Seen::ByHand),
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
    let not_edited = format!("{CODEX}.toolcrab-backup");
    let edited = [
        CLAUDE_JSON,
        DESKTOP,
        OPENCODE_JSON,
        OPENCODE_JSONC,
        SETTINGS,
    ];
    let mut system = unix_home().file(not_edited, "");
    for file in edited {
        system = system
            .file(format!("{file}.toolcrab-backup"), "{}")
            .file(format!("{file}.toolcrab-backup.tmp"), "{");
    }
    let facts = found(&system, &[]);
    let paths: Vec<PathBuf> = facts.backups.iter().map(|one| one.path.clone()).collect();
    let owner = Owner::This(Path::new(CLI));
    let cleared: Vec<PathBuf> = backups::clear(Os::Linux, &system, Path::new(SAVED), owner)
        .into_iter()
        .map(|one| one.path)
        .collect();
    assert_eq!(cleared.len(), 2 * edited.len());
    assert_eq!(paths, cleared);
    assert_eq!(found(&system, &[]).backups, []);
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

#[test]
fn a_dry_run_tells_the_plan_and_changes_nothing() {
    let system = connected();
    let files = system.files.borrow().clone();
    let mut out = Vec::new();
    let exit = previewed(&system, &three(), &mut out);
    assert_eq!(exit, EXIT_OK);
    assert_eq!(
        String::from_utf8(out).unwrap(),
        format!(
            "Dry run, nothing is changed.\n\
             Claude Code status line and hooks: would be removed\n\
             Claude Code MCP server: nothing there\n\
             Claude Desktop MCP server: would be removed\n\
             Backup {DESKTOP}.toolcrab-backup: would be removed once nothing of Toolcrab is left in \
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
    let first = run(&plan, &mut actions);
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
    let second = run(&plan, &mut actions);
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

/// Runs the plan of the preview on the same `system` and compares every item. The items that the
/// preview left open.
fn as_told(name: &str, system: &FakeSystem, detections: &[Detection]) -> Vec<Item> {
    let files = system.files.borrow().clone();
    let plan = plan(&found(system, detections), Scope::Integrations);
    assert_eq!(*system.files.borrow(), files, "{name}");
    assert!(system.runs.borrow().is_empty(), "{name}: no agent is run");
    let mut actions = Real {
        os: Os::Linux,
        system,
        detections,
        cli: Path::new(CLI),
        saved: Path::new(SAVED),
        outside: &Untouched,
    };
    let results = run(&plan, &mut actions);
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
            Expect::Remove => matches!(outcome, Outcome::Removed(_)),
            Expect::NothingThere => *outcome == Outcome::NothingThere,
            Expect::ByHand => matches!(outcome, Outcome::Failed { .. }),
            Expect::Unsure => {
                open.push(item.clone());
                true
            }
        };
        assert!(same, "{name}: {item}: {expect:?} but {outcome:?}");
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

fn claude_entry(cli: &str) -> String {
    format!("{{\"toolcrab\": {{\"command\": \"{cli}\", \"args\": [\"mcp\"]}}}}")
}

fn codex_entry(cli: &str) -> String {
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
        (Codex, CODEX, "[".into()),
        (Codex, CODEX, String::new()),
        (Hermes, HERMES, "toolcrab:\n".into()),
        (Hermes, HERMES, "other:\n".into()),
    ] {
        let mut system = unix_home().program(OTHER).file(file, &text);
        if ![Codex, Hermes].contains(&id) {
            system = system.file(format!("{file}.toolcrab-backup"), "{}");
        }
        assert_eq!(as_told(&text, &system, &[missing(id)]), [], "{id:?}");
    }
    let mut out = Vec::new();
    let system = unix_home().file(CODEX, &codex_entry(CLI));
    let codex = [missing(Codex)];
    previewed(&system, &codex, &mut out);
    let out = String::from_utf8(out).unwrap();
    assert!(
        out.contains("Codex MCP server: would not be removed: "),
        "{out}"
    );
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
    let local = |folder: &str| {
        let (own, local) = (claude_entry(CLI), claude_entry(OTHER));
        format!(
            "{{\"mcpServers\": {own}, \"projects\": {{\"{folder}\": {{\"mcpServers\": {local}}}}}}}"
        )
    };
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
    for (name, system) in [
        ("local scope", local_scope),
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
