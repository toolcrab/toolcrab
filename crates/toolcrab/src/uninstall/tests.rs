use std::io;

use std::path::{Path, PathBuf};

use super::quit_tests::Untouched;
use super::*;
use crate::agents::connect::{self, Error};
use crate::agents::detect::{Detection, Found, Source};
use crate::agents::tests::{CLI, FakeSystem, unix_home};
use crate::agents::{AgentId, Os, Ran, status_bridge};

const SETTINGS: &str = "/home/me/.claude/settings.json";
const SAVED: &str = "/data/claude-status-line.json";
const DESKTOP: &str = "/home/me/.config/Claude/claude_desktop_config.json";
const OTHER: &str = "/other/toolcrab";
const OWN_LINE: &str = "{\"statusLine\": {\"command\": \"line.sh\"}}";

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| word.to_string()).collect()
}

fn detection(id: AgentId, program: Option<&str>) -> Detection {
    Detection {
        id,
        installed: program.is_some(),
        program: program.map(|path| Found {
            path: path.into(),
            source: Source::Path,
        }),
        config: None,
        chatgpt_app: false,
    }
}

fn backup(path: &str) -> PathBuf {
    PathBuf::from(format!("{path}.toolcrab-backup"))
}

fn removed_backup(path: &str) -> String {
    format!("Backup {}: removed\n", backup(path).display())
}

/// Claude Code without its CLI, whose settings hold the bridge over the user's `line.sh`.
fn bridged() -> FakeSystem {
    let system = unix_home()
        .path("/home/me/.claude")
        .file(SETTINGS, OWN_LINE);
    status_bridge::install(Os::Linux, &system, CLI, Path::new(SAVED)).unwrap();
    system
}

/// The exit code, and what went to stdout and to stderr.
fn run(system: &FakeSystem, detections: &[Detection]) -> (i32, String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut real = Real {
        os: Os::Linux,
        system,
        detections,
        cli: Path::new(CLI),
        saved: Path::new(SAVED),
        outside: &Untouched,
    };
    let exit = remove(Scope::Integrations, &mut real, &mut out, &mut err);
    let text = |bytes| String::from_utf8(bytes).unwrap().replace('\\', "/");
    (exit, text(out), text(err))
}

#[test]
fn the_call_takes_everything_unless_told_and_no_other_word() {
    let parsed = |words: &[&str]| call(&args(words));
    let (only, yes, dry) = ("--integrations-only", "--yes", "--dry-run");
    for (words, yes, dry_run) in [
        (&[][..], false, false),
        (&[yes], true, false),
        (&[dry], false, true),
        (&[yes, dry], true, true),
        (&[dry, yes], true, true),
    ] {
        for at in 0..=words.len() {
            let mut all = [&["uninstall"], words].concat();
            let mut given = Flags {
                scope: Scope::Everything,
                yes,
                dry_run,
            };
            assert_eq!(parsed(&all), Some(Ok(given)), "{all:?}");
            all.insert(at + 1, only);
            given.scope = Scope::Integrations;
            assert_eq!(parsed(&all), Some(Ok(given)), "{all:?}");
        }
    }
    for wrong in ["--delete-data", "codex", "--help", "--yes=true", "--dry"] {
        let Some(Err(message)) = parsed(&["uninstall", "--integrations-only", wrong]) else {
            panic!("{wrong}");
        };
        assert!(message.contains(wrong), "{message}");
    }
    for other in [&[][..], &["--yes", "uninstall"], &["disconnect-agents"]] {
        assert_eq!(parsed(other), None, "{other:?}");
    }
}

