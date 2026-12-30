//! What the timer UI shows and what its quick button does. Pure, no GPUI.

use std::time::{Duration, SystemTime};

use toolcrab_ui::{QuickKind, QuickShape, i18n, t, tn, tokens};

use crate::service::duration::{DurationError, format_remaining};
use crate::service::timers::{MAX_TIMERS, State, Timer, system_time};

pub const ROW_HEIGHT: f32 = 44.0;
pub const PRESET_HEIGHT: f32 = 26.0;
pub const HINT_HEIGHT: f32 = 16.0;
/// Rows shown before the list scrolls.
pub const VISIBLE_ROWS: usize = 4;

/// The label, or "Timer" in the user's language.
pub fn title(timer: &Timer) -> String {
    timer
        .label
        .clone()
        .unwrap_or_else(|| t!("timer.row.untitled"))
}

/// The time left, or "Done", for the commands' answers: never translated.
pub fn remaining_text(timer: &Timer, now: SystemTime) -> String {
    match timer.state {
        State::Done { .. } => "Done".into(),
        _ => format_remaining(timer.remaining(now)),
    }
}

/// The quick group's time: the time left, or "Done" in the user's language. The digits are
/// those of [`remaining_text`].
pub fn remaining_label(timer: &Timer, now: SystemTime) -> String {
    match timer.state {
        State::Done { .. } => t!("timer.row.done"),
        _ => i18n::clock(timer.remaining(now)),
    }
}

/// "Done just now", "Done 3 min ago", "Done 2 h ago" for a done timer.
pub fn done_ago(timer: &Timer, now: SystemTime) -> Option<String> {
    let State::Done { ended_at } = timer.state else {
        return None;
    };
    let ago = system_time(ended_at)
        .and_then(|ended| now.duration_since(ended).ok())
        .unwrap_or(Duration::ZERO)
        .as_secs();
    Some(t!("timer.row.done_ago", ago = i18n::ago(ago)))
}

/// The big time of a list row: the time left, or for a done timer the time it was set for,
/// which Restart starts again; the word Done is in the row's [`done_ago`] subtitle.
pub fn row_time(timer: &Timer, now: SystemTime) -> String {
    match timer.state {
        State::Done { .. } => i18n::clock(timer.total()),
        _ => i18n::clock(timer.remaining(now)),
    }
}

/// The tooltip of a row's pin button.
pub fn pin_tooltip(pinned: bool) -> String {
    if pinned {
        t!("timer.action.unpin")
    } else {
        t!("timer.action.pin")
    }
}

/// Why the section started no timer.
#[derive(Debug, PartialEq, Eq)]
pub enum Hint {
    /// The typed time is not valid.
    Time(DurationError),
    /// The list holds [`MAX_TIMERS`].
    ListFull,
}

impl Hint {
    /// The line under the input.
    pub fn text(&self) -> String {
        match self {
            Self::Time(error) => hint_text(error),
            Self::ListFull => t!("timer.hint.list_full", count = MAX_TIMERS),
        }
    }
}

/// Why the typed time was refused, as shown under the input; the commands answer with the
/// error's English `Display` instead.
pub fn hint_text(error: &DurationError) -> String {
    match error {
        DurationError::Empty => t!("timer.hint.empty"),
        DurationError::TooShort => t!("timer.hint.too_short"),
        DurationError::TooLong => t!("timer.hint.too_long"),
        DurationError::NotANumber(part) if part.is_empty() => t!("timer.hint.missing_number"),
        DurationError::NotANumber(part) => t!("timer.hint.not_a_number", text = part),
        DurationError::ClockPartTooBig(text) => t!("timer.hint.clock_part_too_big", text = text),
        DurationError::NotAClock(text) => t!("timer.hint.not_a_clock", text = text),
        DurationError::NotAUnit(unit) => t!("timer.hint.not_a_unit", unit = unit),
        DurationError::UnitOrder(text) => t!("timer.hint.unit_order", text = text),
        DurationError::NoUnitAtEnd(text) => t!("timer.hint.no_unit_at_end", text = text),
    }
}

/// How much of the timer has passed, 0–1 (1 for a done timer).
pub fn progress(timer: &Timer, now: SystemTime) -> f32 {
    1.0 - timer.left(now)
}

