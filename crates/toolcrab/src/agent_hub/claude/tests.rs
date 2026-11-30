use serde_json::json;

use super::*;

const NOW: u64 = 1_800_000_000;

fn status(value: serde_json::Value) -> Option<Event> {
    from_status_line(value.to_string().as_bytes())
}

fn full() -> serde_json::Value {
    json!({
        "session_id": "abc",
        "cwd": "/Users/me/work/toolcrab/crates",
        "model": {"id": "claude-opus-5", "display_name": "Opus"},
        "workspace": {"current_dir": "/Users/me/work/toolcrab/crates", "project_dir": "/Users/me/work/toolcrab"},
        "context_window": {"used_percentage": 8.4},
        "rate_limits": {
            "five_hour": {"used_percentage": 23.5, "resets_at": NOW + 3600},
            "seven_day": {"used_percentage": 41.2, "resets_at": NOW + 86_400},
        },
        "transcript_path": "/Users/me/.claude/projects/x.jsonl",
    })
}

fn limit(used: f64, resets_at: u64) -> Option<Limit> {
    Some(Limit {
        used,
        resets_at: Some(resets_at),
    })
}

#[test]
fn a_full_status_keeps_only_the_folder_name() {
    assert_eq!(
        status(full()),
        Some(Event::Status {
            session: "abc".into(),
            project: Some("toolcrab".into()),
            model: Some("Opus".into()),
            context: Some(8.4),
            five_hour: limit(23.5, NOW + 3600),
            seven_day: limit(41.2, NOW + 86_400),
        })
    );
    let sent = serde_json::to_string(&status(full()).unwrap()).unwrap();
    assert!(
        !sent.contains("/Users"),
        "no path leaves the bridge: {sent}"
    );
}

#[test]
fn without_rate_limits_or_with_one_window_the_rest_is_absent() {
    let mut value = full();
    value.as_object_mut().unwrap().remove("rate_limits");
    let Some(Event::Status {
        five_hour,
        seven_day,
        ..
    }) = status(value)
    else {
        panic!("a status");
    };
    assert_eq!((five_hour, seven_day), (None, None));

    let mut value = full();
    value["rate_limits"]
        .as_object_mut()
        .unwrap()
        .remove("five_hour");
    let Some(Event::Status {
        five_hour,
        seven_day,
        ..
    }) = status(value)
    else {
        panic!("a status");
    };
    assert_eq!(five_hour, None);
    assert_eq!(seven_day, limit(41.2, NOW + 86_400));
}

#[test]
fn percents_are_clamped_and_non_numbers_dropped() {
    let mut value = full();
    value["rate_limits"]["five_hour"]["used_percentage"] = json!(140);
    value["rate_limits"]["seven_day"]["used_percentage"] = json!("41");
    value["context_window"]["used_percentage"] = json!(-3);
    let Some(Event::Status {
        five_hour,
        seven_day,
        context,
        ..
    }) = status(value)
    else {
        panic!("a status");
    };
    assert_eq!(five_hour.map(|limit| limit.used), Some(100.0));
    assert_eq!(seven_day, None, "a text is no number");
    assert_eq!(context, Some(0.0));
    assert_eq!(percent(f64::NAN), None);
    assert_eq!(percent(f64::INFINITY), None);
    assert_eq!(percent(0.0), Some(0.0));
    assert_eq!(percent(100.0), Some(100.0));
}

#[test]
fn a_missing_model_or_null_context_is_absent_and_the_id_stands_in_for_a_name() {
    let mut value = full();
    value.as_object_mut().unwrap().remove("model");
    value["context_window"]["used_percentage"] = json!(null);
    let Some(Event::Status { model, context, .. }) = status(value) else {
        panic!("a status");
    };
    assert_eq!((model, context), (None, None));
    let mut value = full();
    value["model"] = json!({"id": "claude-x"});
    let Some(Event::Status { model, .. }) = status(value) else {
        panic!("a status");
    };
    assert_eq!(model.as_deref(), Some("claude-x"));
}

