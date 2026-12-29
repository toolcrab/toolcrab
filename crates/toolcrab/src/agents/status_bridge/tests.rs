use std::path::{Path, PathBuf};

use super::*;
use crate::agents::Ran;
use crate::agents::connect::{Owner, disconnect_with_bridge};
use crate::agents::detect::{self, Detection};
use crate::agents::tests::{CLI, FakeSystem};

const MOVED: &str = "/Users/me/Downloads/Toolcrab.app/Contents/MacOS/toolcrab";
const SAVED: &str = "/data/claude-status-line.json";

fn path() -> PathBuf {
    PathBuf::from("/Users/me/.claude/settings.json")
}

fn install_text(before: Option<&str>, cli: &str) -> Install {
    plan_install(&path(), before.map(String::from), Os::Mac, cli)
        .expect("plans")
        .expect("changes")
}

fn after_install(before: Option<&str>) -> String {
    install_text(before, CLI).change.after
}

fn remove_text(before: &str, kept: Option<&str>) -> Option<String> {
    plan_remove(&path(), Some(before.into()), kept, &|_| true)
        .expect("plans")
        .map(|change| change.after)
}

fn bridge(text: &str, cli: &str) -> Bridge {
    status(&path(), Some(text), Os::Mac, cli).unwrap().bridge
}

fn previous(text: &str) -> Result<Option<String>, FileError> {
    saved_previous(Path::new(SAVED), text)
}

fn json(text: &str) -> serde_json::Value {
    serde_json::from_str(text).expect("strict JSON")
}

#[test]
fn the_settings_file_follows_claude_config_dir() {
    let home = FakeSystem::default().env("HOME", "/Users/me");
    assert_eq!(settings_file(Os::Mac, &home), Some(path()));
    let moved = FakeSystem::default()
        .env("HOME", "/Users/me")
        .env("CLAUDE_CONFIG_DIR", "/cfg/claude");
    assert_eq!(
        settings_file(Os::Linux, &moved),
        Some(PathBuf::from("/cfg/claude/settings.json"))
    );
    let windows = FakeSystem::default().env("USERPROFILE", r"C:\Users\me");
    assert_eq!(
        settings_file(Os::Windows, &windows),
        Some(
            PathBuf::from(r"C:\Users\me")
                .join(".claude")
                .join("settings.json")
        )
    );
    assert_eq!(settings_file(Os::Mac, &FakeSystem::default()), None);
}

#[test]
fn commands_run_the_program_only_while_it_is_there_but_stay_bare_on_windows() {
    assert_eq!(
        command(Os::Mac, CLI, HOOK_ARG),
        "[ ! -x '/Applications/Tool Crab.app/Contents/MacOS/toolcrab' ] || \
         exec '/Applications/Tool Crab.app/Contents/MacOS/toolcrab' claude-hook"
    );
    assert_eq!(
        command(Os::Linux, "/opt/toolcrab", STATUS_LINE_ARG),
        "[ ! -x /opt/toolcrab ] || exec /opt/toolcrab claude-status-line"
    );
    assert_eq!(
        command(
            Os::Windows,
            r"C:\Users\Jo Ann\AppData\Local\Toolcrab\toolcrab.exe",
            HOOK_ARG
        ),
        "'C:/Users/Jo Ann/AppData/Local/Toolcrab/toolcrab.exe' claude-hook"
    );
    assert_eq!(
        command(Os::Windows, r"C:\Tools\toolcrab.exe", HOOK_ARG),
        "C:/Tools/toolcrab.exe claude-hook"
    );
    assert_eq!(
        command(Os::Windows, r"C:\it's\toolcrab.exe", STATUS_LINE_ARG),
        r"'C:/it'\''s/toolcrab.exe' claude-status-line"
    );
    assert_eq!(
        command(Os::Mac, "/a/it's/toolcrab", HOOK_ARG),
        r"[ ! -x '/a/it'\''s/toolcrab' ] || exec '/a/it'\''s/toolcrab' claude-hook"
    );
    for os in [Os::Mac, Os::Linux, Os::Windows] {
        for arg in [HOOK_ARG, STATUS_LINE_ARG] {
            assert!(is_ours(&command(os, CLI, arg), arg), "{os:?} {arg}");
        }
    }
}

