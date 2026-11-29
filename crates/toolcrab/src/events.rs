//! What happened in the app, for agents that poll `events.list` with a cursor: the newest
//! `CAPACITY` events, in memory only, numbered from 1 in each run of the app. An event names
//! what happened and never carries content (no clipboard text, kind or source app).

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use gpui::{App, Entity, Global};
use serde_json::{Value, json};
use toolcrab_core::{Command, CommandError, CommandSpec, Effect, ErrorCode, validate_args};
use toolcrab_timer::service::timers::Timer;
use toolcrab_timer::ui::TimerModel;

use crate::Features;
use crate::agent_log::unix_now;

pub const LIST: &str = "events.list";
/// Events kept; the oldest goes first.
const CAPACITY: usize = 200;
/// Events `events.list` answers without a `limit`.
const DEFAULT_LIMIT: usize = 50;
/// `clipboard.changed` events are never closer than this: a change within it moves the last one.
const CLIPBOARD_GAP: Duration = Duration::from_secs(1);
const CLIPBOARD: &str = "clipboard";

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    /// The label is what `timer.list` shows of the timer.
    TimerDone {
        id: u32,
        label: Option<String>,
    },
    ClipboardChanged,
    FeatureChanged {
        feature: &'static str,
        on: bool,
    },
    /// The state is the `state` of `update.status`.
    UpdateChanged {
        state: &'static str,
    },
}

#[derive(Debug, Clone, PartialEq)]
struct Event {
    seq: u64,
    /// Seconds since the Unix epoch.
    at: u64,
    kind: Kind,
}

struct Events {
    /// This run of the app: when the ring was made, in Unix seconds.
    run: u64,
    /// Oldest first, at most `CAPACITY`.
    ring: VecDeque<Event>,
    /// The newest event's number; 0 before the first.
    last: u64,
    /// When the last `clipboard.changed` was recorded.
    clipboard_at: Option<Instant>,
    /// The newest number pushed out of the ring for room: of any event, and of one that is not
    /// `clipboard.changed`; 0 while none was.
    lost: u64,
    lost_shown: u64,
}

impl Global for Events {}

impl Default for Events {
    fn default() -> Self {
        Self {
            run: unix_now(),
            ring: VecDeque::new(),
            last: 0,
            clipboard_at: None,
            lost: 0,
            lost_shown: 0,
        }
    }
}

impl Events {
    /// Adds `kind` at `at` (Unix seconds); a `clipboard.changed` within `CLIPBOARD_GAP` of the
    /// last one (`now`) takes its place, with a new number.
    fn add(&mut self, kind: Kind, at: u64, now: Instant) {
        if kind == Kind::ClipboardChanged {
            if self
                .clipboard_at
                .is_some_and(|last| now.duration_since(last) < CLIPBOARD_GAP)
                && let Some(burst) = self
                    .ring
                    .iter()
                    .rposition(|event| event.kind == Kind::ClipboardChanged)
            {
                self.ring.remove(burst);
            }
            self.clipboard_at = Some(now);
        }
        self.last += 1;
        self.ring.push_back(Event {
            seq: self.last,
            at,
            kind,
        });
        if self.ring.len() > CAPACITY
            && let Some(gone) = self.ring.pop_front()
        {
            self.lost = gone.seq;
            if gone.kind != Kind::ClipboardChanged {
                self.lost_shown = gone.seq;
            }
        }
    }

    /// The answer of `events.list`: after `since`, else the newest; at most `limit`, oldest
    /// first; `clipboard.changed` only when `clipboard` (the caller may read the history).
    fn list(&self, since: Option<u64>, limit: usize, clipboard: bool) -> Value {
        let shown: Vec<&Event> = self
            .ring
            .iter()
            .filter(|event| clipboard || event.kind != Kind::ClipboardChanged)
            .filter(|event| since.is_none_or(|since| event.seq > since))
            .collect();
        let events = match since {
            Some(_) => &shown[..shown.len().min(limit)],
            None => &shown[shown.len().saturating_sub(limit)..],
        };
        let lost = if clipboard {
            self.lost
        } else {
            self.lost_shown
        };
        json!({
            "run": self.run,
            "next": events.last().map_or(self.last, |event| event.seq),
            "events": events.iter().copied().map(entry).collect::<Vec<_>>(),
            "missed": since.is_some_and(|since| since < lost),
        })
    }
}