#[test]
fn only_yes_as_a_flag_or_an_answer_agrees() {
    let asked = |yes, terminal, answer: &str| {
        let mut prompt = Vec::new();
        let given = consent(
            Scope::Everything,
            yes,
            terminal,
            &mut answer.as_bytes(),
            &mut prompt,
        );
        (given.map_err(|stopped| stopped.exit), !prompt.is_empty())
    };
    assert_eq!(asked(true, false, ""), (Ok(()), false));
    assert_eq!(asked(true, true, "n\n"), (Ok(()), false));
    assert_eq!(asked(false, false, "y\n"), (Err(EXIT_USAGE), false));
    for answer in ["y\n", "Y\r\n", " yes \n", "YES"] {
        assert_eq!(asked(false, true, answer), (Ok(()), true));
    }
    for answer in ["", "\n", "n\n", "yep\n", "\ny\n"] {
        let refused = (Err(EXIT_COMMAND_ERROR), true);
        assert_eq!(asked(false, true, answer), refused, "{answer:?}");
    }
    let mut broken = io::BufReader::new(BrokenInput);
    let given = consent(
        Scope::Integrations,
        false,
        true,
        &mut broken,
        &mut Vec::new(),
    );
    assert_eq!(given.unwrap_err().exit, EXIT_COMMAND_ERROR);
}

#[test]
fn the_question_names_the_quit_only_when_the_app_is_quit() {
    let question = |scope| {
        let mut prompt = Vec::new();
        consent(scope, false, true, &mut "y".as_bytes(), &mut prompt).unwrap();
        String::from_utf8(prompt).unwrap()
    };
    let agents = "Take Toolcrab out of every agent on this computer";
    let only = question(Scope::Integrations);
    assert_eq!(only, format!("{agents}? [y/N] "));
    let all = question(Scope::Everything);
    let rest = "quit it and remove its entries from the system";
    assert_eq!(all, format!("{agents}, {rest}? [y/N] "));
}

struct BrokenInput;

impl io::Read for BrokenInput {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::other("gone"))
    }
}

#[test]
fn a_line_put_back_is_told_and_a_second_run_says_nothing_there() {
    let system = bridged();
    let claude = [detection(AgentId::ClaudeCode, None)];
    let (exit, out, err) = run(&system, &claude);
    assert_eq!(exit, EXIT_OK);
    assert_eq!(err, "");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines[0],
        "Claude Code status line and hooks: removed, your earlier status line is back"
    );
    assert_eq!(lines[1], "Claude Code MCP server: nothing there");
    assert_eq!(format!("{}\n", lines[2]), removed_backup(SETTINGS));
    assert_eq!(lines.len(), 3);
    assert_eq!(system.text(&backup(SETTINGS)), None);
    assert_eq!(system.text(Path::new(SETTINGS)).as_deref(), Some(OWN_LINE));
    let files = system.files.borrow().clone();
    let nothing = "Claude Code status line and hooks: nothing there\n\
                   Claude Code MCP server: nothing there\n";
    let again = run(&system, &claude);
    assert_eq!(again, (EXIT_OK, nothing.into(), String::new()));
    assert_eq!(*system.files.borrow(), files);
}

#[test]
fn a_dropped_line_is_success_and_names_the_kept_file_and_the_settings() {
    let system = bridged().file(SAVED, "not json");
    let (exit, out, err) = run(&system, &[detection(AgentId::ClaudeCode, None)]);
    assert_eq!(exit, EXIT_OK, "{err}");
    let line = out.lines().next().unwrap();
    assert!(line.contains("could not be read"), "{line}");
    assert!(line.contains(SAVED) && line.contains(SETTINGS), "{line}");
    assert!(!line.contains("connect by hand"), "{line}");
    assert_eq!(system.text(Path::new(SETTINGS)).as_deref(), Some("{}"));
    assert_eq!(system.text(Path::new(SAVED)).as_deref(), Some("not json"));

    let kept = |text: &str| {
        text.lines().any(|line| {
            line.starts_with("Backup ") && line.contains(": kept, because your earlier")
        })
    };
    assert!(
        err.contains(line),
        "the Windows uninstaller shows only this: {err}"
    );
    assert!(kept(&out) && kept(&err), "{out}{err}");
    let files = system.files.borrow().clone();
    assert!(files.contains_key(&backup(SETTINGS)));
    let (exit, out, err) = run(&system, &[detection(AgentId::ClaudeCode, None)]);
    assert_eq!(exit, EXIT_OK);
    assert!(
        kept(&out) && kept(&err),
        "a second run keeps it too: {out}{err}"
    );
    assert_eq!(*system.files.borrow(), files);
}