/// The list as a small table, for the CLI; never translated.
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
            let set_for = if timer.is_done() {
                format!(" (set for {})", format_remaining(timer.total()))
            } else {
                String::new()
            };
            format!(
                "{:>3}  {:<8} {:>8}  {}{}{}",
                timer.id,
                state,
                remaining_text(timer, now),
                timer.label.as_deref().unwrap_or("Timer"),
                set_for,
                if timer.pinned { " (pinned)" } else { "" }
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
            t!("timer.quick.start", duration = i18n::clock(default)),
        ),
        QuickAction::Pause(id) | QuickAction::Resume(id) => {
            let timer = timers.iter().find(|timer| timer.id == id).expect("listed");
            let (title, remaining) = (title(timer), remaining_label(timer, now));
            let tooltip = if timer.is_running() {
                t!("timer.quick.pause", title = title, remaining = remaining)
            } else {
                t!("timer.quick.resume", title = title, remaining = remaining)
            };
            (remaining, tooltip)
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
    let text = remaining_label(timer, now);
    let others = timers
        .iter()
        .filter(|other| other.id != id && other.is_running())
        .count();
    let tooltip = match (&timer.label, timer.is_done()) {
        (Some(label), true) => t!("timer.quick.done_named", label = label),
        (None, true) => t!("timer.quick.done"),
        (Some(label), false) => t!("timer.quick.left_named", label = label, remaining = text),
        (None, false) => t!("timer.quick.left", remaining = text),
    };
    let tooltip = match others {
        0 => tooltip,
        others => tn!("timer.quick.with_others", others as u64, tooltip = tooltip),
    };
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

/// What the quick item draws now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuickView {
    /// The single button: it starts a timer of the default length, then pauses or resumes the
    /// nearest one, its time beside the icon.
    Button,
    /// The nearest timer's time and its buttons.
    Group(QuickGroup),
    /// A muted "No timer" that opens the Timer tab.
    NoTimer,
}

/// The view of an item laid out as a group (`grouped`: a strip group or the panel's widget)
/// or as the single button. A group keeps its slot until its strip is rebuilt (the popover's
/// stays while open), so with no timer left it says so instead of an empty box.
pub fn quick_view(timers: &[Timer], now: SystemTime, grouped: bool) -> QuickView {
    if !grouped {
        return QuickView::Button;
    }
    quick_group(timers, now).map_or(QuickView::NoTimer, QuickView::Group)
}

