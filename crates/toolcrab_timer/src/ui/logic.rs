//! What the timer UI shows and what its quick button does. Pure, no GPUI.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use toolcrab_ui::{QuickKind, QuickShape, tokens};

use crate::service::duration::format_remaining;
use crate::service::timers::{State, Timer};

pub const INPUT_PLACEHOLDER: &str = "Custom: 1h20m, 90s, 1:30… then a label";
pub const EMPTY_TEXT: &str = "No timers. Pick a preset or type a time.";
/// The timer widget without timers, and its tooltip.
pub const NO_TIMER_TEXT: &str = "No timer";
pub const NO_TIMER_TOOLTIP: &str = "Open the Timer tab";
pub const ROW_HEIGHT: f32 = 44.0;
pub const PRESET_HEIGHT: f32 = 26.0;
pub const HINT_HEIGHT: f32 = 16.0;
/// Rows shown before the list scrolls.
pub const VISIBLE_ROWS: usize = 4;

pub fn title(timer: &Timer) -> String {
    timer.label.clone().unwrap_or_else(|| "Timer".into())
}

/// The big time of a row: the time left, or "Done".
pub fn remaining_text(timer: &Timer, now: SystemTime) -> String {
    match timer.state {
        State::Done { .. } => "Done".into(),
        _ => format_remaining(timer.remaining(now)),
    }
}

/// "Done just now", "Done 3 min ago", "Done 2 h ago" for a done timer.
pub fn done_ago(timer: &Timer, now: SystemTime) -> Option<String> {
    let State::Done { ended_at } = timer.state else {
        return None;
    };
    let ended = UNIX_EPOCH + Duration::from_millis(ended_at);
    let ago = now
        .duration_since(ended)
        .unwrap_or(Duration::ZERO)
        .as_secs();
    Some(match ago {
        0..60 => "Done just now".into(),
        60..3600 => format!("Done {} min ago", ago / 60),
        _ => format!("Done {} h ago", ago / 3600),
    })
}

/// How much of the timer has passed, 0–1 (1 for a done timer).
pub fn progress(timer: &Timer, now: SystemTime) -> f32 {
    let total = timer.total().as_secs_f64();
    if total <= 0.0 || timer.is_done() {
        return 1.0;
    }
    (1.0 - timer.remaining(now).as_secs_f64() / total).clamp(0.0, 1.0) as f32
}