#[test]
fn settings_that_cannot_be_changed_fail_with_the_keys_to_delete_and_the_rest_still_runs() {
    let broken = bridged().file(SETTINGS, "{\"statusLine\": ");
    let mut read_only = bridged();
    read_only.read_only.insert(SETTINGS.into());
    let entry = crate::agents::config_file::desktop_entry(CLI);
    for system in [broken, read_only] {
        let system = system.file(DESKTOP, &entry);
        let before = system.text(Path::new(SETTINGS));
        let both = [
            detection(AgentId::ClaudeCode, None),
            detection(AgentId::ClaudeDesktop, None),
        ];
        let (exit, out, err) = run(&system, &both);
        assert_eq!(exit, EXIT_COMMAND_ERROR);
        assert_eq!(err.lines().count(), 2, "{err}");
        let kept = err.lines().last().unwrap();
        assert!(
            kept.starts_with("Backup ") && kept.contains(": kept, "),
            "{kept}"
        );
        assert!(system.text(&backup(SETTINGS)).is_some());
        assert_eq!(system.text(&backup(DESKTOP)), None);
        assert!(err.lines().all(|line| out.contains(line)), "{out}");
        for part in [
            SETTINGS,
            "`statusLine`",
            "`hooks`",
            "claude-hook",
            "claude-status-line",
        ] {
            assert!(err.contains(part), "{part}: {err}");
        }
        assert!(!err.contains("connect by hand"), "{err}");
        assert_eq!(system.text(Path::new(SETTINGS)), before);
        assert!(
            out.contains("Claude Desktop MCP server: removed\n"),
            "{out}"
        );
    }
}

#[test]
fn every_outcome_of_an_mcp_entry_has_its_own_line() {
    let desktop = [detection(AgentId::ClaudeDesktop, None)];
    let entry = crate::agents::config_file::desktop_entry;
    let told = |system: &FakeSystem| run(system, &desktop);
    let line = |text: &str| format!("Claude Desktop MCP server: {text}\n");
    let own = unix_home().file(DESKTOP, &entry(CLI));
    let removed = line("removed") + &removed_backup(DESKTOP);
    assert_eq!(told(&own), (EXIT_OK, removed, String::new()));
    assert_eq!(told(&own), (EXIT_OK, line("nothing there"), String::new()));
    let other = unix_home().program(OTHER).file(DESKTOP, &entry(OTHER));
    let kept = line("kept, it runs another copy of Toolcrab");
    assert_eq!(told(&other), (EXIT_OK, kept, String::new()));
    let broken = unix_home().file(DESKTOP, "{");
    let (exit, out, err) = told(&broken);
    assert_eq!(exit, EXIT_COMMAND_ERROR);
    assert_eq!(out, err);
    assert!(
        err.contains("failed") && err.contains(DESKTOP) && err.contains("`toolcrab`"),
        "{err}"
    );

    let system = unix_home();
    system.replies.borrow_mut().push_back(Ok(Ran {
        code: Some(3),
        stdout: String::new(),
        stderr: "boom".into(),
    }));
    let (exit, _, err) = run(&system, &[detection(AgentId::Codex, Some("/bin/codex"))]);
    assert_eq!(exit, EXIT_COMMAND_ERROR);
    assert!(
        err.starts_with("Codex MCP server: failed: ") && err.contains("config.toml"),
        "{err}"
    );
}

