use std::path::{Path, PathBuf};

use super::*;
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
    plan_remove(&path(), Some(before.into()), kept)
        .expect("plans")
        .map(|change| change.after)
}

fn bridge(text: &str, cli: &str) -> Bridge {
    status(&path(), Some(text), Os::Mac, cli).unwrap().bridge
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
fn commands_are_one_shell_word_with_forward_slashes_on_windows() {
    assert_eq!(
        command(Os::Mac, CLI, HOOK_ARG),
        "'/Applications/Tool Crab.app/Contents/MacOS/toolcrab' claude-hook"
    );
    assert_eq!(
        command(Os::Linux, "/opt/toolcrab", STATUS_LINE_ARG),
        "/opt/toolcrab claude-status-line"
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
        command(Os::Mac, "/a/it's/toolcrab", HOOK_ARG),
        r"'/a/it'\''s/toolcrab' claude-hook"
    );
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
    let restored = remove_text(&plan.change.after, saved_previous(&saved).as_deref());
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
    assert_eq!(plan_remove(&path(), None, None).unwrap(), None);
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

#[test]
fn a_group_mixing_their_hook_with_ours_counts_as_theirs() {
    let hook = command(Os::Mac, CLI, HOOK_ARG);
    let text = serde_json::json!({"hooks": {"SessionStart": [{"hooks": [
        {"type": "command", "command": "echo hi"},
        {"type": "command", "command": hook},
    ]}]}})
    .to_string();
    assert_eq!(bridge(&text, CLI), Bridge::Off);
    assert_eq!(remove_text(&text, None), None);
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
    assert!(plan_remove(&path(), Some("{\"a\": ".into()), None).is_err());
}

#[test]
fn saved_text_round_trips_and_garbage_gives_nothing() {
    assert_eq!(saved_previous(&saved_text(None)), None);
    assert_eq!(
        saved_previous(&saved_text(Some("{\"x\": \"é\"}"))).as_deref(),
        Some("{\"x\": \"é\"}")
    );
    assert_eq!(saved_previous("not json"), None);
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
    remove(Os::Mac, &system, saved).unwrap();
    assert_eq!(system.text(&path()).unwrap(), before);
    assert_eq!(check(Os::Mac, &system, CLI).unwrap().bridge, Bridge::Off);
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