/// The list as a small table, for the CLI.
pub fn table(timers: &[Timer], now: SystemTime) -> String {
    if timers.is_empty() {
        return "No timers.".into();
    }
    timers
        .iter()
        .map(|timer| {
            let state = match timer.state {
                State::Running { .. } => "running",
                State::Paused { .. } => "paused",
                State::Done { .. } => "done",
            };
            format!(
                "{:>3}  {:<8} {:>8}  {}",
                timer.id,
                state,
                remaining_text(timer, now),
                title(timer)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// What a click on the quick button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickAction {
    Start,
    Pause(u32),
    Resume(u32),
}

/// The quick button's action: pause the nearest running timer, else resume the paused one
/// with the least time left, else start a timer of the default length. It never cancels.
pub fn quick_action(timers: &[Timer]) -> QuickAction {
    let running = timers
        .iter()
        .filter_map(|timer| match timer.state {
            State::Running { ends_at } => Some((ends_at, timer.id)),
            _ => None,
        })
        .min();
    if let Some((_, id)) = running {
        return QuickAction::Pause(id);
    }
    let paused = timers
        .iter()
        .filter_map(|timer| match timer.state {
            State::Paused { remaining_ms } => Some((remaining_ms, timer.id)),
            _ => None,
        })
        .min();
    match paused {
        Some((_, id)) => QuickAction::Resume(id),
        None => QuickAction::Start,
    }
}

/// The quick button's text (empty: icon only) and tooltip.
pub fn quick_text(timers: &[Timer], now: SystemTime, default: Duration) -> (String, String) {
    match quick_action(timers) {
        QuickAction::Start => (
            String::new(),
            format!("Start a {} timer", format_remaining(default)),
        ),
        QuickAction::Pause(id) | QuickAction::Resume(id) => {
            let timer = timers.iter().find(|timer| timer.id == id).expect("listed");
            let verb = if timer.is_running() {
                "Pause"
            } else {
                "Resume"
            };
            (
                remaining_text(timer, now),
                format!(
                    "{verb} “{}” ({} left)",
                    title(timer),
                    remaining_text(timer, now)
                ),
            )
        }
    }
}

/// Room for "23:59:59" in monospaced digits, the icon and the padding: the quick button never
/// changes width.
pub fn quick_width() -> f32 {
    8.0 * tokens::QUICK_CHAR_WIDTH + 14.0 + 2.0 * tokens::QUICK_GAP + 4.0
}

/// The quick item's width while `timers` exist: the time and two buttons, else the button alone.
pub fn quick_item_width(timers: usize) -> f32 {
    match timers {
        0 => quick_width(),
        _ => quick_width() + 2.0 * (tokens::QUICK_GAP + tokens::QUICK_TOGGLE_WIDTH),
    }
}

/// The quick item's shape while `timers` exist: a group, else a toggle-like button.
pub fn quick_item_shape(timers: usize) -> QuickShape {
    QuickShape {
        kind: match timers {
            0 => QuickKind::Toggle,
            _ => QuickKind::Group,
        },
        width: quick_item_width(timers),
    }
}

/// What the quick group shows for the nearest timer: its time and the buttons beside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickGroup {
    pub id: u32,
    /// The time left, or "Done".
    pub text: String,
    /// The label (when set), the time left and how many other timers run.
    pub tooltip: String,
    /// Pause or resume; `None` for a done timer.
    pub toggle: Option<QuickAction>,
    /// Cancel, or dismiss for a done timer.
    pub close: QuickClose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickClose {
    Cancel,
    Dismiss,
}

/// The group's timer: the nearest running one, else the paused one with the least time left,
/// else the done one that ended last; `None` without timers.
pub fn quick_group(timers: &[Timer], now: SystemTime) -> Option<QuickGroup> {
    let id = match quick_action(timers) {
        QuickAction::Pause(id) | QuickAction::Resume(id) => id,
        QuickAction::Start => {
            timers
                .iter()
                .filter_map(|timer| match timer.state {
                    State::Done { ended_at } => Some((ended_at, timer.id)),
                    _ => None,
                })
                .max()?
                .1
        }
    };
    let timer = timers.iter().find(|timer| timer.id == id)?;
    let text = remaining_text(timer, now);
    let others = timers
        .iter()
        .filter(|other| other.id != id && other.is_running())
        .count();
    let mut tooltip = match (&timer.label, timer.is_done()) {
        (Some(label), true) => format!("“{label}” is done"),
        (None, true) => "Timer done".into(),
        (Some(label), false) => format!("“{label}”, {text} left"),
        (None, false) => format!("{text} left"),
    };
    match others {
        0 => {}
        1 => tooltip.push_str("; 1 other timer running"),
        others => tooltip.push_str(&format!("; {others} other timers running")),
    }
    let (toggle, close) = match timer.state {
        State::Running { .. } => (Some(QuickAction::Pause(id)), QuickClose::Cancel),
        State::Paused { .. } => (Some(QuickAction::Resume(id)), QuickClose::Cancel),
        State::Done { .. } => (None, QuickClose::Dismiss),
    };
    Some(QuickGroup {
        id,
        text,
        tooltip,
        toggle,
        close,
    })
}

/// The section's height: presets, the input (and its hint), then the rows up to
/// `VISIBLE_ROWS` (more scroll) or the empty text.
pub fn section_height(rows: usize, hint: bool) -> f32 {
    let list = match rows {
        0 => tokens::EMPTY_STATE_HEIGHT,
        rows => rows.min(VISIBLE_ROWS) as f32 * (ROW_HEIGHT + tokens::ROW_GAP),
    };
    PRESET_HEIGHT
        + tokens::GAP
        + tokens::SEARCH_HEIGHT
        + if hint { HINT_HEIGHT } else { 0.0 }
        + tokens::GAP
        + list
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::timers::Timers;
    use crate::service::timers::tests::at;

    fn timers() -> Timers {
        let mut timers = Timers::default();
        timers
            .start(Duration::from_secs(600), Some("tea".into()), at(0))
            .unwrap();
        timers.start(Duration::from_secs(60), None, at(0)).unwrap();
        timers
    }

    #[test]
    fn rows_show_title_time_progress_and_age() {
        let mut timers = timers();
        let now = at(30);
        let list = timers.sorted(now);
        assert_eq!(
            (title(&list[0]), remaining_text(&list[0], now)),
            ("Timer".into(), "0:30".into())
        );
        assert_eq!(progress(&list[0], now), 0.5);
        assert_eq!(title(&list[1]), "tea");
        timers.refresh(at(60));
        let done = timers.get(2).unwrap().clone();
        assert_eq!(remaining_text(&done, at(60)), "Done");
        assert_eq!(progress(&done, at(60)), 1.0);
        assert_eq!(done_ago(&done, at(60)).as_deref(), Some("Done just now"));
        assert_eq!(
            done_ago(&done, at(60 + 59)).as_deref(),
            Some("Done just now")
        );
        assert_eq!(
            done_ago(&done, at(60 + 60)).as_deref(),
            Some("Done 1 min ago")
        );
        assert_eq!(
            done_ago(&done, at(60 + 3600)).as_deref(),
            Some("Done 1 h ago")
        );
        assert_eq!(
            done_ago(&done, at(0)).as_deref(),
            Some("Done just now"),
            "the clock went back"
        );
        assert_eq!(done_ago(&list[1], now), None, "a running timer");
    }

    #[test]
    fn the_quick_button_pauses_then_resumes_then_starts_and_never_cancels() {
        let mut timers = timers();
        let default = Duration::from_secs(25 * 60);
        assert_eq!(
            quick_action(&timers.timers),
            QuickAction::Pause(2),
            "the nearest"
        );
        let (text, tooltip) = quick_text(&timers.timers, at(0), default);
        assert_eq!(text, "1:00");
        assert_eq!(tooltip, "Pause “Timer” (1:00 left)");
        timers.pause(2, at(0)).unwrap();
        assert_eq!(
            quick_action(&timers.timers),
            QuickAction::Pause(1),
            "the other one runs"
        );
        timers.pause(1, at(0)).unwrap();
        assert_eq!(
            quick_action(&timers.timers),
            QuickAction::Resume(2),
            "least time left"
        );
        assert!(
            quick_text(&timers.timers, at(0), default)
                .1
                .starts_with("Resume")
        );
        timers.cancel(1).unwrap();
        timers.cancel(2).unwrap();
        assert_eq!(quick_action(&timers.timers), QuickAction::Start);
        assert_eq!(
            quick_text(&[], at(0), default),
            (String::new(), "Start a 25:00 timer".into())
        );
        assert!(quick_width() >= 8.0 * tokens::QUICK_CHAR_WIDTH);
    }

    #[test]
    fn the_quick_group_follows_the_nearest_timer_through_pause_and_done() {
        assert_eq!(quick_group(&[], at(0)), None, "no timers, no group");
        assert_eq!(quick_item_width(0), quick_width(), "the button alone");
        assert_eq!(
            quick_item_width(1),
            quick_width() + 2.0 * (tokens::QUICK_GAP + tokens::QUICK_TOGGLE_WIDTH)
        );
        assert_eq!(quick_item_width(5), quick_item_width(1));

        let mut timers = timers();
        let group = quick_group(&timers.timers, at(0)).unwrap();
        assert_eq!(
            (group.id, group.text.as_str(), group.toggle, group.close),
            (2, "1:00", Some(QuickAction::Pause(2)), QuickClose::Cancel)
        );
        assert_eq!(group.tooltip, "1:00 left; 1 other timer running");

        timers.pause(2, at(0)).unwrap();
        let group = quick_group(&timers.timers, at(0)).unwrap();
        assert_eq!(group.id, 1, "a running timer comes before a paused one");
        assert_eq!(
            group.tooltip, "“tea”, 10:00 left",
            "the paused one does not run"
        );

        timers.pause(1, at(0)).unwrap();
        let group = quick_group(&timers.timers, at(0)).unwrap();
        assert_eq!(
            (group.id, group.toggle),
            (2, Some(QuickAction::Resume(2))),
            "least time left"
        );

        timers.resume(2, at(0)).unwrap();
        timers.refresh(at(60));
        let group = quick_group(&timers.timers, at(60)).unwrap();
        assert_eq!(group.id, 1, "a paused timer comes before a done one");

        timers.cancel(1).unwrap();
        let group = quick_group(&timers.timers, at(60)).unwrap();
        assert_eq!(
            (group.id, group.text.as_str(), group.toggle, group.close),
            (2, "Done", None, QuickClose::Dismiss),
            "only a done timer left"
        );
        assert_eq!(group.tooltip, "Timer done");
    }

    #[test]
    fn the_quick_group_picks_the_done_timer_that_ended_last_and_counts_three_others() {
        let mut timers = Timers::default();
        timers
            .start(Duration::from_secs(10), Some("eggs".into()), at(0))
            .unwrap();
        timers.start(Duration::from_secs(20), None, at(0)).unwrap();
        timers.refresh(at(30));
        let group = quick_group(&timers.timers, at(30)).unwrap();
        assert_eq!(group.id, 2, "ended at 20 s, after the one at 10 s");
        for _ in 0..3 {
            timers
                .start(Duration::from_secs(600), None, at(30))
                .unwrap();
        }
        timers
            .start(Duration::from_secs(60), Some("tea".into()), at(30))
            .unwrap();
        let group = quick_group(&timers.timers, at(30)).unwrap();
        assert_eq!(
            group.tooltip, "“tea”, 1:00 left; 3 other timers running",
            "done timers are not counted"
        );
        let done_with_label = timers.timers.iter().find(|t| t.id == 1).unwrap().clone();
        assert_eq!(
            quick_group(&[done_with_label], at(30)).unwrap().tooltip,
            "“eggs” is done"
        );
    }

    #[test]
    fn the_table_and_the_height() {
        assert_eq!(table(&[], at(0)), "No timers.");
        let text = table(&timers().sorted(at(0)), at(0));
        assert!(
            text.lines().next().unwrap().contains("running") && text.contains("tea"),
            "{text}"
        );
        let one = section_height(1, false);
        assert_eq!(section_height(2, false), one + ROW_HEIGHT + tokens::ROW_GAP);
        assert_eq!(
            section_height(VISIBLE_ROWS + 5, false),
            section_height(VISIBLE_ROWS, false),
            "scrolls"
        );
        assert_eq!(section_height(1, true), one + HINT_HEIGHT);
        assert!(section_height(0, false) > 0.0);
    }
}