fn entry(event: &Event) -> Value {
    let mut value = json!({ "seq": event.seq, "at": event.at });
    let fields = match &event.kind {
        Kind::TimerDone { id, label } => json!({ "kind": "timer.done", "id": id, "label": label }),
        Kind::ClipboardChanged => json!({ "kind": "clipboard.changed" }),
        Kind::FeatureChanged { feature, on } => {
            json!({ "kind": "feature.changed", "feature": feature, "on": on })
        }
        Kind::UpdateChanged { state } => json!({ "kind": "update.changed", "state": state }),
    };
    if let (Value::Object(value), Value::Object(fields)) = (&mut value, fields) {
        value.extend(fields);
    }
    value
}

/// The spec of `events.list`, for the command list and the MCP tools.
pub fn spec() -> CommandSpec {
    CommandSpec {
        name: LIST.into(),
        description: "List what happened in Toolcrab since a cursor. Kinds: timer.done (id, \
                      label), clipboard.changed (at most one a second, no content; only if you \
                      may read the clipboard history), feature.changed (feature, on) and \
                      update.changed (state, as update.status names it). Only \
                      the newest 200 are kept; missed is true when some after since were \
                      dropped. A different run than last time means the app restarted: start \
                      again without since."
            .into(),
        params: json!({
            "type": "object",
            "properties": {
                "since": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Only events after this; pass the last answer's next. \
                                    Leave out for the newest.",
                },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": CAPACITY,
                    "description": format!(
                        "At most this many (default {DEFAULT_LIMIT}); poll again with since = \
                         next for more."
                    ),
                },
            },
        }),
        effect: Effect::ReadOnly,
        rules: Default::default(),
    }
}

/// `events.list` for a caller that may read the clipboard history (`clipboard`) or not.
pub fn run(command: &Command, clipboard: bool, cx: &mut App) -> Result<Value, CommandError> {
    validate_args(&spec(), &command.args)
        .map_err(|message| CommandError::new(ErrorCode::InvalidArgs, message))?;
    let since = command.args["since"].as_u64();
    let limit = command.args["limit"]
        .as_u64()
        .map_or(DEFAULT_LIMIT, |limit| limit as usize);
    Ok(cx.default_global::<Events>().list(since, limit, clipboard))
}

/// Records that `feature` was turned on or off.
pub fn feature_changed(feature: &'static str, on: bool, cx: &mut App) {
    record(Kind::FeatureChanged { feature, on }, cx);
}

/// Records that the update moved to `state` (not each step of a download).
pub fn update_changed(state: &'static str, cx: &mut App) {
    record(Kind::UpdateChanged { state }, cx);
}

/// Records `timer.done` and `clipboard.changed` from the changes the timer and clipboard models
/// already bring to the main thread: a timer seen running or paused that is now done, and a
/// change of the history's entries or pins while the clipboard feature runs.
pub fn follow(cx: &mut App) {
    if let Some(model) = cx
        .try_global::<toolcrab_timer::ui::contract::TimerUi>()
        .map(|ui| ui.0.clone())
    {
        let timers =
            |model: &Entity<TimerModel>, cx: &App| model.read(cx).handle().shared().timers();
        let states = |timers: &[Timer]| -> Vec<(u32, bool)> {
            timers
                .iter()
                .map(|timer| (timer.id, timer.is_done()))
                .collect()
        };
        let mut known = states(&timers(&model, cx));
        cx.observe(&model, move |model, cx| {
            let timers = timers(&model, cx);
            let ended: Vec<Kind> = timers
                .iter()
                .filter(|timer| timer.is_done() && known.contains(&(timer.id, false)))
                .map(|timer| Kind::TimerDone {
                    id: timer.id,
                    label: timer.label.clone(),
                })
                .collect();
            known = states(&timers);
            for kind in ended {
                record(kind, cx);
            }
        })
        .detach();
    }
    if let Some(model) = cx
        .try_global::<toolcrab_clipboard::ui::contract::ClipboardUi>()
        .map(|ui| ui.0.clone())
    {
        let marks = |model: &toolcrab_clipboard::ui::ClipboardModel| -> Vec<(String, bool)> {
            model
                .entries()
                .iter()
                .map(|entry| (entry.id.clone(), entry.pinned))
                .collect()
        };
        let mut seen = marks(model.read(cx));
        cx.observe(&model, move |model, cx| {
            let now = marks(model.read(cx));
            if now == seen {
                return;
            }
            seen = now;
            if cx.global::<Features>().0.is_running(CLIPBOARD) {
                record(Kind::ClipboardChanged, cx);
            }
        })
        .detach();
    }
}