/// Runs `line` through `sh` as Claude Code does, with `input` on stdin: its exit code and output.
#[cfg(unix)]
fn run_sh(line: &str, input: &str) -> (i32, String) {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new("sh")
        .args(["-c", line])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("sh runs");
    let mut stdin = child.stdin.take().unwrap();
    // A program that exits without reading its input (a missing one) closes the pipe first.
    match stdin.write_all(input.as_bytes()) {
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => {}
        written => written.unwrap(),
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    let text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    (out.status.code().unwrap_or(-1), text)
}

#[cfg(unix)]
#[test]
fn a_missing_program_does_nothing_and_a_present_one_keeps_its_input_and_exit_code() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!(
        "toolcrab bridge it's {}-{}",
        std::process::id(),
        std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let program = dir.join("toolcrab");
    let cli = program.to_str().unwrap();
    for arg in [HOOK_ARG, STATUS_LINE_ARG] {
        let line = command(Os::Mac, cli, arg);
        assert_eq!(run_sh(&line, "{}"), (0, String::new()), "missing: {line}");
    }

    std::fs::write(&program, "#!/bin/sh\necho \"$1 $(cat)\"\nexit 3\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        run_sh(&command(Os::Mac, cli, HOOK_ARG), "{\"a\":1}"),
        (3, "claude-hook {\"a\":1}\n".into()),
        "runs it with stdin and keeps its exit code"
    );
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        run_sh(&command(Os::Mac, cli, STATUS_LINE_ARG), "{}"),
        (0, String::new()),
        "a file that cannot run is skipped as well"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// What 0.2.1 wrote: the bare `cli arg`, without the check for a missing program.
fn bare(cli: &str, arg: &str) -> String {
    format!(
        "{} {arg}",
        crate::settings_window::agent_rows::shell_quoted(cli)
    )
}

/// The bridge as 0.2.1 installed it for `cli`, beside the user's `before`.
fn bare_install(before: &str, cli: &str) -> String {
    let after = install_text(Some(before), cli).change.after;
    let mut value = json(&after);
    value["statusLine"]["command"] = bare(cli, STATUS_LINE_ARG).into();
    for event in EVENTS {
        for group in value["hooks"][event].as_array_mut().unwrap() {
            for hook in group["hooks"].as_array_mut().unwrap() {
                if hook["command"] == command(Os::Mac, cli, HOOK_ARG) {
                    hook["command"] = bare(cli, HOOK_ARG).into();
                }
            }
        }
    }
    serde_json::to_string_pretty(&value).unwrap()
}

#[test]
fn the_bare_form_of_0_2_1_stays_on_and_an_install_upgrades_it_in_place() {
    let theirs = serde_json::json!({"hooks": [{"type": "command", "command": "echo hi"}]});
    let before = serde_json::json!({"model": "opus", "hooks": {"SessionStart": [theirs]}});
    let old = bare_install(&before.to_string(), CLI);
    assert!(!old.contains("exec"), "{old}");
    let found = status(&path(), Some(&old), Os::Mac, CLI).unwrap();
    assert_eq!(found.bridge, Bridge::On, "connected as before the update");
    assert!(
        !found.own_status_line,
        "the bare line is ours, not the user's"
    );
    let shown = crate::agent_hub::usage::usage(crate::agent_hub::usage::Inputs {
        found: Some(&Ok(found)),
        working: false,
        error: None,
        preview: None,
        live: &crate::agent_hub::claude::Live::default(),
        now: 0,
        offset: 0,
    })
    .unwrap();
    assert_eq!(
        shown.show,
        crate::agent_hub::usage::Show::Waiting,
        "the bars' place, no Update offer"
    );

    let plan = install_text(Some(&old), CLI);
    assert_eq!(
        plan.keep, None,
        "the user's saved status line is not overwritten"
    );
    assert_eq!(bridge(&plan.change.after, CLI), Bridge::On);
    let value = json(&plan.change.after);
    assert_eq!(
        value["statusLine"]["command"],
        command(Os::Mac, CLI, STATUS_LINE_ARG)
    );
    assert_eq!(value["model"], "opus");
    let start = value["hooks"]["SessionStart"].as_array().unwrap();
    assert_eq!(start.len(), 2, "upgraded, not added beside: {start:?}");
    assert_eq!(start[0], theirs, "theirs stays first");
    assert!(
        is_ours(
            value["statusLine"]["command"].as_str().unwrap(),
            STATUS_LINE_ARG
        ),
        "0.2.1's recogniser still takes the new form as ours"
    );
    for event in EVENTS {
        let groups = value["hooks"][event].as_array().unwrap();
        let ours: Vec<_> = groups
            .iter()
            .filter(|group| group["hooks"][0]["command"] != "echo hi")
            .collect();
        assert_eq!(ours.len(), 1, "{event}");
        assert_eq!(
            ours[0]["hooks"][0]["command"],
            command(Os::Mac, CLI, HOOK_ARG),
            "{event}"
        );
    }
    assert_eq!(
        plan_install(&path(), Some(plan.change.after), Os::Mac, CLI).unwrap(),
        None,
        "an upgraded bridge is not rewritten again"
    );
}

#[test]
fn windows_writes_the_bare_form_of_0_2_1_and_rewrites_only_a_guarded_one() {
    let windows = r"C:\Users\Jo Ann\Toolcrab\toolcrab.exe";
    let install = |before: &str| {
        plan_install(&path(), Some(before.into()), Os::Windows, windows)
            .unwrap()
            .map(|plan| plan.change.after)
    };
    let written = install("{}").expect("installs");
    assert!(
        written.contains("\"'C:/Users/Jo Ann/Toolcrab/toolcrab.exe' claude-hook\""),
        "{written}"
    );
    assert!(!written.contains("exec"), "{written}");
    let found = status(&path(), Some(&written), Os::Windows, windows).unwrap();
    assert_eq!(found.bridge, Bridge::On, "0.2.1's entries are current");
    assert_eq!(install(&written), None, "nothing is rewritten");

    let guarded = [STATUS_LINE_ARG, HOOK_ARG]
        .iter()
        .fold(written.clone(), |text, arg| {
            let path = "'C:/Users/Jo Ann/Toolcrab/toolcrab.exe'";
            text.replace(
                &bare_command(Os::Windows, windows, arg),
                &format!("[ ! -x {path} ] || exec {path} {arg}"),
            )
        });
    assert!(guarded.contains("exec"), "{guarded}");
    assert_eq!(
        status(&path(), Some(&guarded), Os::Windows, windows)
            .unwrap()
            .bridge,
        Bridge::Stale,
        "a dev build's guarded form"
    );
    assert_eq!(install(&guarded).as_deref(), Some(written.as_str()));
    assert_eq!(json(&remove_text(&guarded, None).unwrap()), json("{}"));
}

#[test]
fn the_bare_form_of_0_2_1_is_removed_with_the_users_status_line_put_back() {
    let before = "{\"statusLine\": {\"type\": \"command\", \"command\": \"~/line.sh\"}}";
    let kept = install_text(Some(before), CLI).keep.flatten().unwrap();
    let old = bare_install(before, CLI);
    let removed = remove_text(&old, Some(&kept)).expect("removes");
    assert_eq!(json(&removed), json(before));
    assert_eq!(bridge(&removed, CLI), Bridge::Off);
    let moved = bare_install("{}", MOVED);
    assert_eq!(
        bridge(&moved, CLI),
        Bridge::Stale,
        "an old path stays stale"
    );
    assert_eq!(bridge(&moved, MOVED), Bridge::On);
    let mut mixed = json(&old);
    mixed["hooks"]["SessionEnd"][0]["hooks"][0]["command"] = bare(MOVED, HOOK_ARG).into();
    assert_eq!(
        bridge(&mixed.to_string(), CLI),
        Bridge::Stale,
        "one hook of another path"
    );
    let mut half = json(&old);
    half["hooks"]["SessionEnd"][0]["hooks"][0]["command"] = command(Os::Mac, CLI, HOOK_ARG).into();
    assert_eq!(
        bridge(&half.to_string(), CLI),
        Bridge::On,
        "either form of this path"
    );
    assert_eq!(json(&remove_text(&moved, None).unwrap()), json("{}"));
    let ours = saved_text(Some(&format!(
        "{{\"command\": {}}}",
        serde_json::to_string(&command(Os::Mac, CLI, STATUS_LINE_ARG)).unwrap()
    )));
    assert_eq!(
        saved_command(&ours),
        None,
        "never runs itself in the new form"
    );
}

#[test]
fn foreign_commands_like_ours_are_never_matched_or_touched() {
    let foreign = [
        "[ ! -x /x/other ] || exec /x/other claude-hook",
        "/x/other claude-hook",
        "/x/toolcrab claude-hook --extra",
        "/x/toolcrab claude-hook; echo done",
        "~/toolcrab-line.sh",
    ];
    for line in foreign {
        assert!(!is_ours(line, HOOK_ARG), "{line}");
        assert!(!is_ours(line, STATUS_LINE_ARG), "{line}");
        let hooks: serde_json::Map<String, serde_json::Value> = EVENTS
            .iter()
            .map(|event| {
                let group = serde_json::json!([{"hooks": [{"type": "command", "command": line}]}]);
                (event.to_string(), group)
            })
            .collect();
        let text = serde_json::json!({
            "statusLine": {"type": "command", "command": line},
            "hooks": hooks,
        })
        .to_string();
        let found = status(&path(), Some(&text), Os::Mac, CLI).unwrap();
        assert_eq!(found.bridge, Bridge::Off, "{line}");
        assert!(found.own_status_line, "{line}");
        assert_eq!(remove_text(&text, None), None, "{line}");
        let plan = install_text(Some(&text), CLI);
        let after = json(&plan.change.after);
        assert_eq!(after["hooks"]["SessionEnd"][0]["hooks"][0]["command"], line);
        assert_eq!(after["hooks"]["SessionEnd"].as_array().unwrap().len(), 2);
        assert!(
            plan.keep
                .flatten()
                .unwrap()
                .contains(&serde_json::to_string(line).unwrap())
        );
    }
}

#[test]
fn ours_is_a_toolcrab_program_running_our_subcommand() {
    assert!(is_ours("/x/toolcrab claude-hook", HOOK_ARG));
    assert!(is_ours("'C:/x/Toolcrab.exe' claude-hook", HOOK_ARG));
    assert!(!is_ours("/x/toolcrab claude-status-line", HOOK_ARG));
    assert!(!is_ours("/x/other claude-hook", HOOK_ARG));
    assert!(!is_ours("toolcrabclaude-hook", HOOK_ARG));
    assert!(!is_ours("", HOOK_ARG));
}

#[test]
fn no_file_gets_a_new_one_with_only_the_bridge() {
    let plan = install_text(None, CLI);
    assert_eq!(plan.keep, Some(None), "no status line to keep");
    assert_eq!(plan.change.after, preview(Os::Mac, CLI));
    let value = json(&plan.change.after);
    assert_eq!(
        value["statusLine"],
        serde_json::json!({"type": "command", "command": command(Os::Mac, CLI, STATUS_LINE_ARG)})
    );
    for event in EVENTS {
        assert_eq!(
            value["hooks"][event],
            serde_json::json!([{"hooks": [{"type": "command", "command": command(Os::Mac, CLI, HOOK_ARG)}]}]),
            "{event}"
        );
    }
    assert_eq!(bridge(&plan.change.after, CLI), Bridge::On);
}

#[test]
fn a_blank_or_empty_object_file_gets_the_bridge() {
    assert_eq!(after_install(Some("  \n")), preview(Os::Mac, CLI));
    let after = after_install(Some("{}"));
    assert_eq!(json(&after), json(&preview(Os::Mac, CLI)));
    assert_eq!(bridge(&after, CLI), Bridge::On);
}

#[test]
fn other_keys_and_their_bytes_stay() {
    let before = "{\n  \"model\": \"opus\",\n  // mine\n  \"env\": {\"A\": \"1\"}\n}\n";
    let after = after_install(Some(before));
    assert!(
        after.starts_with("{\n  \"model\": \"opus\",\n  // mine\n  \"env\": {\"A\": \"1\"},\n"),
        "{after}"
    );
    assert!(
        after.contains("\n  \"statusLine\": {\n    \"type\": \"command\","),
        "{after}"
    );
    let removed = remove_text(&after, None).expect("removes");
    assert_eq!(removed, before, "removal leaves no trace");
}

#[test]
fn the_users_status_line_is_kept_and_restored_byte_for_byte() {
    let before = "{\n  \"statusLine\": {\n    \"type\": \"command\",\n    \"command\": \"~/bin/line.sh\",\n    \"padding\": 2\n  }\n}\n";
    let plan = install_text(Some(before), CLI);
    let kept = "{\n    \"type\": \"command\",\n    \"command\": \"~/bin/line.sh\",\n    \"padding\": 2\n  }";
    assert_eq!(plan.keep, Some(Some(kept.to_string())));
    let line = json(&plan.change.after)["statusLine"].clone();
    assert_eq!(line["command"], command(Os::Mac, CLI, STATUS_LINE_ARG));
    assert_eq!(line["padding"], 2, "only the command is replaced");
    assert!(
        status(&path(), Some(before), Os::Mac, CLI)
            .unwrap()
            .own_status_line
    );
    assert!(
        !status(&path(), Some(&plan.change.after), Os::Mac, CLI)
            .unwrap()
            .own_status_line
    );

    let saved = saved_text(Some(kept));
    assert_eq!(saved_command(&saved).as_deref(), Some("~/bin/line.sh"));
    let restored = remove_text(&plan.change.after, previous(&saved).unwrap().as_deref());
    assert_eq!(restored.as_deref(), Some(before));
}

#[test]
fn a_status_line_without_a_command_is_replaced_whole_and_restored() {
    let before = "{\"statusLine\": \"odd\"}";
    let plan = install_text(Some(before), CLI);
    assert_eq!(plan.keep, Some(Some("\"odd\"".into())));
    assert_eq!(bridge(&plan.change.after, CLI), Bridge::On);
    assert_eq!(
        remove_text(&plan.change.after, Some("\"odd\"")).as_deref(),
        Some(before)
    );
}

#[test]
fn the_users_hooks_for_the_same_events_stay_and_ours_are_appended() {
    let theirs = "{\"hooks\": [{\"type\": \"command\", \"command\": \"echo hi\"}]}";
    let before = format!(
        "{{\n  \"hooks\": {{\n    \"SessionStart\": [\n      {theirs}\n    ],\n    \"PreToolUse\": [\n      {{\"matcher\": \"Bash\", \"hooks\": []}}\n    ]\n  }}\n}}\n"
    );
    let after = after_install(Some(&before));
    let value = json(&after);
    let start = value["hooks"]["SessionStart"].as_array().unwrap();
    assert_eq!(start.len(), 2);
    assert_eq!(start[0], json(theirs), "theirs first, untouched");
    assert_eq!(
        start[1]["hooks"][0]["command"],
        command(Os::Mac, CLI, HOOK_ARG)
    );
    assert_eq!(
        value["hooks"]["PreToolUse"],
        json("[{\"matcher\": \"Bash\", \"hooks\": []}]")
    );
    assert_eq!(value["hooks"]["SubagentStop"].as_array().unwrap().len(), 1);
    assert_eq!(bridge(&after, CLI), Bridge::On);

    let removed = remove_text(&after, None).expect("removes");
    assert_eq!(json(&removed), json(&before), "only ours go");
    assert_eq!(bridge(&removed, CLI), Bridge::Off);
    assert!(removed.contains(theirs), "their group keeps its bytes");
}

#[test]
fn installing_twice_changes_nothing() {
    let once = after_install(Some("{\"a\": 1}"));
    assert_eq!(
        plan_install(&path(), Some(once.clone()), Os::Mac, CLI).unwrap(),
        None
    );
}

#[test]
fn removing_twice_or_from_a_file_without_the_bridge_changes_nothing() {
    let once = after_install(Some("{\"a\": 1}"));
    let removed = remove_text(&once, None).expect("removes");
    assert_eq!(removed, "{\"a\": 1}");
    assert_eq!(remove_text(&removed, None), None);
    assert_eq!(plan_remove(&path(), None, None, &|_| true).unwrap(), None);
    assert_eq!(remove_text("", None), None);
}

#[test]
fn a_moved_app_is_stale_and_install_replaces_the_old_path() {
    let old = after_install(Some("{}"));
    let old = old.replace(CLI, MOVED);
    let old_quoted = old.replace(&format!("'{MOVED}'"), MOVED);
    assert_eq!(bridge(&old_quoted, CLI), Bridge::Stale);
    assert_eq!(bridge(&old_quoted, MOVED), Bridge::On);
    let plan = install_text(Some(&old_quoted), CLI);
    assert_eq!(plan.keep, None, "the saved status line stays");
    assert_eq!(bridge(&plan.change.after, CLI), Bridge::On);
    assert!(!plan.change.after.contains(MOVED), "{}", plan.change.after);
    assert_eq!(
        json(&plan.change.after)["hooks"]["SessionEnd"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "the old group is replaced, not kept beside"
    );
}

#[test]
fn a_partial_bridge_is_stale_and_install_completes_it() {
    let full = json(&after_install(Some("{}")));
    let mut partial = full.clone();
    partial["hooks"]
        .as_object_mut()
        .unwrap()
        .remove("SubagentStop");
    let text = serde_json::to_string_pretty(&partial).unwrap();
    assert_eq!(bridge(&text, CLI), Bridge::Stale);
    let after = install_text(Some(&text), CLI).change.after;
    assert_eq!(json(&after), full);
    let mut no_line = full;
    no_line.as_object_mut().unwrap().remove("statusLine");
    assert_eq!(bridge(&no_line.to_string(), CLI), Bridge::Stale);
}

#[test]
fn a_status_line_set_by_the_user_after_the_install_stays_on_removal() {
    let after = after_install(Some("{}"));
    let mut value = json(&after);
    value["statusLine"] = serde_json::json!({"type": "command", "command": "mine"});
    let text = serde_json::to_string_pretty(&value).unwrap();
    let removed = remove_text(&text, Some("{\"type\":\"command\",\"command\":\"old\"}")).unwrap();
    assert_eq!(
        json(&removed),
        serde_json::json!({"statusLine": {"type": "command", "command": "mine"}})
    );
}

/// Settings whose SessionStart group holds the user's hooks around `ours`, with odd spacing and
/// comments; an empty `ours`: without it.
fn mixed(ours: &str) -> String {
    format!(
        "{{\n  \"model\":   \"opus\", // mine\n  \"hooks\": {{\n    \"SessionStart\": [\n      {{\n        \
         \"matcher\": \"startup\",\n        \"hooks\": [\n          {{\"type\":\"command\",  \
         \"command\": \"echo hi\"}}, // first\n{ours}          {{ \"type\": \"command\", \"command\": \
         \"echo bye\" }}\n        ]\n      }},\n      /* second */ {{\"hooks\": []}}\n    ],\n    \
         \"Stop\": [ ]\n  }}\n}}\n"
    )
}

/// Toolcrab's hook for `cli` as a line of [`mixed`].
fn mixed_hook(cli: &str) -> String {
    let hook = serde_json::to_string(&command(Os::Mac, cli, HOOK_ARG)).unwrap();
    format!("          {{\"type\": \"command\", \"command\": {hook}}},\n")
}

#[test]
fn our_hook_leaves_a_group_it_shares_and_every_other_byte_stays() {
    let theirs = mixed("");
    let hook = mixed_hook(CLI);
    assert_eq!(remove_text(&mixed(&hook), None), Some(theirs.clone()));
    assert_eq!(
        remove_text(&mixed(&format!("{hook}{hook}")), None),
        Some(theirs.clone()),
        "also twice in one group"
    );
    assert_eq!(remove_text(&theirs, None), None, "a second run");

    let last = "{\"hooks\": {\"SessionEnd\": [{\"hooks\": [{\"command\": \"echo\"}, {\"command\": \"/x/toolcrab claude-hook\"}]}]}}";
    assert_eq!(
        remove_text(last, None).as_deref(),
        Some("{\"hooks\": {\"SessionEnd\": [{\"hooks\": [{\"command\": \"echo\"}]}]}}")
    );
}

#[test]
fn a_shared_group_keeps_another_existing_copys_hook() {
    let there = FakeSystem::default().program(MOVED);
    let other = mixed_hook(MOVED);
    let both = mixed(&format!("{}{other}", mixed_hook(CLI)));
    assert_eq!(remove_this_copy(&both, &there), Some(mixed(&other)));
    assert_eq!(remove_text(&both, None), Some(mixed("")));
}

#[test]
fn a_group_of_our_hooks_only_goes_whole_and_leaves_the_groups_beside_it() {
    let ours = "{\"matcher\": \"x\", \"hooks\": [{\"command\": \"/x/toolcrab claude-hook\"}, {\"command\": \"/y/toolcrab claude-hook\"}]}";
    let theirs = "{\"hooks\":  [{\"command\": \"echo\"}]}";
    let text = |groups: &str| format!("{{\"hooks\": {{\"SubagentStop\": [{groups}]}}, \"a\": 1}}");
    assert_eq!(
        remove_text(&text(&format!("{theirs} /* note */, {ours}")), None),
        Some(text(&format!("{theirs} /* note */")))
    );
    assert_eq!(
        remove_text(&text(ours), None).as_deref(),
        Some("{\"a\": 1}")
    );
}

#[test]
fn our_hook_copied_to_another_event_goes_too() {
    let text = |stop: &str| {
        format!("{{\"hooks\": {{\"Stop\": [{{\"hooks\": [{{\"command\": \"echo\"}}{stop}]}}]}}}}")
    };
    assert_eq!(
        remove_text(&text(", {\"command\": \"/x/toolcrab claude-hook\"}"), None),
        Some(text(""))
    );
}

#[test]
fn our_command_where_none_belongs_is_refused_not_left_silently() {
    let ours = "{\"command\": \"/x/toolcrab claude-hook\"}";
    for hooks in [
        format!("{{\"SessionStart\": [{ours}]}}"),
        format!("{{\"SessionStart\": [{{\"hooks\": [{ours}], \"hooks\": []}}]}}"),
        format!("{{\"SessionStart\": [{{\"hooks\": {ours}}}]}}"),
        format!("{{\"SessionStart\": {{\"hooks\": [{ours}]}}}}"),
        format!("{{\"Stop\": {ours}}}"),
        format!("[{ours}]"),
        "{\"Stop\": [{\"hooks\": [{\"command\": \"a\", \"command\": \"/x/toolcrab claude-hook\"}]}]}"
            .into(),
    ] {
        let text = format!("{{\"hooks\": {hooks}}}");
        let planned = plan_remove(&path(), Some(text), None, &|_| true);
        assert!(planned.is_err(), "{hooks}: {planned:?}");
    }
    let twice =
        "{\"statusLine\": {\"command\": \"a\", \"command\": \"/x/toolcrab claude-status-line\"}}";
    let planned = plan_remove(&path(), Some(twice.into()), None, &|_| true);
    assert!(planned.is_err(), "{planned:?}");
}

#[test]
fn a_hook_in_a_shared_group_counts_and_an_install_never_doubles_it() {
    let hook = mixed_hook(CLI);
    assert_eq!(bridge(&mixed(&hook), CLI), Bridge::Stale, "part of it");
    let mut value = json(&after_install(Some("{}")));
    let theirs = serde_json::json!({"type": "command", "command": "echo hi"});
    for event in EVENTS {
        let hooks = value["hooks"][event][0]["hooks"].as_array_mut().unwrap();
        hooks.insert(0, theirs.clone());
    }
    let shared = value.to_string();
    assert_eq!(bridge(&shared, CLI), Bridge::On);
    assert_eq!(
        plan_install(&path(), Some(shared.clone()), Os::Mac, CLI).unwrap(),
        None
    );

    let old = shared.replace(CLI, MOVED);
    assert_eq!(bridge(&old, CLI), Bridge::Stale);
    let after = install_text(Some(&old), CLI).change.after;
    assert!(!after.contains(MOVED), "{after}");
    for event in EVENTS {
        assert_eq!(
            json(&after)["hooks"][event],
            serde_json::json!([
                {"hooks": [theirs]},
                {"hooks": [{"type": "command", "command": command(Os::Mac, CLI, HOOK_ARG)}]},
            ]),
            "{event}"
        );
    }
}

#[test]
fn invalid_files_are_refused_with_their_error() {
    let errors = [
        ("{\"a\": ", "syntax"),
        ("[]", "top level"),
        ("{\"hooks\": []}", "not an object"),
        ("{\"hooks\": {\"SessionStart\": {}}}", "not a list"),
        ("{\"statusLine\": 1, \"statusLine\": 2}", "more than once"),
    ];
    for (text, want) in errors {
        let error = plan_install(&path(), Some(text.into()), Os::Mac, CLI).unwrap_err();
        assert!(error.to_string().contains(want), "{text}: {error}");
        assert!(status(&path(), Some(text), Os::Mac, CLI).is_err(), "{text}");
    }
    assert!(plan_remove(&path(), Some("{\"a\": ".into()), None, &|_| true).is_err());
}

#[test]
fn saved_text_round_trips_and_a_saved_command_never_runs_garbage() {
    assert_eq!(previous(&saved_text(None)), Ok(None));
    for line in [
        "{\"x\": \"é\"}",
        "{\n  // mine\n  \"command\": \"a \\\"b\\\"\",\n}",
    ] {
        assert_eq!(previous(&saved_text(Some(line))), Ok(Some(line.into())));
    }
    assert_eq!(saved_command("not json"), None);
    assert_eq!(saved_command(&saved_text(Some("\"odd\""))), None);
    assert_eq!(
        saved_command(&saved_text(Some("{\"command\": \"  \"}"))),
        None
    );
    let ours = format!("{{\"command\": \"{}\"}}", "/x/toolcrab claude-status-line");
    assert_eq!(
        saved_command(&saved_text(Some(&ours))),
        None,
        "never runs itself"
    );
}

#[test]
fn install_and_remove_through_the_system_keep_the_users_line() {
    let before = "{\"statusLine\": {\"type\": \"command\", \"command\": \"line.sh\"}}";
    let system = FakeSystem::default()
        .env("HOME", "/Users/me")
        .path("/Users/me/.claude")
        .file(path(), before);
    let saved = Path::new(SAVED);
    install(Os::Mac, &system, CLI, saved).unwrap();
    assert_eq!(check(Os::Mac, &system, CLI).unwrap().bridge, Bridge::On);
    let kept = system.text(saved).unwrap();
    assert_eq!(saved_command(&kept).as_deref(), Some("line.sh"));
    install(Os::Mac, &system, CLI, saved).unwrap();
    assert_eq!(
        system.text(saved).unwrap(),
        kept,
        "a second install keeps the saved line"
    );
    remove(Os::Mac, &system, saved, Owner::Any).unwrap();
    assert_eq!(system.text(&path()).unwrap(), before);
    assert_eq!(check(Os::Mac, &system, CLI).unwrap().bridge, Bridge::Off);
}

/// Claude Code's settings with the user's `line.sh` taken over by the bridge, kept in `SAVED`.
fn taken_over() -> FakeSystem {
    let system = FakeSystem::default()
        .env("HOME", "/Users/me")
        .path("/Users/me/.claude")
        .file(path(), OWN_LINE);
    install(Os::Mac, &system, CLI, Path::new(SAVED)).unwrap();
    system
}

const OWN_LINE: &str = "{\"statusLine\": {\"type\": \"command\", \"command\": \"line.sh\"}}";

#[test]
fn a_removal_that_cannot_read_the_kept_line_changes_nothing_and_names_the_file() {
    let mut system = taken_over();
    let installed = system.text(&path());
    system.unreadable.insert(SAVED.into());
    for owner in [Owner::Any, Owner::This(Path::new(CLI))] {
        let error = remove(Os::Mac, &system, Path::new(SAVED), owner).unwrap_err();
        assert!(
            matches!(&error, FileError::Unreadable { path, .. } if path == Path::new(SAVED)),
            "{error:?}"
        );
        assert_eq!(system.text(&path()), installed);
    }
    system.unreadable.clear();
    remove(Os::Mac, &system, Path::new(SAVED), Owner::Any).unwrap();
    assert_eq!(
        system.text(&path()).as_deref(),
        Some(OWN_LINE),
        "a later removal puts the line back"
    );
}

#[test]
fn a_removal_with_a_broken_kept_line_changes_nothing_and_names_the_file() {
    let whole = saved_text(Some("{\"command\": \"line.sh\"}"));
    let broken = [
        "",
        "  \n",
        "not json",
        &whole[..whole.len() - 1],
        "[]",
        "{}",
        "{\"previous\": 1}",
        "{\"previous\": {\"command\": \"line.sh\"}}",
        "{\"previous\": \"\"}",
        "{\"previous\": \"{\\\"command\\\": \"}",
        "{\"previous\": null, \"previous\": \"1\"}",
    ];
    let system = taken_over();
    let installed = system.text(&path());
    let refused = |what: &str| {
        let error = remove(Os::Mac, &system, Path::new(SAVED), Owner::Any).unwrap_err();
        assert!(error.to_string().contains(SAVED), "{what:?}: {error}");
        assert_eq!(system.text(&path()), installed, "{what:?}");
    };
    for text in broken {
        let bytes = text.as_bytes().to_vec();
        system.files.borrow_mut().insert(SAVED.into(), bytes);
        refused(text);
    }
    system
        .files
        .borrow_mut()
        .insert(SAVED.into(), vec![b'{', 0xff, b'}']);
    refused("not UTF-8");
}

#[test]
fn a_disconnect_tells_that_a_broken_kept_line_left_the_bridge() {
    let system = taken_over().file(SAVED, "not json");
    let installed = system.text(&path());
    system.replies.borrow_mut().push_back(Ok(Ran {
        code: Some(1),
        stdout: String::new(),
        stderr: "No MCP server found with name: toolcrab\n".into(),
    }));
    let claude = Detection {
        id: AgentId::ClaudeCode,
        installed: true,
        program: Some(detect::Found {
            path: "/usr/local/bin/claude".into(),
            source: detect::Source::Path,
        }),
        config: None,
        chatgpt_app: false,
    };
    let left = disconnect_with_bridge(Os::Mac, &system, &claude, Path::new(CLI), Ok(SAVED.into()));
    let Ok(Some(error)) = left else {
        panic!("{left:?}");
    };
    let shown = crate::settings_window::agent_rows::bridge_removal_text(&error);
    assert!(shown.contains(SAVED), "{shown}");
    assert_eq!(system.text(&path()), installed);
}

#[test]
fn a_removal_with_no_line_kept_takes_the_bridge_out_silently() {
    for saved in [None, Some(saved_text(None))] {
        let system = taken_over();
        system.files.borrow_mut().remove(Path::new(SAVED));
        let system = match &saved {
            Some(text) => system.file(SAVED, text),
            None => system,
        };
        let done = remove(Os::Mac, &system, Path::new(SAVED), Owner::Any);
        assert_eq!(done, Ok(()), "{saved:?}");
        assert_eq!(json(&system.text(&path()).unwrap()), json("{}"));
    }
}

#[test]
fn a_removal_that_does_not_need_the_kept_line_does_not_mind_a_broken_one() {
    let system = taken_over().file(SAVED, "not json");
    let mut value = json(&system.text(&path()).unwrap());
    value["statusLine"] = serde_json::json!({"type": "command", "command": "newer.sh"});
    let system = system.file(path(), &value.to_string());
    remove(Os::Mac, &system, Path::new(SAVED), Owner::Any).unwrap();
    assert_eq!(
        json(&system.text(&path()).unwrap()),
        serde_json::json!({"statusLine": {"type": "command", "command": "newer.sh"}}),
        "only the hooks go"
    );

    for text in [None, Some(""), Some("{}")] {
        let system = FakeSystem::default()
            .env("HOME", "/Users/me")
            .file(SAVED, "not json");
        let system = match text {
            Some(text) => system.file(path(), text),
            None => system,
        };
        let done = remove(Os::Mac, &system, Path::new(SAVED), Owner::Any);
        assert_eq!(done, Ok(()), "{text:?}");
        assert_eq!(system.text(&path()).as_deref(), text);
    }

    let system = taken_over().program(MOVED).file(SAVED, "not json");
    let theirs = system.text(&path()).unwrap().replace(CLI, MOVED);
    let system = system.file(path(), &theirs);
    let owner = Owner::This(Path::new(CLI));
    assert_eq!(remove(Os::Mac, &system, Path::new(SAVED), owner), Ok(()));
    assert_eq!(
        system.text(&path()),
        Some(theirs),
        "another copy's bridge stays"
    );
}

#[test]
fn an_unreadable_file_changes_nothing() {
    let mut system = FakeSystem::default()
        .env("HOME", "/Users/me")
        .file(path(), "{}");
    system.unreadable.insert(path());
    assert!(install(Os::Mac, &system, CLI, Path::new(SAVED)).is_err());
    assert_eq!(system.text(Path::new(SAVED)), None);
    assert_eq!(system.text(&path()).as_deref(), Some("{}"));
}

#[test]
fn the_program_is_the_last_shell_word_before_the_subcommand() {
    let windows = r"C:\Users\O'Brien\AppData\Local\Programs\Toolcrab\toolcrab.exe";
    for (line, want) in [
        (command(Os::Mac, CLI, HOOK_ARG), CLI),
        (bare(CLI, HOOK_ARG), CLI),
        (bare("/opt/toolcrab", HOOK_ARG), "/opt/toolcrab"),
        (
            command(Os::Windows, windows, HOOK_ARG),
            "C:/Users/O'Brien/AppData/Local/Programs/Toolcrab/toolcrab.exe",
        ),
        (
            format!("\"/My \\\"Apps\\\"/toolcrab\" {HOOK_ARG}"),
            "/My \"Apps\"/toolcrab",
        ),
    ] {
        assert_eq!(program(&line, HOOK_ARG).as_deref(), Some(want), "{line}");
    }
    assert_eq!(program("'/unclosed/toolcrab claude-hook", HOOK_ARG), None);
    assert_eq!(program("/a/toolcrab claude-status-line", HOOK_ARG), None);
}

/// `plan_remove` as `toolcrab disconnect-agents` (`Owner::This(CLI)`) runs it on `system`.
fn remove_this_copy(before: &str, system: &FakeSystem) -> Option<String> {
    let owner = Owner::This(Path::new(CLI));
    plan_remove(&path(), Some(before.into()), None, &|program| {
        owner.takes(Os::Mac, system, program)
    })
    .expect("plans")
    .map(|change| change.after)
}

#[test]
fn this_copys_bridge_goes_and_another_existing_copys_stays() {
    let there = FakeSystem::default().program(MOVED);
    let gone = FakeSystem::default();
    let theirs = after_install(None);
    assert_eq!(
        remove_this_copy(&theirs, &there),
        Some("{}\n".into()),
        "this copy's, though its file is not there"
    );
    let other = install_text(None, MOVED).change.after;
    assert_eq!(
        remove_this_copy(&other, &there),
        None,
        "another copy's stays"
    );
    assert_eq!(
        remove_this_copy(&bare_install("{}", MOVED), &there),
        None,
        "also in 0.2.1's bare form"
    );
    assert_eq!(remove_this_copy(&other, &gone), Some("{}\n".into()));
    assert_eq!(
        remove_text(&other, None),
        Some("{}\n".into()),
        "Disconnect takes all"
    );

    let mut split = json(&other);
    for event in EVENTS {
        split["hooks"][event][0]["hooks"][0]["command"] = command(Os::Mac, CLI, HOOK_ARG).into();
    }
    let after = remove_this_copy(&split.to_string(), &there).expect("changes");
    let after = json(&after);
    assert_eq!(
        after["statusLine"]["command"],
        command(Os::Mac, MOVED, STATUS_LINE_ARG),
        "the other copy's line stays"
    );
    assert_eq!(after.get("hooks"), None, "this copy's hooks go");
}

const MODES: [Unreadable; 2] = [Unreadable::Refuse, Unreadable::Drop];

fn remove_as(system: &FakeSystem, unreadable: Unreadable) -> Result<Removed, FileError> {
    let owner = Owner::This(Path::new(CLI));
    remove_with(Os::Mac, system, Path::new(SAVED), owner, unreadable)
}

/// [`Removed`] of this copy's hooks and `line`.
fn with_hooks(line: Line) -> Removed {
    Removed {
        line,
        hooks: true,
        other_copy: false,
    }
}

#[test]
fn both_modes_put_a_readable_line_back_byte_for_byte_and_a_second_run_finds_nothing() {
    let before = "{\n  \"statusLine\": {\n    \"command\":   \"line.sh\", // mine\n    \"padding\": 2\n  },\n  \"a\": [1,2]\n}\n";
    for mode in MODES {
        let system = FakeSystem::default()
            .env("HOME", "/Users/me")
            .path("/Users/me/.claude")
            .file(path(), before);
        install(Os::Mac, &system, CLI, Path::new(SAVED)).unwrap();
        assert_eq!(remove_as(&system, mode), Ok(with_hooks(Line::PutBack)));
        assert_eq!(system.text(&path()).as_deref(), Some(before), "{mode:?}");
        let files = system.files.borrow().clone();
        assert_eq!(remove_as(&system, mode), Ok(Removed::NOTHING), "{mode:?}");
        assert_eq!(*system.files.borrow(), files, "nothing is written");
    }
}

#[test]
fn both_modes_remove_the_line_when_none_was_kept() {
    for mode in MODES {
        for saved in [None, Some(saved_text(None))] {
            let system = taken_over();
            system.files.borrow_mut().remove(Path::new(SAVED));
            let system = match &saved {
                Some(text) => system.file(SAVED, text),
                None => system,
            };
            assert_eq!(remove_as(&system, mode), Ok(with_hooks(Line::Removed)));
            assert_eq!(system.text(&path()).as_deref(), Some("{}"), "{mode:?}");
        }
    }
}

#[test]
fn drop_takes_the_bridge_and_leaves_a_kept_file_it_cannot_read() {
    let before = "{\n  \"model\":  \"opus\", // mine\n  \"statusLine\": {\"command\": \"line.sh\"},\n  \"env\": { \"A\":\"1\" }\n}\n";
    let left = "{\n  \"model\":  \"opus\", // mine\n  \"env\": { \"A\":\"1\" }\n}\n";
    let broken: [&[u8]; 5] = [
        b"",
        b"not json",
        b"{\"previous\": \"{\\\"command\\\": \"}",
        b"{}",
        &[b'{', 0xff, b'}'],
    ];
    let bridged = || {
        let system = FakeSystem::default()
            .env("HOME", "/Users/me")
            .path("/Users/me/.claude")
            .file(path(), before);
        install(Os::Mac, &system, CLI, Path::new(SAVED)).unwrap();
        system
    };
    let dropped = |system: &FakeSystem, what: &str| {
        let installed = system.text(&path());
        let refused = remove_as(system, Unreadable::Refuse).unwrap_err();
        assert!(refused.to_string().contains(SAVED), "{what}: {refused}");
        assert_eq!(system.text(&path()), installed, "{what}");

        let done = remove_as(system, Unreadable::Drop);
        let line = Line::Dropped {
            kept: SAVED.into(),
            why: refused,
        };
        assert_eq!(done, Ok(with_hooks(line)), "{what}");
        assert_eq!(system.text(&path()).as_deref(), Some(left), "{what}");
        assert_eq!(remove_as(system, Unreadable::Drop), Ok(Removed::NOTHING));
    };
    for bytes in broken {
        let system = bridged();
        system
            .files
            .borrow_mut()
            .insert(SAVED.into(), bytes.to_vec());
        dropped(&system, &format!("{bytes:?}"));
        assert_eq!(system.files.borrow()[Path::new(SAVED)], bytes);
    }
    let mut system = bridged();
    let kept = system.text(Path::new(SAVED));
    system.unreadable.insert(SAVED.into());
    dropped(&system, "no permission");
    assert_eq!(system.text(Path::new(SAVED)), kept);
}

#[test]
fn settings_that_cannot_be_changed_stay_as_they_are_in_both_modes() {
    for mode in MODES {
        for kept in [None, Some("not json")] {
            let broken = taken_over().file(path(), "{\"statusLine\": ");
            let mut read_only = taken_over();
            read_only.read_only.insert(path());
            let mut unreadable = taken_over();
            unreadable.unreadable.insert(path());
            for system in [broken, read_only, unreadable] {
                let system = match kept {
                    Some(text) => system.file(SAVED, text),
                    None => system,
                };
                let files = system.files.borrow().clone();
                assert!(remove_as(&system, mode).is_err(), "{mode:?} {kept:?}");
                assert_eq!(*system.files.borrow(), files, "{mode:?} {kept:?}");
            }
        }
    }
}

#[test]
fn another_existing_copys_bridge_is_told_and_does_not_need_the_kept_line() {
    let system = taken_over().program(MOVED).file(SAVED, "not json");
    let theirs = system.text(&path()).unwrap().replace(CLI, MOVED);
    let system = system.file(path(), &theirs);
    let kept = Removed {
        other_copy: true,
        ..Removed::NOTHING
    };
    for mode in MODES {
        assert_eq!(remove_as(&system, mode), Ok(kept.clone()));
        assert_eq!(system.text(&path()).as_ref(), Some(&theirs));
    }
    let mut split = json(&theirs);
    split["hooks"]["SessionEnd"][0]["hooks"][0]["command"] = command(Os::Mac, CLI, HOOK_ARG).into();
    let system = system.file(path(), &split.to_string());
    let hooks = Removed {
        hooks: true,
        ..kept
    };
    assert_eq!(remove_as(&system, Unreadable::Drop), Ok(hooks));
}
