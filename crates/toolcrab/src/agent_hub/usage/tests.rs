use super::*;
use crate::agent_hub::claude::Event;

/// Friday 2027-01-15, 08:00 UTC.
const NOW: u64 = 1_800_000_000;
const HOUR: u64 = 3600;

fn found(bridge: Bridge, own_status_line: bool) -> Result<Found, String> {
    Ok(Found {
        bridge,
        own_status_line,
    })
}

fn inputs<'a>(found: Option<&'a Result<Found, String>>, live: &'a Live) -> Inputs<'a> {
    Inputs {
        found,
        working: false,
        error: None,
        preview: None,
        live,
        now: NOW,
        offset: 0,
    }
}

fn report(five: Option<(f64, u64)>, week: Option<(f64, u64)>) -> Live {
    let limit = |(used, at): (f64, u64)| Limit {
        used,
        resets_at: Some(at),
    };
    let mut live = Live::default();
    live.apply(
        Event::Status {
            session: "s".into(),
            project: Some("toolcrab".into()),
            model: Some("Opus".into()),
            context: Some(34.0),
            five_hour: five.map(limit),
            seven_day: week.map(limit),
        },
        NOW,
    );
    live
}

#[test]
fn nothing_shows_before_the_settings_were_read() {
    assert_eq!(usage(inputs(None, &Live::default())), None);
}

#[test]
fn not_installed_offers_it_and_a_stale_bridge_offers_an_update() {
    let off = found(Bridge::Off, true);
    let usage_off = usage(Inputs {
        preview: Some("{}".into()),
        ..inputs(Some(&off), &Live::default())
    })
    .unwrap();
    assert_eq!(
        usage_off.show,
        Show::Offer {
            update: false,
            keeps_own: true,
            preview: Some("{}".into())
        }
    );
    let stale = found(Bridge::Stale, false);
    let Show::Offer { update, .. } = usage(inputs(Some(&stale), &Live::default())).unwrap().show
    else {
        panic!("an offer");
    };
    assert!(update);
}

#[test]
fn an_unreadable_settings_file_offers_with_its_error_and_an_operation_error_wins() {
    let bad = Err("syntax error".to_string());
    let shown = usage(inputs(Some(&bad), &Live::default())).unwrap();
    assert_eq!(shown.error.as_deref(), Some("syntax error"));
    assert!(matches!(shown.show, Show::Offer { .. }));
    let shown = usage(Inputs {
        error: Some("cannot write"),
        working: true,
        ..inputs(Some(&bad), &Live::default())
    })
    .unwrap();
    assert_eq!(shown.error.as_deref(), Some("cannot write"));
    assert!(shown.busy);
}

#[test]
fn installed_without_a_report_waits_and_with_one_shows_bars_and_sessions() {
    let on = found(Bridge::On, false);
    assert_eq!(
        usage(inputs(Some(&on), &Live::default())).unwrap().show,
        Show::Waiting
    );
    let live = report(
        Some((23.4, NOW + 2 * HOUR + 600)),
        Some((41.6, NOW + 3 * 24 * HOUR + 6 * HOUR)),
    );
    let Show::Live { bars, sessions } = usage(inputs(Some(&on), &live)).unwrap().show else {
        panic!("live");
    };
    assert_eq!(
        bars,
        [
            Bar {
                label: "5 hours".into(),
                percent: 23,
                level: Level::Normal,
                resets: Some("resets in 2 h 10 min".into()),
            },
            Bar {
                label: "Week".into(),
                percent: 42,
                level: Level::Normal,
                resets: Some("resets Mon 14:00".into()),
            },
        ]
    );
    assert_eq!(sessions, ["toolcrab · Opus · context 34%"]);
}

#[test]
fn a_weekly_reset_within_a_day_is_relative_and_the_weekday_follows_the_offset() {
    let on = found(Bridge::On, false);
    let live = report(None, Some((10.0, NOW + 5 * HOUR)));
    let Show::Live { bars, .. } = usage(inputs(Some(&on), &live)).unwrap().show else {
        panic!("live");
    };
    assert_eq!(bars[0].resets.as_deref(), Some("resets in 5 h 0 min"));
    let live = report(None, Some((10.0, NOW + 2 * 24 * HOUR)));
    let shifted = Inputs {
        offset: -9 * 3600,
        ..inputs(Some(&on), &live)
    };
    let Show::Live { bars, .. } = usage(shifted).unwrap().show else {
        panic!("live");
    };
    assert_eq!(
        bars[0].resets.as_deref(),
        Some("resets Sat 23:00"),
        "Sunday 08:00 UTC is Saturday 23:00 at UTC−9"
    );
}