fn record(kind: Kind, cx: &mut App) {
    cx.default_global::<Events>()
        .add(kind, unix_now(), Instant::now());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feature(on: bool) -> Kind {
        Kind::FeatureChanged {
            feature: "timer",
            on,
        }
    }

    /// A ring with `count` feature events, each a second after the last.
    fn filled(count: usize) -> Events {
        let (mut events, start) = (Events::default(), Instant::now());
        for n in 0..count {
            events.add(
                feature(n % 2 == 0),
                n as u64,
                start + CLIPBOARD_GAP * n as u32,
            );
        }
        events
    }

    fn seqs(answer: &Value) -> Vec<u64> {
        answer["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|event| event["seq"].as_u64().unwrap())
            .collect()
    }

    #[test]
    fn numbers_start_at_1_and_only_go_up() {
        let events = filled(3);
        let answer = events.list(None, DEFAULT_LIMIT, true);
        assert_eq!(seqs(&answer), [1, 2, 3]);
        assert_eq!(answer["next"], 3);
        assert_eq!(answer["missed"], false);
    }

    #[test]
    fn since_and_limit_page_through_oldest_first() {
        let events = filled(10);
        let first = events.list(Some(0), 4, true);
        assert_eq!(seqs(&first), [1, 2, 3, 4]);
        assert_eq!(first["next"], 4);
        let second = events.list(first["next"].as_u64(), 4, true);
        assert_eq!(seqs(&second), [5, 6, 7, 8]);
        let rest = events.list(Some(8), 4, true);
        assert_eq!(
            (seqs(&rest), rest["next"].clone()),
            (vec![9, 10], json!(10))
        );
        let none = events.list(Some(10), 4, true);
        assert_eq!((seqs(&none), none["next"].clone()), (vec![], json!(10)));
        assert_eq!(
            seqs(&events.list(None, 3, true)),
            [8, 9, 10],
            "the newest, oldest first"
        );
    }

    #[test]
    fn the_ring_keeps_the_newest_200_and_says_when_some_were_missed() {
        let events = filled(CAPACITY + 5);
        assert_eq!(events.ring.len(), CAPACITY);
        assert_eq!(events.ring.front().unwrap().seq, 6);
        let late = events.list(Some(3), 2, true);
        assert_eq!(
            (seqs(&late), late["missed"].clone()),
            (vec![6, 7], json!(true))
        );
        assert_eq!(
            events.list(Some(5), 2, true)["missed"],
            false,
            "6 is the next one"
        );
        assert_eq!(events.list(None, 2, true)["missed"], false);
        assert_eq!(seqs(&events.list(None, CAPACITY, true)).len(), CAPACITY);
    }

    #[test]
    fn the_answer_names_the_run_and_a_cursor_past_the_newest_reads_nothing() {
        let events = filled(3);
        let answer = events.list(Some(500), DEFAULT_LIMIT, true);
        assert_eq!(seqs(&answer), Vec::<u64>::new());
        assert_eq!(answer["run"], events.run);
        assert!(events.run > 0, "the start time of this run");
        assert_eq!(answer["missed"], false);
    }

    #[test]
    fn a_clipboard_change_within_a_second_moves_the_last_one() {
        let (mut events, start) = (Events::default(), Instant::now());
        let after = |millis| start + Duration::from_millis(millis);
        for millis in [0, 10, 999] {
            events.add(Kind::ClipboardChanged, 0, after(millis));
        }
        events.add(feature(true), 0, after(999));
        for millis in [1000, 1500, 2000] {
            events.add(Kind::ClipboardChanged, 2, after(millis));
        }
        let answer = events.list(None, DEFAULT_LIMIT, true);
        assert_eq!(
            answer["events"],
            json!([
                { "seq": 4, "at": 0, "kind": "feature.changed", "feature": "timer", "on": true },
                { "seq": 7, "at": 2, "kind": "clipboard.changed" },
            ])
        );
        events.add(Kind::ClipboardChanged, 4, after(3001));
        assert_eq!(seqs(&events.list(None, DEFAULT_LIMIT, true)), [4, 7, 8]);
    }

    #[test]
    fn a_poller_learns_of_the_last_change_of_a_burst() {
        let (mut events, start) = (Events::default(), Instant::now());
        events.add(Kind::ClipboardChanged, 0, start);
        let first = events.list(Some(0), DEFAULT_LIMIT, true);
        assert_eq!(seqs(&first), [1]);
        events.add(
            Kind::ClipboardChanged,
            0,
            start + Duration::from_millis(500),
        );
        let second = events.list(first["next"].as_u64(), DEFAULT_LIMIT, true);
        assert_eq!(seqs(&second), [2]);
        assert_eq!(second["missed"], false);
    }

    #[test]
    fn clipboard_changes_only_reach_a_caller_that_may_read_the_history() {
        let (mut events, start) = (Events::default(), Instant::now());
        events.add(feature(true), 0, start);
        events.add(Kind::ClipboardChanged, 0, start);
        let kinds = |answer: &Value| -> Vec<Value> {
            answer["events"]
                .as_array()
                .unwrap()
                .iter()
                .map(|event| event["kind"].clone())
                .collect()
        };
        let hidden = events.list(Some(0), DEFAULT_LIMIT, false);
        assert_eq!(kinds(&hidden), ["feature.changed"]);
        let hidden = events.list(Some(1), DEFAULT_LIMIT, false);
        assert_eq!(
            (seqs(&hidden), hidden["next"].clone()),
            (vec![], json!(2)),
            "the cursor still moves past what it may not see"
        );
        assert_eq!(kinds(&events.list(None, 1, false)), ["feature.changed"]);
        assert_eq!(
            kinds(&events.list(Some(0), DEFAULT_LIMIT, true)),
            ["feature.changed", "clipboard.changed"]
        );
    }

    #[test]
    fn missed_counts_only_what_the_caller_may_see() {
        let (mut events, start) = (Events::default(), Instant::now());
        events.add(feature(true), 0, start);
        for n in 1..=CAPACITY as u32 {
            events.add(Kind::ClipboardChanged, 0, start + CLIPBOARD_GAP * n);
        }
        events.add(feature(false), 0, start + CLIPBOARD_GAP * 500);
        assert_eq!(
            events.ring.front().unwrap().seq,
            3,
            "1 and 2 were pushed out"
        );
        assert_eq!(events.list(Some(1), 1, true)["missed"], true);
        assert_eq!(events.list(Some(1), 1, false)["missed"], false);
        assert_eq!(events.list(Some(0), 1, false)["missed"], true);
    }

    #[test]
    fn an_empty_ring_answers_nothing_with_cursor_0() {
        let events = Events::default();
        for since in [None, Some(0), Some(7)] {
            assert_eq!(
                events.list(since, DEFAULT_LIMIT, true),
                json!({ "run": events.run, "events": [], "next": 0, "missed": false }),
                "{since:?}"
            );
        }
    }

    #[test]
    fn no_event_carries_more_than_its_kind_lists() {
        let mut events = Events::default();
        let now = Instant::now();
        for kind in [
            Kind::TimerDone {
                id: 3,
                label: Some("tea".into()),
            },
            Kind::TimerDone { id: 4, label: None },
            Kind::ClipboardChanged,
            feature(false),
            Kind::UpdateChanged { state: "ready" },
        ] {
            events.add(kind, 42, now);
        }
        let answer = events.list(None, DEFAULT_LIMIT, true);
        let mut keys = answer
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        keys.sort();
        assert_eq!(keys, ["events", "missed", "next", "run"]);
        let shapes: Vec<String> = answer["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|event| {
                let keys: Vec<&str> = event
                    .as_object()
                    .unwrap()
                    .keys()
                    .map(String::as_str)
                    .collect();
                format!("{} {}", event["kind"].as_str().unwrap(), keys.join(","))
            })
            .collect();
        assert_eq!(
            shapes,
            [
                "timer.done seq,at,kind,id,label",
                "timer.done seq,at,kind,id,label",
                "clipboard.changed seq,at,kind",
                "feature.changed seq,at,kind,feature,on",
                "update.changed seq,at,kind,state",
            ]
        );
        assert_eq!(
            answer["events"][0],
            json!({ "seq": 1, "at": 42, "kind": "timer.done", "id": 3, "label": "tea" })
        );
    }

    #[test]
    fn the_command_checks_its_arguments_and_is_an_open_read() {
        let spec = spec();
        let check = |args: Value| validate_args(&spec, &args);
        assert_eq!(check(json!({})), Ok(()));
        assert_eq!(check(json!({ "since": 0, "limit": CAPACITY })), Ok(()));
        for wrong in [
            json!({ "since": -1 }),
            json!({ "limit": 0 }),
            json!({ "limit": CAPACITY + 1 }),
            json!({ "since": "5" }),
            json!({ "limit": 2.5 }),
            json!({ "since": null }),
            json!({ "after": 1 }),
            json!([]),
        ] {
            assert!(check(wrong.clone()).is_err(), "{wrong}");
        }
        assert_eq!(spec.effect, Effect::ReadOnly);
        assert!(!spec.rules.reads_content && spec.rules.gates.is_empty());
        assert!(!spec.reads_private(&json!({})));
        let first = spec.description.split(". ").next().unwrap();
        assert!(first.chars().count() <= 60, "{first}");
        assert!(spec.description.contains(&CAPACITY.to_string()));
        assert!(
            spec.params
                .to_string()
                .contains(&format!("default {DEFAULT_LIMIT}"))
        );
        assert!(spec.params.to_string().contains("next"), "says how to poll");
        assert!(
            crate::settings_commands::app_specs()
                .iter()
                .any(|spec| spec.name == LIST),
            "listed with the app's commands"
        );
    }
}