#[test]
fn another_copys_status_line_and_hooks_are_kept_and_named() {
    let text = bridged().text(Path::new(SETTINGS)).unwrap();
    let system = bridged()
        .program(OTHER)
        .file(SETTINGS, &text.replace(&format!("'{CLI}'"), OTHER));
    let before = system.text(Path::new(SETTINGS));
    let (exit, out, err) = run(&system, &[detection(AgentId::ClaudeCode, None)]);
    assert_eq!(exit, EXIT_OK, "{err}");
    assert!(out.contains("another copy of Toolcrab in it"), "{out}");
    assert!(system.text(&backup(SETTINGS)).is_some());
    assert!(
        out.starts_with(
            "Claude Code status line and hooks: kept, they run another copy of Toolcrab\n"
        ),
        "{out}"
    );
    assert_eq!(system.text(Path::new(SETTINGS)), before);
}

const CLAUDE_JSON: &str = "/home/me/.claude.json";
const CODEX_TOML: &str = "/home/me/.codex/config.toml";
const HERMES_YAML: &str = "/home/me/.hermes/config.yaml";
const OPENCODE_JSON: &str = "/home/me/.config/opencode/opencode.json";
const OPENCODE_JSONC: &str = "/home/me/.config/opencode/opencode.jsonc";

/// The config of an agent without its CLI, with an entry that runs `program`.
fn config(id: AgentId, program: &str) -> (&'static str, String) {
    match id {
        AgentId::ClaudeCode => (
            CLAUDE_JSON,
            format!(
                "{{\"n\":1,\n \"mcpServers\": {{\"toolcrab\": {{\"type\": \"stdio\", \"command\": \
                 \"{program}\", \"args\": [\"mcp\"]}}}}}}"
            ),
        ),
        AgentId::Codex => (
            CODEX_TOML,
            format!("model = \"m\"\n\n[mcp_servers.toolcrab]\ncommand = \"{program}\"\n"),
        ),
        AgentId::Hermes => (
            HERMES_YAML,
            format!("mcp_servers:\n  toolcrab:\n    command: {program}\n"),
        ),
        AgentId::ClaudeDesktop | AgentId::OpenCode => unreachable!("not by its CLI"),
    }
}

/// The line of the MCP server of `id`.
fn server_line(text: &str, id: AgentId) -> &str {
    let start = format!("{} MCP server: ", id.agent().name);
    text.lines()
        .find_map(|line| line.strip_prefix(&start))
        .unwrap_or_else(|| panic!("{start} in {text}"))
}

#[test]
fn without_its_cli_claude_codes_entry_is_taken_out_of_the_file() {
    let (path, text) = config(AgentId::ClaudeCode, CLI);
    let system = unix_home().file(path, &text);
    let claude = [detection(AgentId::ClaudeCode, None)];
    let (exit, out, err) = run(&system, &claude);
    assert_eq!((exit, err.as_str()), (EXIT_OK, ""));
    assert_eq!(server_line(&out, AgentId::ClaudeCode), "removed");
    assert_eq!(
        system.text(Path::new(path)).as_deref(),
        Some("{\"n\":1,\n \"mcpServers\": {}}")
    );
    assert_eq!(system.text(&backup(path)), None);
    assert!(system.runs.borrow().is_empty());
    let files = system.files.borrow().clone();
    let (exit, out, _) = run(&system, &claude);
    assert_eq!(exit, EXIT_OK);
    assert_eq!(server_line(&out, AgentId::ClaudeCode), "nothing there");
    assert_eq!(*system.files.borrow(), files);
}

#[test]
fn without_its_cli_an_entry_in_a_format_not_edited_is_a_failure_that_names_the_file() {
    for (id, by_hand) in [
        (AgentId::Codex, "[mcp_servers.toolcrab]"),
        (AgentId::Hermes, "mcp_servers"),
    ] {
        let (path, text) = config(id, CLI);
        let system = unix_home().file(path, &text);
        let (exit, out, err) = run(&system, &[detection(id, None)]);
        assert_eq!(exit, EXIT_COMMAND_ERROR, "{id:?}");
        let line = server_line(&err, id);
        assert!(line.starts_with("not removed."), "{line}");
        assert!(line.contains(path) && line.contains(by_hand), "{line}");
        assert_eq!(out, err, "the report has it too");
        assert_eq!(system.text(Path::new(path)), Some(text));
        assert_eq!(system.files.borrow().len(), 1);
    }
}