#[test]
fn the_colour_changes_at_75_and_90_percent() {
    assert_eq!(level(0), Level::Normal);
    assert_eq!(level(74), Level::Normal);
    assert_eq!(level(75), Level::Warning);
    assert_eq!(level(89), Level::Warning);
    assert_eq!(level(90), Level::Danger);
    assert_eq!(level(100), Level::Danger);
    let on = found(Bridge::On, false);
    let live = report(Some((89.5, NOW + HOUR)), Some((74.4, NOW + HOUR)));
    let Show::Live { bars, .. } = usage(inputs(Some(&on), &live)).unwrap().show else {
        panic!("live");
    };
    assert_eq!(
        (bars[0].percent, bars[0].level),
        (90, Level::Danger),
        "the shown number decides"
    );
    assert_eq!((bars[1].percent, bars[1].level), (74, Level::Normal));
}

#[test]
fn sessions_without_rate_limits_show_no_bar_and_name_subagents() {
    let on = found(Bridge::On, false);
    let mut live = Live::default();
    live.apply(
        Event::SubagentStart {
            session: "s".into(),
            agent: "a".into(),
            kind: "Explore".into(),
        },
        NOW,
    );
    live.apply(
        Event::SubagentStart {
            session: "s".into(),
            agent: "b".into(),
            kind: "Plan".into(),
        },
        NOW,
    );
    let Show::Live { bars, sessions } = usage(inputs(Some(&on), &live)).unwrap().show else {
        panic!("live");
    };
    assert!(bars.is_empty());
    assert_eq!(sessions, ["Session · 2 subagents"]);
}

#[test]
fn the_height_follows_the_block() {
    let on = found(Bridge::On, false);
    let live = report(Some((10.0, NOW + HOUR)), None);
    let shown = usage(inputs(Some(&on), &live)).unwrap();
    let waiting = usage(inputs(Some(&on), &Live::default())).unwrap();
    assert!(shown.height() > waiting.height());
    let off = found(Bridge::Off, false);
    let closed = usage(inputs(Some(&off), &Live::default())).unwrap();
    let open = usage(Inputs {
        preview: Some("a\nb\nc".into()),
        ..inputs(Some(&off), &Live::default())
    })
    .unwrap();
    assert_eq!(
        open.height(),
        closed.height() + PREVIEW_PADDING + 3.0 * PREVIEW_LINE
    );
}

#[test]
fn a_shown_tab_installs_the_bridge_once_for_a_connected_claude_code_never_after_remove() {
    let off = found(Bridge::Off, false);
    let own = found(Bridge::Off, true);
    assert!(
        auto_install(None, true, Some(&off), false, false),
        "connected, never chosen"
    );
    assert!(
        auto_install(None, true, Some(&own), false, false),
        "its own status line stays"
    );
    assert!(
        !auto_install(Some(false), true, Some(&off), false, false),
        "the user pressed Remove: never again"
    );
    assert!(
        !auto_install(Some(true), true, Some(&off), false, false),
        "installed once already: taken out by hand since, it stays out"
    );
    assert!(
        !auto_install(None, false, Some(&off), false, false),
        "not connected"
    );
    for bridge in [Bridge::On, Bridge::Stale] {
        assert!(
            !auto_install(None, true, Some(&found(bridge, false)), false, false),
            "already there ({bridge:?}): the card offers Update for a stale one"
        );
    }
    assert!(
        !auto_install(None, true, None, false, false),
        "settings not read yet"
    );
    let broken = Err("settings.json has a syntax error".to_string());
    assert!(
        !auto_install(None, true, Some(&broken), false, false),
        "a file it cannot edit"
    );
    assert!(
        !auto_install(None, true, Some(&off), true, false),
        "one runs already"
    );
    assert!(
        !auto_install(None, true, Some(&off), false, true),
        "it failed: no retry loop"
    );
}

#[test]
fn connect_installs_the_bridge_unless_the_user_turned_usage_off() {
    assert!(with_connect(None), "never chosen");
    assert!(with_connect(Some(true)));
    assert!(!with_connect(Some(false)), "Remove was pressed");
}