/// The section's height: presets, the input (and its hint), then the rows up to
/// [`VISIBLE_ROWS`] (more scroll) or the empty text.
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
        let list = timers.sorted();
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
            done_ago(&done, at(60 + 3599)).as_deref(),
            Some("Done 59 min ago"),
            "the last minute before an hour"
        );
        assert_eq!(
            done_ago(&done, at(60 + 3600)).as_deref(),
            Some("Done 1 h ago")
        );
        assert_eq!(
            done_ago(&done, at(60 + 2 * 3600 + 59)).as_deref(),
            Some("Done 2 h ago")
        );
        assert_eq!(
            done_ago(&done, at(0)).as_deref(),
            Some("Done just now"),
            "the clock went back"
        );
        assert_eq!(done_ago(&list[1], now), None, "a running timer");
        let mut damaged = done;
        damaged.state = State::Done { ended_at: u64::MAX };
        assert_eq!(
            done_ago(&damaged, now).as_deref(),
            Some("Done just now"),
            "an end past what the OS clock holds"
        );
    }

    #[test]
    fn a_done_row_shows_the_time_it_was_set_for() {
        let mut timers = timers();
        timers.refresh(at(60));
        let done = timers.get(2).unwrap().clone();
        let later = at(60 + 180);
        let big = |total_ms: u64| {
            let mut timer = done.clone();
            timer.total_ms = total_ms;
            row_time(&timer, later)
        };
        assert_eq!(big(45_000), "0:45", "seconds only");
        assert_eq!(big(1_000), "0:01", "the shortest timer");
        assert_eq!(big(25 * 60_000), "25:00", "whole minutes");
        assert_eq!(big(90_500), "1:31", "a part second rounds up");
        assert_eq!(big(3_600_000 + 30 * 60_000), "1:30:00", "hours and minutes");
        assert_eq!(big(86_400_000), "24:00:00", "the longest");
        assert_eq!(big(0), "0:00", "a damaged empty timer");
        assert_eq!(
            done_ago(&done, later).as_deref(),
            Some("Done 3 min ago"),
            "the subtitle still says Done"
        );
        assert_eq!(
            remaining_label(&done, later),
            "Done",
            "the quick group keeps the word"
        );

        let tea = timers.get(1).unwrap().clone();
        assert_eq!(row_time(&tea, at(60)), "9:00", "running: the time left");
        assert_eq!(row_time(&tea, at(60)), remaining_label(&tea, at(60)));
        timers.pause(1, at(120)).unwrap();
        let paused = timers.get(1).unwrap().clone();
        assert_eq!(row_time(&paused, at(500)), "8:00", "paused: the time left");
        assert_eq!(
            row_time(&paused, at(500)),
            remaining_label(&paused, at(500))
        );
        assert_eq!(done_ago(&paused, at(500)), None);
    }

    #[test]
    fn the_table_gives_a_done_timer_the_time_it_was_set_for() {
        let mut timers = timers();
        timers.refresh(at(60));
        let mut done = timers.get(2).unwrap().clone();
        let tea = timers.get(1).unwrap().clone();
        assert_eq!(
            table(&[done.clone(), tea], at(60)),
            "  2  done         Done  Timer (set for 1:00)\n  1  running      9:00  tea"
        );
        done.pinned = true;
        done.total_ms = 3_600_000 + 5 * 60_000;
        assert_eq!(
            table(&[done], at(60)),
            "  2  done         Done  Timer (set for 1:05:00) (pinned)"
        );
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
    fn a_group_without_timers_says_no_timer_and_the_single_button_stays_a_button() {
        let mut timers = Timers::default();
        assert_eq!(
            quick_view(&[], at(0), true),
            QuickView::NoTimer,
            "never ran"
        );
        assert_eq!(
            quick_view(&[], at(0), false),
            QuickView::Button,
            "never ran"
        );

        let id = timers.start(Duration::from_secs(60), None, at(0)).unwrap();
        let view = quick_view(&timers.timers, at(0), true);
        let QuickView::Group(running) = view else {
            panic!("running: {view:?}");
        };
        assert_eq!(
            (running.text.as_str(), running.toggle, running.close),
            ("1:00", Some(QuickAction::Pause(id)), QuickClose::Cancel)
        );
        assert_eq!(quick_view(&timers.timers, at(0), false), QuickView::Button);

        timers.pause(id, at(30)).unwrap();
        let view = quick_view(&timers.timers, at(30), true);
        assert!(
            matches!(&view, QuickView::Group(group) if group.toggle == Some(QuickAction::Resume(id))),
            "paused: {view:?}"
        );

        timers.resume(id, at(30)).unwrap();
        timers.refresh(at(60));
        let view = quick_view(&timers.timers, at(60), true);
        assert!(
            matches!(&view, QuickView::Group(group)
                if group.text == "Done" && group.toggle.is_none() && group.close == QuickClose::Dismiss),
            "finished: {view:?}"
        );
        assert_eq!(quick_view(&timers.timers, at(60), false), QuickView::Button);

        timers.dismiss(id).unwrap();
        assert_eq!(
            quick_view(&timers.timers, at(60), true),
            QuickView::NoTimer,
            "dismissed: not an empty box"
        );

        let next = timers
            .start(Duration::from_secs(300), None, at(70))
            .unwrap();
        let view = quick_view(&timers.timers, at(70), true);
        assert!(
            matches!(&view, QuickView::Group(group) if group.id == next && group.text == "5:00"),
            "a new timer after the dismissal: {view:?}"
        );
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
    fn every_parse_error_has_an_english_hint_apart_from_the_command_text() {
        use DurationError::*;
        for (error, hint) in [
            (Empty, "Type a duration, such as 25, 10m, 1h20m or 1:30."),
            (TooShort, "A timer needs at least 1 second."),
            (TooLong, "A timer can run at most 24 hours."),
            (
                NotANumber(String::new()),
                "A number is missing. Try 25, 10m or 1:30.",
            ),
            (NotANumber("x".into()), "“x” is not a whole number."),
            (
                ClockPartTooBig("1:60".into()),
                "“1:60”: minutes and seconds go up to 59.",
            ),
            (
                NotAClock("1:2:3:4".into()),
                "“1:2:3:4” is not m:ss or h:mm:ss.",
            ),
            (NotAUnit('x'), "“x” is not a unit. Use h, m or s."),
            (
                UnitOrder("1m1h".into()),
                "“1m1h”: write each unit once, hours before minutes.",
            ),
            (NoUnitAtEnd("5m5".into()), "“5m5” ends without a unit."),
        ] {
            assert_eq!(hint_text(&error), hint, "{error:?}");
            assert_ne!(error.to_string(), hint, "the command keeps its own text");
        }
    }

    #[test]
    fn the_ui_clock_reads_like_the_commands_clock() {
        for ms in [0, 1, 999, 1000, 59_001, 3_599_999, 3_600_000, 86_400_000] {
            let time = Duration::from_millis(ms);
            assert_eq!(i18n::clock(time), format_remaining(time), "{ms} ms");
        }
    }

    #[test]
    fn the_ui_texts_are_english_by_default_and_the_command_texts_always() {
        let mut timers = timers();
        timers.refresh(at(60));
        let done = timers.get(2).unwrap().clone();
        assert_eq!(remaining_label(&done, at(60)), "Done");
        assert_eq!(remaining_text(&done, at(60)), "Done");
        assert_eq!(title(&done), "Timer", "no label");
        let tea = timers.get(1).unwrap().clone();
        assert_eq!(remaining_label(&tea, at(60)), "9:00");
        assert_eq!(title(&tea), "tea");
        let text = table(&[done.clone(), tea], at(60));
        assert!(
            text.contains("done") && text.contains("Done") && text.contains("Timer"),
            "{text}"
        );
        assert_eq!(
            quick_group(&[done], at(60)).unwrap().text,
            "Done",
            "the quick group shows the UI word"
        );
    }

    #[test]
    fn the_pin_tooltip_names_the_action_for_each_state() {
        assert_eq!(pin_tooltip(false), "Pin (not removed automatically)");
        assert_eq!(pin_tooltip(true), "Unpin");
    }

    #[test]
    fn the_table_and_the_height() {
        assert_eq!(table(&[], at(0)), "No timers.");
        let text = table(&timers().sorted(), at(0));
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
