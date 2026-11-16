//! What the timer UI shows and what its quick button does. Pure, no GPUI.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use toolcrab_ui::tokens;

use crate::service::duration::format_remaining;
use crate::service::timers::{State, Timer};

pub const INPUT_PLACEHOLDER: &str = "Custom: 1h20m, 90s, 1:30… then a label";
pub const EMPTY_TEXT: &str = "No timers. Pick a preset or type a time.";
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