#[test]
fn empty_garbage_or_no_session_gives_nothing() {
    assert_eq!(from_status_line(b""), None);
    assert_eq!(from_status_line(b"not json"), None);
    assert_eq!(from_status_line(b"[1,2]"), None);
    assert_eq!(status(json!({"model": {"display_name": "Opus"}})), None);
    assert_eq!(status(json!({"session_id": "  "})), None);
    assert_eq!(from_hook(b""), None);
    assert_eq!(from_hook(b"{"), None);
}

#[test]
fn folder_names_on_every_os() {
    assert_eq!(folder_name("/Users/me/work/app/").as_deref(), Some("app"));
    assert_eq!(folder_name(r"C:\Users\me\app").as_deref(), Some("app"));
    assert_eq!(folder_name("app").as_deref(), Some("app"));
    assert_eq!(folder_name("/"), None);
    assert_eq!(folder_name(r"C:\"), None);
    assert_eq!(folder_name(""), None);
    assert_eq!(
        folder_name(&format!("/{}", "x".repeat(500))).map(|name| name.len()),
        Some(80)
    );
}

#[test]
fn hooks_give_session_and_subagent_events() {
    let hook = |value: serde_json::Value| from_hook(value.to_string().as_bytes());
    assert_eq!(
        hook(
            json!({"hook_event_name": "SessionStart", "session_id": "s", "cwd": "/a/b", "source": "startup"})
        ),
        Some(Event::SessionStart {
            session: "s".into(),
            project: Some("b".into())
        })
    );
    assert_eq!(
        hook(json!({"hook_event_name": "SessionEnd", "session_id": "s", "reason": "other"})),
        Some(Event::SessionEnd {
            session: "s".into()
        })
    );
    assert_eq!(
        hook(
            json!({"hook_event_name": "SubagentStart", "session_id": "s", "agent_id": "a1", "agent_type": "Explore"})
        ),
        Some(Event::SubagentStart {
            session: "s".into(),
            agent: "a1".into(),
            kind: "Explore".into()
        })
    );
    assert_eq!(
        hook(
            json!({"hook_event_name": "SubagentStop", "session_id": "s", "agent_id": "a1", "agent_type": "", "last_assistant_message": "secret"})
        ),
        Some(Event::SubagentStop {
            session: "s".into(),
            agent: "a1".into()
        })
    );
    assert_eq!(
        hook(json!({"hook_event_name": "SubagentStart", "session_id": "s"})),
        None
    );
    assert_eq!(
        hook(json!({"hook_event_name": "PreToolUse", "session_id": "s"})),
        None
    );
}

#[test]
fn the_own_status_line_shows_the_parts_there_are() {
    assert_eq!(
        status_line(&status(full()).unwrap()),
        "Opus · 5h 24% · week 41%"
    );
    let mut value = full();
    value.as_object_mut().unwrap().remove("rate_limits");
    assert_eq!(status_line(&status(value).unwrap()), "Opus");
    assert_eq!(
        status_line(&status(json!({"session_id": "s"})).unwrap()),
        ""
    );
    assert_eq!(
        status_line(&Event::SessionEnd {
            session: "s".into()
        }),
        ""
    );
}

fn start(session: &str) -> Event {
    Event::SessionStart {
        session: session.into(),
        project: Some("p".into()),
    }
}

#[test]
fn sessions_start_and_end() {
    let mut live = Live::default();
    live.apply(start("a"), NOW);
    live.apply(start("b"), NOW + 1);
    assert_eq!(
        live.sessions()
            .iter()
            .map(|s| s.id.as_str())
            .collect::<Vec<_>>(),
        ["b", "a"]
    );
    live.apply(
        Event::SessionEnd {
            session: "a".into(),
        },
        NOW + 2,
    );
    assert_eq!(live.sessions().len(), 1);
    live.apply(
        Event::SessionEnd {
            session: "nobody".into(),
        },
        NOW + 3,
    );
    assert_eq!(live.sessions().len(), 1);
}

#[test]
fn a_quiet_session_expires_and_running_subagents_keep_it_longer() {
    let mut live = Live::default();
    live.apply(start("a"), NOW);
    live.apply(start("b"), NOW);
    live.apply(
        Event::SubagentStart {
            session: "b".into(),
            agent: "x".into(),
            kind: "Explore".into(),
        },
        NOW,
    );
    assert!(
        !live.expire(NOW + IDLE_SECS - 1),
        "a second before: still there"
    );
    assert!(live.expire(NOW + IDLE_SECS), "a is gone");
    assert_eq!(
        live.sessions()
            .iter()
            .map(|s| s.id.as_str())
            .collect::<Vec<_>>(),
        ["b"]
    );
    assert!(!live.expire(NOW + IDLE_WITH_SUBAGENTS_SECS - 1));
    assert!(live.expire(NOW + IDLE_WITH_SUBAGENTS_SECS));
    assert!(live.is_empty());
}

#[test]
fn subagents_count_once_and_a_stop_without_start_is_ignored() {
    let mut live = Live::default();
    let sub = |agent: &str| Event::SubagentStart {
        session: "s".into(),
        agent: agent.into(),
        kind: "Plan".into(),
    };
    live.apply(
        Event::SubagentStop {
            session: "s".into(),
            agent: "x".into(),
        },
        NOW,
    );
    assert!(live.sessions().is_empty(), "a stop makes no session");
    live.apply(sub("x"), NOW);
    live.apply(sub("x"), NOW);
    live.apply(sub("y"), NOW);
    assert_eq!(live.sessions()[0].subagents.len(), 2);
    live.apply(
        Event::SubagentStop {
            session: "s".into(),
            agent: "z".into(),
        },
        NOW,
    );
    live.apply(
        Event::SubagentStop {
            session: "s".into(),
            agent: "x".into(),
        },
        NOW,
    );
    assert_eq!(
        live.sessions()[0].subagents,
        [("y".to_string(), "Plan".to_string())]
    );
    for n in 0..100 {
        live.apply(sub(&n.to_string()), NOW);
    }
    assert_eq!(live.sessions()[0].subagents.len(), MAX_SUBAGENTS);
}

#[test]
fn the_latest_limits_win_a_missing_window_keeps_the_last_and_a_past_reset_drops_it() {
    let report = |session: &str, five: Option<Limit>, week: Option<Limit>| Event::Status {
        session: session.into(),
        project: None,
        model: None,
        context: Some(250.0),
        five_hour: five,
        seven_day: week,
    };
    let mut live = Live::default();
    live.apply(
        report("a", limit(10.0, NOW + 100), limit(50.0, NOW + 9000)),
        NOW,
    );
    live.apply(report("b", limit(12.0, NOW + 100), None), NOW + 1);
    assert_eq!(live.five_hour, limit(12.0, NOW + 100));
    assert_eq!(live.seven_day, limit(50.0, NOW + 9000), "kept");
    assert_eq!(live.sessions()[0].context, Some(100));
    live.apply(report("a", limit(90.0, NOW - 1), None), NOW + 2);
    assert_eq!(live.five_hour, None, "a reset in the past drops the window");
    live.apply(
        report(
            "a",
            Some(Limit {
                used: 5.0,
                resets_at: None,
            }),
            None,
        ),
        NOW + 3,
    );
    assert!(live.five_hour.is_some(), "without a reset time it stays");
    assert!(live.expire(NOW + 9000));
    assert_eq!(live.seven_day, None);
}

#[test]
fn sessions_are_capped_and_the_oldest_gives_way() {
    let mut live = Live::default();
    for n in 0..MAX_SESSIONS as u64 + 3 {
        live.apply(start(&n.to_string()), NOW + n);
    }
    assert_eq!(live.sessions().len(), MAX_SESSIONS);
    assert!(!live.sessions().iter().any(|s| s.id == "0"));
}

#[test]
fn reports_round_trip_through_the_ipc_arguments() {
    let event = status(full()).unwrap();
    let args = serde_json::to_value(&event).unwrap();
    assert_eq!(args["event"], "status");
    assert_eq!(serde_json::from_value::<Event>(args).unwrap(), event);
    assert!(serde_json::from_value::<Event>(json!({"event": "nope"})).is_err());
}