#[test]
fn without_its_cli_and_an_entry_there_is_nothing_there() {
    for id in [AgentId::ClaudeCode, AgentId::Codex, AgentId::Hermes] {
        let (path, _) = config(id, CLI);
        for text in [None, Some(""), Some("# a comment about toolcrab\n")] {
            if id == AgentId::ClaudeCode && text.is_some_and(|text| !text.is_empty()) {
                continue;
            }
            let system = match text {
                Some(text) => unix_home().file(path, text),
                None => unix_home(),
            };
            let (exit, out, err) = run(&system, &[detection(id, None)]);
            assert_eq!((exit, err.as_str()), (EXIT_OK, ""), "{id:?} {text:?}");
            assert_eq!(server_line(&out, id), "nothing there");
        }
    }
}

#[test]
fn without_its_cli_another_copys_entry_is_kept_and_named_where_the_format_can_be_read() {
    for id in [AgentId::ClaudeCode, AgentId::Codex] {
        let (path, text) = config(id, OTHER);
        let system = unix_home().program(OTHER).file(path, &text);
        let (exit, out, err) = run(&system, &[detection(id, None)]);
        assert_eq!((exit, err.as_str()), (EXIT_OK, ""), "{id:?}");
        assert_eq!(
            server_line(&out, id),
            "kept, it runs another copy of Toolcrab"
        );
        assert_eq!(system.text(Path::new(path)), Some(text));
    }
}

#[test]
fn without_its_cli_a_config_that_cannot_be_read_or_changed_is_a_failure() {
    for id in [AgentId::ClaudeCode, AgentId::Codex, AgentId::Hermes] {
        let (path, text) = config(id, CLI);
        let mut system = unix_home().file(path, &text);
        system.unreadable.insert(path.into());
        let (exit, _, err) = run(&system, &[detection(id, None)]);
        assert_eq!(exit, EXIT_COMMAND_ERROR, "{id:?}");
        assert!(server_line(&err, id).contains(path), "{err}");
        let binary = unix_home();
        binary.files.borrow_mut().insert(path.into(), vec![0xff]);
        let (exit, _, err) = run(&binary, &[detection(id, None)]);
        assert_eq!(exit, EXIT_COMMAND_ERROR, "{id:?}");
        assert!(server_line(&err, id).contains("UTF-8"), "{err}");
    }
    let (path, text) = config(AgentId::ClaudeCode, CLI);
    let claude = [detection(AgentId::ClaudeCode, None)];
    let mut read_only = unix_home().file(path, &text);
    read_only.read_only.insert(path.into());
    let newer = text.replace("\"n\":1", "\"n\":2");
    let mut changed = unix_home().file(path, &text);
    changed.meanwhile.insert(path.into(), newer.clone());
    let broken = unix_home().file(path, "{\"mcpServers\": {");
    for (system, left) in [
        (read_only, text.as_str()),
        (changed, &newer),
        (broken, "{\"mcpServers\": {"),
    ] {
        let (exit, _, err) = run(&system, &claude);
        assert_eq!(exit, EXIT_COMMAND_ERROR, "{left}");
        let line = server_line(&err, AgentId::ClaudeCode);
        assert!(
            line.starts_with("failed: ") && line.contains(path),
            "{line}"
        );
        assert!(!line.contains("connect by hand"), "{line}");
        assert_eq!(system.text(Path::new(path)).as_deref(), Some(left));
        if system.files.borrow().contains_key(&backup(path)) {
            assert!(err.contains(": kept, because Toolcrab is still"), "{err}");
        }
    }
}

#[test]
fn both_opencode_files_and_their_backups_are_cleaned() {
    let entry = format!("{{\"mcp\": {{\"toolcrab\": {{\"command\": [\"{CLI}\", \"mcp\"]}}}}}}");
    let opencode = [detection(AgentId::OpenCode, None)];
    let system = unix_home()
        .file(OPENCODE_JSON, "{}")
        .file(OPENCODE_JSONC, &entry);
    let (exit, out, err) = run(&system, &opencode);
    assert_eq!((exit, err.as_str()), (EXIT_OK, ""));
    assert_eq!(server_line(&out, AgentId::OpenCode), "removed");
    let text = |path: &str| system.text(Path::new(path));
    assert_eq!(text(OPENCODE_JSONC).as_deref(), Some("{\"mcp\": {}}"));
    assert_eq!(text(OPENCODE_JSON).as_deref(), Some("{}"));
    assert_eq!(system.files.borrow().len(), 2, "no backup is left");

    let broken = unix_home()
        .file(OPENCODE_JSON, "{")
        .file(OPENCODE_JSONC, &entry);
    let (exit, _, err) = run(&broken, &opencode);
    assert_eq!(exit, EXIT_COMMAND_ERROR);
    assert!(err.contains(OPENCODE_JSON), "{err}");
    assert_eq!(
        broken.text(Path::new(OPENCODE_JSONC)).as_deref(),
        Some("{\"mcp\": {}}"),
        "the other file is still cleaned"
    );
}

#[test]
fn old_backups_go_also_half_written_and_of_a_config_that_is_gone() {
    let half = PathBuf::from(format!("{DESKTOP}.toolcrab-backup.tmp"));
    let foreign = PathBuf::from(format!("{DESKTOP}.123-0.tmp"));
    let system = unix_home()
        .file(DESKTOP, "{}")
        .file(backup(DESKTOP), "{}")
        .file(&half, "{")
        .file(&foreign, "x")
        .file(backup(OPENCODE_JSONC), "{}");
    let (exit, out, err) = run(&system, &[]);
    assert_eq!((exit, err.as_str()), (EXIT_OK, ""));
    assert_eq!(out.lines().count(), 3, "{out}");
    let mut left: Vec<PathBuf> = system.files.borrow().keys().cloned().collect();
    left.sort();
    assert_eq!(left, [PathBuf::from(DESKTOP), foreign]);
}

#[test]
fn a_backup_that_cannot_be_removed_is_a_failure_that_names_it() {
    let entry = crate::agents::config_file::desktop_entry(CLI);
    let mut system = unix_home().file(DESKTOP, &entry);
    system.unremovable.insert(backup(DESKTOP));
    let (exit, out, err) = run(&system, &[detection(AgentId::ClaudeDesktop, None)]);
    assert_eq!(exit, EXIT_COMMAND_ERROR);
    assert_eq!(server_line(&out, AgentId::ClaudeDesktop), "removed");
    let path = backup(DESKTOP).display().to_string();
    assert!(err.contains(&path) && err.contains("by hand"), "{err}");
    assert_eq!(err.lines().count(), 1, "{err}");
}

#[test]
fn a_plain_disconnect_tells_an_entry_left_and_keeps_its_backup() {
    let (cli, saved) = (Path::new(CLI), Path::new(SAVED));
    let (path, text) = config(AgentId::ClaudeCode, CLI);
    let system = unix_home().file(path, &text);
    let missing = |id| detection(id, None);
    let all = |system: &FakeSystem, id| {
        connect::disconnect_all(Os::Linux, system, &[missing(id)], cli, saved)
            .remove(0)
            .1
    };
    assert_eq!(all(&system, AgentId::ClaudeCode), Ok(()));
    assert_eq!(system.text(&backup(path)), Some(text));
    assert_eq!(
        all(&system, AgentId::ClaudeCode),
        Err(Error::NotInstalled),
        "nothing is there any more"
    );
    for (id, error) in [
        (AgentId::Codex, Error::EntryLeft(CODEX_TOML.into())),
        (AgentId::Hermes, Error::MayBeLeft(HERMES_YAML.into())),
    ] {
        let (path, text) = config(id, CLI);
        let system = unix_home().file(path, &text);
        assert_eq!(all(&system, id), Err(error.clone()));
        let button = connect::disconnect(Os::Linux, &system, &missing(id), cli);
        assert_eq!(button, Err(error));
    }
}
