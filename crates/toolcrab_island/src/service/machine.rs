//! When the island peeks, opens and closes. A pure state machine: the caller feeds pointer,
//! click, key and clock events with the time, and applies the effects.

use std::time::{Duration, Instant};

use super::geometry::Place;
use super::tuning::{DEFAULT_CLOSE_DELAY, DEFAULT_OPEN_DELAY, PEEK_DELAY, TOP_CLOSE_GRACE};

/// How the island is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Closed,
    /// Slightly grown under the pointer: "you can open me".
    Peek,
    /// Open. A click outside or on the top strip, or Esc, closes it; with `close_on_leave`, so
    /// does the pointer staying away for the close delay. `by_hover`: opened by hovering, so
    /// without focus.
    Expanded {
        by_hover: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The pointer is now on the island (`true`) or off it, with the tolerance margin.
    Pointer(bool),
    /// A mouse button went down at this place.
    Press(Place),
    /// A mouse button was released.
    Release,
    Escape,
    Hotkey,
    /// The user switched to another window (a click elsewhere where no global pointer tells).
    WindowSwitch,
    /// Time passed (the caller ticks at `next_deadline`).
    Tick,
}

/// What the caller must do after a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    None,
    /// Give the island keyboard focus (opened by click or hotkey).
    Focus,
    /// Give keyboard focus back to the app the user works in.
    Unfocus,
}

/// What a mouse press does to the island.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickAction {
    /// Open with focus (a hover-opened island keeps its size and takes focus).
    Open,
    Close,
    Nothing,
}

/// What a press at `place` does in `phase`, `since_open` after the island opened (ignored
/// unless expanded). The top strip toggles; the content never closes; outside closes.
pub fn click_action(phase: Phase, place: Place, since_open: Duration) -> ClickAction {
    let settled = since_open >= TOP_CLOSE_GRACE;
    match (phase, place) {
        (Phase::Closed | Phase::Peek, Place::Outside) => ClickAction::Nothing,
        (Phase::Closed | Phase::Peek, Place::Top | Place::Content) => ClickAction::Open,
        (Phase::Expanded { .. }, Place::Outside) => ClickAction::Close,
        (Phase::Expanded { .. }, Place::Top) if settled => ClickAction::Close,
        (Phase::Expanded { by_hover: true }, Place::Top | Place::Content) => ClickAction::Open,
        (Phase::Expanded { by_hover: false }, Place::Top | Place::Content) => ClickAction::Nothing,
    }
}

#[derive(Debug, Clone)]
pub struct Machine {
    phase: Phase,
    /// The pointer is on the island.
    inside: bool,
    /// When the pointer arrived, or hover was last unblocked under it (the peek and
    /// hover-open delays run from here).
    entered_at: Option<Instant>,
    /// When the pointer left the open island (the close timer runs from here).
    left_at: Option<Instant>,
    /// When the island last went from not open to open.
    opened_at: Option<Instant>,
    /// The pointer has been on the island since it opened (an island opened by the hotkey
    /// with the pointer elsewhere waits until the pointer came and went).
    entered_since_open: bool,
    /// Close when the pointer stays away for `close_delay` (`[island] close_on_leave`).
    close_on_leave: bool,
    close_delay: Duration,
    /// A mouse button is down; the island never closes by hover meanwhile (dragging a slider).
    button_down: bool,
    /// The held button went down off the island (another app's window being dragged): hover
    /// neither peeks nor opens until it is released.
    held_from_outside: bool,
    /// False after the island closed under the pointer: hover opens it again only after the
    /// pointer left once, so Esc or a chosen entry does not reopen it at once.
    armed: bool,
    /// Whether hovering may open the island (`[island] open_on_hover`), and after how long.
    open_on_hover: bool,
    open_delay: Duration,
    /// Hovering does nothing (the tray popover is open; only one of them shows at a time).
    /// Clicks and the hotkey still open the island.
    hover_blocked: bool,
}

impl Machine {
    pub fn new(open_on_hover: bool) -> Self {
        Self {
            phase: Phase::Closed,
            inside: false,
            entered_at: None,
            left_at: None,
            opened_at: None,
            entered_since_open: false,
            close_on_leave: true,
            close_delay: DEFAULT_CLOSE_DELAY,
            button_down: false,
            held_from_outside: false,
            armed: true,
            open_on_hover,
            open_delay: DEFAULT_OPEN_DELAY,
            hover_blocked: false,
        }
    }

    /// Blocks or allows opening by hover. Blocking ends a peek; unblocking under the pointer
    /// starts the hover delays again from `now`.
    pub fn set_hover_blocked(&mut self, blocked: bool, now: Instant) {
        if self.hover_blocked && !blocked && self.inside {
            self.entered_at = Some(now);
        }
        self.hover_blocked = blocked;
        if blocked && self.phase == Phase::Peek {
            self.phase = Phase::Closed;
        }
    }

    /// Sets `[island] close_on_leave` and its delay. A running timer keeps its start, so it
    /// ends at the new delay after the pointer left.
    pub fn set_close_on_leave(&mut self, on: bool, delay: Duration) {
        self.close_on_leave = on;
        self.close_delay = delay;
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Sets `[island] open_on_hover` and its delay. A running hover keeps its start, so it
    /// opens at the new delay after the pointer arrived.
    pub fn set_open_on_hover(&mut self, on: bool, delay: Duration) {
        self.open_on_hover = on;
        self.open_delay = delay;
    }

    /// Closes from outside (an entry was chosen); like Esc.
    pub fn close(&mut self) -> Effect {
        self.close_now()
    }

    /// A mouse button that went down off the island is still held. The island then lets the
    /// pointer through, as if it were not there.
    pub fn held_from_outside(&self) -> bool {
        self.held_from_outside
    }

    /// Whether resting on the island may peek and open it now.
    fn hover_may_open(&self) -> bool {
        !self.hover_blocked && !self.held_from_outside
    }

    /// When the caller must send the next `Tick`, if a delay is running.
    pub fn next_deadline(&self) -> Option<Instant> {
        match self.phase {
            Phase::Closed if self.inside && self.armed && self.hover_may_open() => self
                .entered_at
                .map(|at| at + PEEK_DELAY.min(self.open_delay)),
            Phase::Peek if self.inside && self.open_on_hover && self.hover_may_open() => {
                self.entered_at.map(|at| at + self.open_delay)
            }
            Phase::Expanded { .. } if self.close_on_leave && !self.button_down => {
                self.left_at.map(|at| at + self.close_delay)
            }
            _ => None,
        }
    }

    /// Applies `event` at `now`.
    pub fn step(&mut self, event: Event, now: Instant) -> Effect {
        match event {
            Event::Pointer(inside) => self.pointer(inside, now),
            Event::Press(place) => {
                self.button_down = true;
                self.held_from_outside = place == Place::Outside;
                let since_open = self
                    .opened_at
                    .map_or(Duration::MAX, |at| now.saturating_duration_since(at));
                match click_action(self.phase, place, since_open) {
                    ClickAction::Open => {
                        self.open(false, now);
                        Effect::Focus
                    }
                    ClickAction::Close => self.close_now(),
                    ClickAction::Nothing => Effect::None,
                }
            }
            Event::Release => {
                self.button_down = false;
                // A drag dropped on the island does not open it; the pointer leaves first.
                if self.held_from_outside && self.inside {
                    self.armed = false;
                }
                self.held_from_outside = false;
                self.tick(now)
            }
            Event::Escape => match self.phase {
                Phase::Expanded { .. } => self.close_now(),
                _ => Effect::None,
            },
            Event::Hotkey => match self.phase {
                Phase::Expanded { .. } => self.close_now(),
                _ => {
                    // The hold may be stale (a release no watch saw); an island the user asked
                    // for takes clicks either way.
                    self.held_from_outside = false;
                    self.open(false, now);
                    Effect::Focus
                }
            },
            Event::WindowSwitch => self.window_switch(),
            Event::Tick => self.tick(now),
        }
    }

    /// Closes a peek or an open island the pointer has left; one opened elsewhere (the hotkey)
    /// stays until the pointer came and went, since taking focus may itself switch windows.
    fn window_switch(&mut self) -> Effect {
        match self.phase {
            Phase::Peek if !self.inside => self.close_now(),
            Phase::Expanded { .. } if self.left_at.is_some() => self.close_now(),
            _ => Effect::None,
        }
    }

    fn open(&mut self, by_hover: bool, now: Instant) {
        let was_open = matches!(self.phase, Phase::Expanded { .. });
        self.phase = Phase::Expanded { by_hover };
        if !was_open {
            self.entered_since_open = self.inside;
            self.opened_at = Some(now);
        }
        self.left_at = None;
    }

    fn pointer(&mut self, inside: bool, now: Instant) -> Effect {
        if inside == self.inside {
            return self.tick(now);
        }
        self.inside = inside;
        if inside {
            self.entered_at = Some(now);
            self.left_at = None;
            self.entered_since_open = true;
        } else {
            self.entered_at = None;
            self.armed = true;
            match self.phase {
                Phase::Peek => self.phase = Phase::Closed,
                Phase::Expanded { .. } if self.entered_since_open => self.left_at = Some(now),
                _ => {}
            }
        }
        self.tick(now)
    }

    fn tick(&mut self, now: Instant) -> Effect {
        let Some(due) = self.next_deadline() else {
            return Effect::None;
        };
        if now < due {
            return Effect::None;
        }
        match self.phase {
            Phase::Closed => {
                self.phase = Phase::Peek;
                // The open delay may already have passed too (a late tick).
                self.tick(now)
            }
            Phase::Peek => {
                self.open(true, now);
                Effect::None
            }
            Phase::Expanded { .. } => self.close_now(),
        }
    }

    fn close_now(&mut self) -> Effect {
        let effect = match self.phase {
            Phase::Expanded { by_hover: false } => Effect::Unfocus,
            _ => Effect::None,
        };
        self.phase = Phase::Closed;
        self.left_at = None;
        self.entered_at = None;
        if self.inside {
            self.armed = false;
        }
        effect
    }
}

/// How long until `deadline` from `now` (zero when it passed).
pub fn wait_for(deadline: Instant, now: Instant) -> Duration {
    deadline.saturating_duration_since(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    fn hovered(open_on_hover: bool) -> (Machine, Instant) {
        let mut machine = Machine::new(open_on_hover);
        let start = Instant::now();
        machine.step(Event::Pointer(true), start);
        (machine, start)
    }

    fn expanded_by_hover() -> (Machine, Instant) {
        let (mut machine, start) = hovered(true);
        machine.step(Event::Tick, start + DEFAULT_OPEN_DELAY);
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: true });
        (machine, start + DEFAULT_OPEN_DELAY)
    }

    #[test]
    fn hover_peeks_after_its_delay_not_one_moment_before() {
        let (mut machine, start) = hovered(true);
        assert_eq!(machine.next_deadline(), Some(start + PEEK_DELAY));
        machine.step(Event::Tick, start + PEEK_DELAY - MS);
        assert_eq!(machine.phase(), Phase::Closed);
        machine.step(Event::Tick, start + PEEK_DELAY);
        assert_eq!(machine.phase(), Phase::Peek);
    }

    #[test]
    fn hover_opens_after_the_total_delay_without_taking_focus() {
        let (mut machine, start) = hovered(true);
        machine.step(Event::Tick, start + PEEK_DELAY);
        assert_eq!(
            machine.step(Event::Tick, start + DEFAULT_OPEN_DELAY - MS),
            Effect::None
        );
        assert_eq!(machine.phase(), Phase::Peek);
        assert_eq!(
            machine.step(Event::Tick, start + DEFAULT_OPEN_DELAY),
            Effect::None,
            "no focus"
        );
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: true });
    }

    #[test]
    fn a_late_tick_goes_straight_to_open() {
        let (mut machine, start) = hovered(true);
        machine.step(Event::Tick, start + Duration::from_secs(1));
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: true });
    }

    #[test]
    fn leaving_before_the_delays_does_nothing_and_a_peek_closes() {
        let (mut machine, start) = hovered(true);
        machine.step(Event::Pointer(false), start + PEEK_DELAY - MS);
        machine.step(Event::Tick, start + Duration::from_secs(1));
        assert_eq!(machine.phase(), Phase::Closed);
        let (mut machine, start) = hovered(true);
        machine.step(Event::Tick, start + PEEK_DELAY);
        machine.step(Event::Pointer(false), start + PEEK_DELAY + MS);
        assert_eq!(machine.phase(), Phase::Closed, "peek ends with the hover");
    }

    #[test]
    fn without_open_on_hover_it_peeks_but_never_opens_by_hover() {
        let (mut machine, start) = hovered(false);
        machine.step(Event::Tick, start + PEEK_DELAY);
        assert_eq!(machine.phase(), Phase::Peek);
        assert_eq!(machine.next_deadline(), None);
        machine.step(Event::Tick, start + Duration::from_secs(5));
        assert_eq!(machine.phase(), Phase::Peek);
        assert_eq!(
            machine.step(Event::Press(Place::Content), start + Duration::from_secs(5)),
            Effect::Focus
        );
    }

    #[test]
    fn a_click_opens_at_once_with_focus_from_closed_or_peek() {
        let mut machine = Machine::new(true);
        let now = Instant::now();
        assert_eq!(
            machine.step(Event::Press(Place::Content), now),
            Effect::Focus
        );
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: false });
        let (mut machine, start) = hovered(true);
        machine.step(Event::Tick, start + PEEK_DELAY);
        assert_eq!(
            machine.step(Event::Press(Place::Content), start + PEEK_DELAY),
            Effect::Focus
        );
    }

    #[test]
    fn hover_open_closes_after_the_close_delay_once_the_pointer_left() {
        let (mut machine, open) = expanded_by_hover();
        let left = open + Duration::from_secs(2);
        machine.step(Event::Pointer(false), left);
        machine.step(Event::Tick, left + DEFAULT_CLOSE_DELAY - MS);
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: true });
        assert_eq!(
            machine.step(Event::Tick, left + DEFAULT_CLOSE_DELAY),
            Effect::None
        );
        assert_eq!(machine.phase(), Phase::Closed);
    }

    #[test]
    fn coming_back_in_time_keeps_it_open() {
        let (mut machine, open) = expanded_by_hover();
        machine.step(Event::Pointer(false), open);
        machine.step(Event::Pointer(true), open + DEFAULT_CLOSE_DELAY - MS);
        machine.step(Event::Tick, open + Duration::from_secs(5));
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: true });
    }

    #[test]
    fn a_held_button_keeps_a_hover_open_island_open_until_release() {
        let (mut machine, open) = expanded_by_hover();
        machine.step(Event::Press(Place::Content), open);
        // Clicking inside turns it into a click-opened island (the user engaged).
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: false });
        let (mut machine, open) = expanded_by_hover();
        machine.button_down = true; // a drag that started on a slider inside
        machine.step(Event::Pointer(false), open);
        machine.step(Event::Tick, open + Duration::from_secs(3));
        assert_eq!(
            machine.phase(),
            Phase::Expanded { by_hover: true },
            "dragging"
        );
        machine.step(Event::Release, open + Duration::from_secs(3));
        assert_eq!(
            machine.phase(),
            Phase::Closed,
            "released outside after the delay"
        );
    }

    #[test]
    fn while_the_popover_is_open_hover_does_nothing_but_a_click_opens() {
        let mut machine = Machine::new(true);
        let now = Instant::now();
        machine.set_hover_blocked(true, now);
        machine.step(Event::Pointer(true), now);
        assert_eq!(machine.next_deadline(), None);
        machine.step(Event::Tick, now + Duration::from_secs(2));
        assert_eq!(machine.phase(), Phase::Closed, "no peek, no open");
        assert_eq!(
            machine.step(Event::Press(Place::Content), now),
            Effect::Focus
        );
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: false });
        let mut machine = Machine::new(true);
        assert_eq!(
            machine.step(Event::Hotkey, now),
            Effect::Focus,
            "the hotkey too"
        );
    }

    #[test]
    fn blocking_ends_a_peek_and_unblocking_allows_hover_again() {
        let (mut machine, start) = hovered(true);
        machine.step(Event::Tick, start + PEEK_DELAY);
        assert_eq!(machine.phase(), Phase::Peek);
        machine.set_hover_blocked(true, start + PEEK_DELAY);
        assert_eq!(machine.phase(), Phase::Closed);
        machine.set_hover_blocked(false, start + PEEK_DELAY);
        let back = start + Duration::from_secs(1);
        machine.step(Event::Pointer(false), back);
        machine.step(Event::Pointer(true), back);
        machine.step(Event::Tick, back + DEFAULT_OPEN_DELAY);
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: true });
    }

    /// A press off the island, as the view sends it: the pointer is off, then the press.
    fn press_off_island(machine: &mut Machine, now: Instant) -> Effect {
        machine.step(Event::Pointer(false), now);
        machine.step(Event::Press(Place::Outside), now)
    }

    #[test]
    fn a_window_dragged_over_the_island_never_peeks_or_opens_it() {
        let mut machine = Machine::new(true);
        let start = Instant::now();
        press_off_island(&mut machine, start);
        assert!(machine.held_from_outside());
        machine.step(Event::Pointer(true), start + MS);
        assert_eq!(machine.next_deadline(), None);
        for rest in [PEEK_DELAY, DEFAULT_OPEN_DELAY, Duration::from_secs(60)] {
            machine.step(Event::Tick, start + MS + rest);
            assert_eq!(machine.phase(), Phase::Closed, "held for {rest:?}");
        }
        // Leaving and coming back during the drag re-arms hover, still without an opening.
        let back = start + Duration::from_secs(61);
        machine.step(Event::Pointer(false), back);
        machine.step(Event::Pointer(true), back);
        machine.step(Event::Tick, back + Duration::from_secs(10));
        assert_eq!(machine.phase(), Phase::Closed);
        assert!(
            machine.held_from_outside(),
            "the island lets the pointer through"
        );
    }

    #[test]
    fn a_drag_dropped_on_the_island_opens_it_only_after_the_pointer_left_and_came_back() {
        let mut machine = Machine::new(true);
        let start = Instant::now();
        press_off_island(&mut machine, start);
        machine.step(Event::Pointer(true), start + MS);
        let release = start + Duration::from_secs(2);
        machine.step(Event::Release, release);
        assert!(!machine.held_from_outside());
        assert_eq!(machine.next_deadline(), None, "resting after the drop");
        machine.step(Event::Tick, release + Duration::from_secs(10));
        assert_eq!(machine.phase(), Phase::Closed);
        let back = release + Duration::from_secs(11);
        machine.step(Event::Pointer(false), back);
        machine.step(Event::Pointer(true), back);
        machine.step(Event::Tick, back + DEFAULT_OPEN_DELAY - MS);
        assert_eq!(
            machine.phase(),
            Phase::Peek,
            "not one moment before the delay"
        );
        machine.step(Event::Tick, back + DEFAULT_OPEN_DELAY);
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: true });
    }

    #[test]
    fn a_drag_released_off_the_island_leaves_hover_as_before() {
        let mut machine = Machine::new(true);
        let start = Instant::now();
        press_off_island(&mut machine, start);
        machine.step(Event::Pointer(true), start + MS);
        machine.step(Event::Pointer(false), start + 2 * MS);
        let release = start + Duration::from_secs(1);
        machine.step(Event::Release, release);
        let enter = release + MS;
        machine.step(Event::Pointer(true), enter);
        assert_eq!(machine.next_deadline(), Some(enter + PEEK_DELAY));
        machine.step(Event::Tick, enter + DEFAULT_OPEN_DELAY);
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: true });
    }

    #[test]
    fn a_press_on_the_island_is_not_a_drag_from_outside() {
        let (mut machine, start) = hovered(true);
        assert_eq!(
            machine.step(Event::Press(Place::Top), start),
            Effect::Focus,
            "a click on the closed island opens it"
        );
        assert!(!machine.held_from_outside());
        // Dragging a card out of the open island keeps it open until the release.
        machine.step(Event::Pointer(false), start + MS);
        machine.step(Event::Tick, start + Duration::from_secs(10));
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: false });
        assert!(!machine.held_from_outside());
        // A press off the island and then one on it (a second button): the last one counts.
        let mut machine = Machine::new(true);
        press_off_island(&mut machine, start);
        machine.step(Event::Pointer(true), start + MS);
        machine.step(Event::Press(Place::Content), start + MS);
        assert!(!machine.held_from_outside());
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: false });
    }

    #[test]
    fn a_press_off_the_open_island_closes_it_and_the_drag_does_not_reopen_it() {
        let (mut machine, open) = expanded_by_hover();
        assert_eq!(press_off_island(&mut machine, open), Effect::None);
        assert_eq!(machine.phase(), Phase::Closed);
        machine.step(Event::Pointer(true), open + MS);
        machine.step(Event::Tick, open + Duration::from_secs(10));
        assert_eq!(machine.phase(), Phase::Closed);
    }

    #[test]
    fn a_stale_hold_ends_with_the_release_the_watch_reports_late() {
        // A press off the island whose release a tracking loop kept (the tray icon); the watch
        // reports it with the next move made with no button down, off the island.
        let mut machine = Machine::new(true);
        let start = Instant::now();
        press_off_island(&mut machine, start);
        let moved = start + Duration::from_secs(5);
        machine.step(Event::Release, moved);
        machine.step(Event::Pointer(false), moved);
        assert!(!machine.held_from_outside());
        let enter = moved + MS;
        machine.step(Event::Pointer(true), enter);
        assert_eq!(machine.next_deadline(), Some(enter + PEEK_DELAY));
        machine.step(Event::Tick, enter + DEFAULT_OPEN_DELAY);
        assert_eq!(
            machine.phase(),
            Phase::Expanded { by_hover: true },
            "hover opens without a click first"
        );
    }

    #[test]
    fn the_hotkey_after_a_stale_hold_opens_an_island_that_takes_clicks() {
        let mut machine = Machine::new(true);
        let start = Instant::now();
        press_off_island(&mut machine, start);
        let later = start + Duration::from_secs(30);
        assert_eq!(machine.step(Event::Hotkey, later), Effect::Focus);
        assert!(!machine.held_from_outside(), "not click-through");
        // The pointer comes to a card: a press there is a press on the open island.
        machine.step(Event::Pointer(true), later + MS);
        assert_eq!(
            machine.step(Event::Press(Place::Content), later + MS),
            Effect::None
        );
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: false });
        // Its release closes nothing and blocks nothing.
        machine.step(Event::Release, later + 2 * MS);
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: false });
        assert!(!machine.held_from_outside());
    }

    #[test]
    fn an_island_opened_during_a_drag_keeps_its_closing_rules() {
        let mut machine = Machine::new(true);
        let start = Instant::now();
        press_off_island(&mut machine, start);
        assert_eq!(machine.step(Event::Hotkey, start), Effect::Focus);
        assert!(
            !machine.held_from_outside(),
            "an island opened by the hotkey takes clicks"
        );
        machine.step(Event::Pointer(true), start + MS);
        let left = start + 2 * MS;
        machine.step(Event::Pointer(false), left);
        machine.step(Event::Tick, left + Duration::from_secs(10));
        assert_eq!(
            machine.phase(),
            Phase::Expanded { by_hover: false },
            "no close by leaving while a button is held"
        );
        assert_eq!(
            machine.step(Event::Release, left + Duration::from_secs(10)),
            Effect::Unfocus,
            "released away after the close delay"
        );
        assert_eq!(machine.phase(), Phase::Closed);
    }

    #[test]
    fn click_outside_or_escape_close_at_once() {
        let mut machine = Machine::new(true);
        let now = Instant::now();
        machine.step(Event::Pointer(true), now);
        machine.step(Event::Press(Place::Content), now);
        machine.step(Event::Release, now);
        assert_eq!(
            machine.step(Event::Press(Place::Outside), now),
            Effect::Unfocus
        );
        assert_eq!(machine.phase(), Phase::Closed);
        machine.step(Event::Press(Place::Content), now);
        assert_eq!(machine.step(Event::Escape, now), Effect::Unfocus);
        assert_eq!(machine.phase(), Phase::Closed);
    }

    /// Opened by a click on the island; the pointer then leaves at the returned time.
    fn click_open_then_leave(delay: Duration) -> (Machine, Instant) {
        let mut machine = Machine::new(true);
        machine.set_close_on_leave(true, delay);
        let now = Instant::now();
        machine.step(Event::Pointer(true), now);
        machine.step(Event::Press(Place::Content), now);
        machine.step(Event::Release, now);
        let left = now + Duration::from_secs(1);
        machine.step(Event::Pointer(false), left);
        (machine, left)
    }

    #[test]
    fn every_opening_closes_exactly_at_the_delay_after_leaving() {
        let delay = Duration::from_millis(600);
        let (mut machine, left) = click_open_then_leave(delay);
        assert_eq!(machine.next_deadline(), Some(left + delay));
        machine.step(Event::Tick, left + delay - MS);
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: false });
        assert_eq!(
            machine.step(Event::Tick, left + delay),
            Effect::Unfocus,
            "click-opened"
        );
        assert_eq!(machine.phase(), Phase::Closed);
    }

    #[test]
    fn coming_back_cancels_the_close_timer() {
        let delay = Duration::from_millis(600);
        let (mut machine, left) = click_open_then_leave(delay);
        machine.step(Event::Pointer(true), left + delay - MS);
        assert_eq!(machine.next_deadline(), None);
        machine.step(Event::Tick, left + delay * 10);
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: false });
    }

    #[test]
    fn a_held_button_stops_the_close_timer_until_release() {
        let delay = Duration::from_millis(600);
        let mut machine = Machine::new(true);
        machine.set_close_on_leave(true, delay);
        let now = Instant::now();
        machine.step(Event::Pointer(true), now);
        machine.step(Event::Press(Place::Content), now); // a drag starts inside and leaves the island
        machine.step(Event::Pointer(false), now);
        machine.step(Event::Tick, now + delay * 5);
        assert_eq!(
            machine.phase(),
            Phase::Expanded { by_hover: false },
            "dragging"
        );
        machine.step(Event::Release, now + delay * 5);
        assert_eq!(machine.phase(), Phase::Closed, "released after the delay");
    }

    #[test]
    fn a_hotkey_opening_waits_until_the_pointer_came_and_went() {
        let delay = Duration::from_millis(600);
        let mut machine = Machine::new(true);
        machine.set_close_on_leave(true, delay);
        let now = Instant::now();
        machine.step(Event::Hotkey, now);
        assert_eq!(
            machine.next_deadline(),
            None,
            "the pointer was never inside"
        );
        machine.step(Event::Tick, now + delay * 10);
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: false });
        let enter = now + delay * 11;
        machine.step(Event::Pointer(true), enter);
        machine.step(Event::Pointer(false), enter + MS);
        machine.step(Event::Tick, enter + MS + delay);
        assert_eq!(machine.phase(), Phase::Closed);
    }

    /// Where only the island's own window sees the pointer, no press outside ever arrives:
    /// a hotkey or tray opening the pointer never entered stays until the hotkey (or the top
    /// strip) closes it, and closes on the first leave after the pointer came.
    #[test]
    fn without_presses_outside_a_hotkey_opening_stays_until_entered_and_left_or_toggled() {
        let delay = Duration::from_millis(1000);
        let mut machine = Machine::new(true);
        machine.set_close_on_leave(true, delay);
        let now = Instant::now();
        machine.step(Event::Hotkey, now);
        // A leave of the window reported while the pointer was never on the island.
        machine.step(Event::Pointer(false), now + MS);
        assert_eq!(machine.next_deadline(), None, "no close timer runs");
        machine.step(Event::Tick, now + Duration::from_secs(60));
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: false });
        assert_eq!(
            machine.step(Event::Hotkey, now + Duration::from_secs(61)),
            Effect::Unfocus
        );
        assert_eq!(machine.phase(), Phase::Closed, "the hotkey toggles it shut");

        machine.step(Event::Hotkey, now + Duration::from_secs(62));
        let enter = now + Duration::from_secs(63);
        machine.step(Event::Pointer(true), enter);
        machine.step(Event::Pointer(false), enter + MS);
        machine.step(Event::Tick, enter + MS + delay - MS);
        assert_eq!(
            machine.phase(),
            Phase::Expanded { by_hover: false },
            "not one moment early"
        );
        machine.step(Event::Tick, enter + MS + delay);
        assert_eq!(
            machine.phase(),
            Phase::Closed,
            "the first leave after an enter"
        );
    }

    #[test]
    fn with_close_on_leave_off_every_opening_stays_until_click_outside_or_escape() {
        let (mut machine, open) = expanded_by_hover();
        machine.set_close_on_leave(false, DEFAULT_CLOSE_DELAY);
        machine.step(Event::Pointer(false), open);
        assert_eq!(machine.next_deadline(), None);
        machine.step(Event::Tick, open + Duration::from_secs(60));
        assert_eq!(
            machine.phase(),
            Phase::Expanded { by_hover: true },
            "hover-opened too"
        );
        assert_eq!(
            machine.step(Event::Press(Place::Outside), open),
            Effect::None
        );
        assert_eq!(machine.phase(), Phase::Closed);
    }

    #[test]
    fn changing_the_delay_while_the_timer_runs_ends_it_at_the_new_delay() {
        let (mut machine, left) = click_open_then_leave(Duration::from_secs(2));
        machine.set_close_on_leave(true, Duration::from_millis(300));
        assert_eq!(
            machine.next_deadline(),
            Some(left + Duration::from_millis(300))
        );
        machine.step(Event::Tick, left + Duration::from_millis(300));
        assert_eq!(machine.phase(), Phase::Closed);
    }

    #[test]
    fn escape_and_click_outside_do_nothing_when_closed() {
        let mut machine = Machine::new(true);
        let now = Instant::now();
        assert_eq!(machine.step(Event::Escape, now), Effect::None);
        assert_eq!(
            machine.step(Event::Press(Place::Outside), now),
            Effect::None
        );
        assert_eq!(machine.phase(), Phase::Closed);
    }

    #[test]
    fn a_hover_open_island_closes_on_click_outside_without_unfocus() {
        let (mut machine, open) = expanded_by_hover();
        assert_eq!(
            machine.step(Event::Press(Place::Outside), open),
            Effect::None,
            "it had no focus"
        );
        assert_eq!(machine.phase(), Phase::Closed);
    }

    #[test]
    fn the_hotkey_toggles() {
        let mut machine = Machine::new(true);
        let now = Instant::now();
        assert_eq!(machine.step(Event::Hotkey, now), Effect::Focus);
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: false });
        assert_eq!(machine.step(Event::Hotkey, now), Effect::Unfocus);
        assert_eq!(machine.phase(), Phase::Closed);
    }

    #[test]
    fn closing_under_the_pointer_does_not_reopen_until_it_left_once() {
        let (mut machine, open) = expanded_by_hover();
        machine.step(Event::Press(Place::Content), open);
        machine.step(Event::Release, open);
        machine.step(Event::Escape, open);
        assert_eq!(machine.next_deadline(), None);
        machine.step(Event::Tick, open + Duration::from_secs(5));
        assert_eq!(
            machine.phase(),
            Phase::Closed,
            "pointer still there, not re-armed"
        );
        let back = open + Duration::from_secs(6);
        machine.step(Event::Pointer(false), back);
        machine.step(Event::Pointer(true), back);
        machine.step(Event::Tick, back + PEEK_DELAY);
        assert_eq!(machine.phase(), Phase::Peek, "re-armed after leaving");
    }

    #[test]
    fn closing_from_outside_after_a_click_inside_stays_closed_under_the_pointer() {
        // The main window opened from a button in the hover-opened island: the press comes
        // first, the close while the button is still down, the release last.
        let (mut machine, open) = expanded_by_hover();
        machine.step(Event::Press(Place::Content), open);
        assert_eq!(machine.close(), Effect::Unfocus, "the click took focus");
        machine.step(Event::Release, open + MS);
        machine.step(Event::Pointer(true), open + 2 * MS);
        assert_eq!(machine.next_deadline(), None);
        machine.step(Event::Tick, open + Duration::from_secs(10));
        assert_eq!(machine.phase(), Phase::Closed, "no peek, no hover reopen");
        let (mut machine, open) = expanded_by_hover();
        assert_eq!(
            machine.close(),
            Effect::None,
            "hover-opened: no focus to give back"
        );
        machine.step(Event::Tick, open + Duration::from_secs(10));
        assert_eq!(machine.phase(), Phase::Closed);
    }

    #[test]
    fn close_from_outside_acts_like_escape() {
        let mut machine = Machine::new(true);
        let now = Instant::now();
        machine.step(Event::Hotkey, now);
        assert_eq!(machine.close(), Effect::Unfocus);
        assert_eq!(machine.phase(), Phase::Closed);
        assert_eq!(machine.close(), Effect::None, "already closed");
    }

    #[test]
    fn wait_for_is_zero_once_due() {
        let now = Instant::now();
        assert_eq!(wait_for(now + 5 * MS, now), 5 * MS);
        assert_eq!(wait_for(now, now + MS), Duration::ZERO);
    }

    /// Hovered with this open delay, from the returned time.
    fn hovered_with(delay: Duration) -> (Machine, Instant) {
        let mut machine = Machine::new(true);
        machine.set_open_on_hover(true, delay);
        let start = Instant::now();
        machine.step(Event::Pointer(true), start);
        (machine, start)
    }

    #[test]
    fn hover_opens_exactly_at_the_configured_delay() {
        for ms in [100, 250, 500, 1200, 3000] {
            let delay = Duration::from_millis(ms);
            let (mut machine, start) = hovered_with(delay);
            machine.step(Event::Tick, start + delay - MS);
            let before = if delay > PEEK_DELAY {
                Phase::Peek
            } else {
                Phase::Closed
            };
            assert_eq!(machine.phase(), before, "{ms} ms: not one moment before");
            assert_eq!(machine.next_deadline(), Some(start + delay));
            machine.step(Event::Tick, start + delay);
            assert_eq!(
                machine.phase(),
                Phase::Expanded { by_hover: true },
                "{ms} ms"
            );
        }
    }

    #[test]
    fn a_delay_shorter_than_the_peek_peeks_and_opens_together_never_peek_after_open() {
        let delay = Duration::from_millis(100);
        assert!(delay < PEEK_DELAY);
        let (mut machine, start) = hovered_with(delay);
        assert_eq!(
            machine.next_deadline(),
            Some(start + delay),
            "the peek waits no longer"
        );
        machine.step(Event::Tick, start + delay - MS);
        assert_eq!(machine.phase(), Phase::Closed);
        machine.step(Event::Tick, start + delay);
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: true });
    }

    #[test]
    fn with_the_default_delay_the_peek_keeps_its_own_delay() {
        let (machine, start) = hovered_with(DEFAULT_OPEN_DELAY);
        assert_eq!(machine.next_deadline(), Some(start + PEEK_DELAY));
    }

    #[test]
    fn changing_the_open_delay_while_hovering_counts_from_the_first_touch() {
        let (mut machine, start) = hovered_with(Duration::from_millis(1200));
        machine.step(Event::Tick, start + Duration::from_millis(300));
        assert_eq!(machine.phase(), Phase::Peek);
        machine.set_open_on_hover(true, Duration::from_millis(800));
        assert_eq!(
            machine.next_deadline(),
            Some(start + Duration::from_millis(800))
        );
        machine.step(Event::Tick, start + Duration::from_millis(799));
        assert_eq!(machine.phase(), Phase::Peek);
        machine.step(Event::Tick, start + Duration::from_millis(800));
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: true });
        let (mut machine, start) = hovered_with(Duration::from_millis(1200));
        machine.step(Event::Tick, start + Duration::from_millis(600));
        machine.set_open_on_hover(true, Duration::from_millis(250));
        machine.step(Event::Tick, start + Duration::from_millis(600));
        assert_eq!(
            machine.phase(),
            Phase::Expanded { by_hover: true },
            "a shorter delay that already passed opens at the next tick"
        );
    }

    /// Hover needs a key that is not held: the pointer arrives blocked, at the returned time.
    fn hovered_without_key(delay: Duration) -> (Machine, Instant) {
        let mut machine = Machine::new(true);
        machine.set_open_on_hover(true, delay);
        let start = Instant::now();
        machine.set_hover_blocked(true, start);
        machine.step(Event::Pointer(true), start);
        (machine, start)
    }

    #[test]
    fn without_the_key_hover_neither_peeks_nor_opens_however_long() {
        let (mut machine, start) = hovered_without_key(DEFAULT_OPEN_DELAY);
        assert_eq!(machine.next_deadline(), None);
        for secs in [1, 10, 600] {
            machine.step(Event::Pointer(true), start + Duration::from_secs(secs));
            machine.step(Event::Tick, start + Duration::from_secs(secs));
            assert_eq!(machine.phase(), Phase::Closed, "{secs} s");
        }
    }

    #[test]
    fn pressing_the_key_later_opens_the_delay_after_the_press_not_the_touch() {
        let delay = Duration::from_millis(500);
        let (mut machine, start) = hovered_without_key(delay);
        let press = start + Duration::from_secs(3);
        machine.set_hover_blocked(false, press);
        machine.step(Event::Tick, press);
        assert_eq!(
            machine.phase(),
            Phase::Closed,
            "the touch long ago does not count"
        );
        machine.step(Event::Tick, press + PEEK_DELAY - MS);
        assert_eq!(machine.phase(), Phase::Closed);
        machine.step(Event::Tick, press + PEEK_DELAY);
        assert_eq!(machine.phase(), Phase::Peek);
        machine.step(Event::Tick, press + delay - MS);
        assert_eq!(machine.phase(), Phase::Peek);
        machine.step(Event::Tick, press + delay);
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: true });
    }

    #[test]
    fn releasing_the_key_before_the_delay_cancels_and_a_new_press_starts_over() {
        let delay = Duration::from_millis(500);
        let (mut machine, start) = hovered_without_key(delay);
        machine.set_hover_blocked(false, start);
        machine.step(Event::Tick, start + PEEK_DELAY);
        assert_eq!(machine.phase(), Phase::Peek);
        let release = start + delay - MS;
        machine.set_hover_blocked(true, release);
        assert_eq!(machine.phase(), Phase::Closed, "the peek ends with the key");
        machine.step(Event::Tick, start + Duration::from_secs(5));
        assert_eq!(machine.phase(), Phase::Closed);
        let again = start + Duration::from_secs(6);
        machine.set_hover_blocked(false, again);
        machine.step(Event::Tick, again + delay - MS);
        assert_eq!(machine.phase(), Phase::Peek);
        machine.step(Event::Tick, again + delay);
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: true });
    }

    #[test]
    fn holding_the_key_does_not_restart_the_delay() {
        let delay = Duration::from_millis(500);
        let (mut machine, start) = hovered_with(delay);
        for ms in [50, 200, 499] {
            machine.set_hover_blocked(false, start + Duration::from_millis(ms));
        }
        machine.step(Event::Tick, start + delay);
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: true });
    }

    #[test]
    fn a_click_opens_without_the_key() {
        let (mut machine, start) = hovered_without_key(DEFAULT_OPEN_DELAY);
        assert_eq!(
            machine.step(Event::Press(Place::Content), start + MS),
            Effect::Focus
        );
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: false });
    }

    #[test]
    fn an_open_island_stays_open_when_the_key_is_released() {
        let (mut machine, start) = hovered_with(DEFAULT_OPEN_DELAY);
        machine.step(Event::Tick, start + DEFAULT_OPEN_DELAY);
        let release = start + DEFAULT_OPEN_DELAY + MS;
        machine.set_hover_blocked(true, release);
        machine.step(Event::Tick, release + Duration::from_secs(10));
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: true });
        machine.step(Event::Pointer(false), release + Duration::from_secs(10));
        machine.step(
            Event::Tick,
            release + Duration::from_secs(10) + DEFAULT_CLOSE_DELAY,
        );
        assert_eq!(
            machine.phase(),
            Phase::Closed,
            "the close rules are unchanged"
        );
    }

    #[test]
    fn unblocking_with_the_pointer_away_changes_nothing() {
        let mut machine = Machine::new(true);
        let now = Instant::now();
        machine.set_hover_blocked(true, now);
        machine.set_hover_blocked(false, now);
        assert_eq!(machine.next_deadline(), None);
        machine.step(Event::Pointer(true), now + Duration::from_secs(1));
        assert_eq!(
            machine.next_deadline(),
            Some(now + Duration::from_secs(1) + PEEK_DELAY)
        );
    }

    #[test]
    fn the_click_decision_table() {
        use ClickAction::{Close, Nothing, Open};
        let closed = Phase::Closed;
        let peek = Phase::Peek;
        let clicked = Phase::Expanded { by_hover: false };
        let hovered = Phase::Expanded { by_hover: true };
        let early = TOP_CLOSE_GRACE - MS;
        let late = TOP_CLOSE_GRACE;
        let cases = [
            (closed, Place::Outside, late, Nothing),
            (closed, Place::Top, late, Open),
            (closed, Place::Content, late, Open),
            (closed, Place::Top, Duration::ZERO, Open),
            (peek, Place::Outside, late, Nothing),
            (peek, Place::Top, late, Open),
            (peek, Place::Content, late, Open),
            (clicked, Place::Outside, early, Close),
            (clicked, Place::Outside, late, Close),
            (clicked, Place::Top, Duration::ZERO, Nothing),
            (clicked, Place::Top, early, Nothing),
            (clicked, Place::Top, late, Close),
            (clicked, Place::Top, Duration::MAX, Close),
            (clicked, Place::Content, early, Nothing),
            (clicked, Place::Content, Duration::MAX, Nothing),
            (hovered, Place::Outside, early, Close),
            (hovered, Place::Top, early, Open),
            (hovered, Place::Top, late, Close),
            (hovered, Place::Content, early, Open),
            (hovered, Place::Content, Duration::MAX, Open),
        ];
        for (phase, place, since_open, wanted) in cases {
            assert_eq!(
                click_action(phase, place, since_open),
                wanted,
                "{phase:?}, {place:?}, {since_open:?}"
            );
        }
    }

    /// Opened by a press on the closed shape under the pointer, at the returned time.
    fn click_opened() -> (Machine, Instant) {
        let mut machine = Machine::new(true);
        let now = Instant::now();
        machine.step(Event::Pointer(true), now);
        assert_eq!(machine.step(Event::Press(Place::Top), now), Effect::Focus);
        machine.step(Event::Release, now + MS);
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: false });
        (machine, now)
    }

    #[test]
    fn a_press_on_the_top_strip_closes_the_open_island_once_it_has_opened() {
        let (mut machine, open) = click_opened();
        assert_eq!(
            machine.step(Event::Press(Place::Top), open + TOP_CLOSE_GRACE - MS),
            Effect::None,
            "still opening: a double click"
        );
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: false });
        machine.step(Event::Release, open + TOP_CLOSE_GRACE - MS);
        assert_eq!(
            machine.step(Event::Press(Place::Top), open + TOP_CLOSE_GRACE),
            Effect::Unfocus
        );
        assert_eq!(machine.phase(), Phase::Closed);
        machine.step(Event::Release, open + TOP_CLOSE_GRACE + MS);
        assert_eq!(machine.phase(), Phase::Closed, "the release does nothing");
    }

    #[test]
    fn presses_on_the_content_never_close_and_outside_always_does() {
        let (mut machine, open) = click_opened();
        for secs in [0, 1, 60] {
            let at = open + Duration::from_secs(secs);
            assert_eq!(machine.step(Event::Press(Place::Content), at), Effect::None);
            machine.step(Event::Release, at);
            assert_eq!(machine.phase(), Phase::Expanded { by_hover: false });
        }
        let (mut machine, open) = click_opened();
        assert_eq!(
            machine.step(Event::Press(Place::Outside), open + MS),
            Effect::Unfocus,
            "even while opening"
        );
        assert_eq!(machine.phase(), Phase::Closed);
    }

    #[test]
    fn a_hover_opened_island_closes_on_the_top_strip_without_unfocus_after_the_grace() {
        let (mut machine, open) = expanded_by_hover();
        assert_eq!(
            machine.step(Event::Press(Place::Top), open + TOP_CLOSE_GRACE),
            Effect::None,
            "it had no focus"
        );
        assert_eq!(machine.phase(), Phase::Closed);
        let (mut machine, open) = expanded_by_hover();
        assert_eq!(
            machine.step(Event::Press(Place::Top), open + MS),
            Effect::Focus,
            "a click just after the hover opening means open"
        );
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: false });
    }

    #[test]
    fn the_grace_counts_from_the_opening_not_from_the_engaging_click() {
        let (mut machine, open) = expanded_by_hover();
        machine.step(Event::Press(Place::Content), open + MS);
        machine.step(Event::Release, open + MS);
        assert_eq!(
            machine.step(Event::Press(Place::Top), open + TOP_CLOSE_GRACE),
            Effect::Unfocus
        );
        assert_eq!(machine.phase(), Phase::Closed);
    }

    #[test]
    fn a_hotkey_opening_closes_on_the_top_strip_too() {
        let mut machine = Machine::new(true);
        let now = Instant::now();
        machine.step(Event::Hotkey, now);
        machine.step(Event::Pointer(true), now + Duration::from_secs(2));
        assert_eq!(
            machine.step(Event::Press(Place::Top), now + Duration::from_secs(2)),
            Effect::Unfocus
        );
        assert_eq!(machine.phase(), Phase::Closed);
    }

    #[test]
    fn after_a_top_strip_close_hover_reopens_only_after_the_pointer_left_and_came_back() {
        let delay = Duration::from_millis(250);
        let (mut machine, open) = click_opened();
        machine.set_open_on_hover(true, delay);
        let closed = open + Duration::from_secs(1);
        machine.step(Event::Press(Place::Top), closed);
        machine.step(Event::Release, closed);
        assert_eq!(machine.phase(), Phase::Closed);
        // The pointer rests on the notch: moves inside it, the hover key goes down, time passes.
        assert_eq!(machine.next_deadline(), None);
        machine.step(Event::Pointer(true), closed + MS);
        machine.set_hover_blocked(true, closed + 2 * MS);
        machine.set_hover_blocked(false, closed + 3 * MS);
        for secs in [1, 10, 600] {
            machine.step(Event::Tick, closed + Duration::from_secs(secs));
            assert_eq!(machine.phase(), Phase::Closed, "{secs} s: no peek, no open");
        }
        let back = closed + Duration::from_secs(700);
        machine.step(Event::Pointer(false), back);
        machine.step(Event::Pointer(true), back + MS);
        machine.step(Event::Tick, back + MS + delay - MS);
        assert_eq!(machine.phase(), Phase::Peek);
        machine.step(Event::Tick, back + MS + delay);
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: true });
    }

    #[test]
    fn after_a_top_strip_close_a_new_press_opens_at_once_and_starts_a_new_grace() {
        let (mut machine, open) = click_opened();
        let closed = open + TOP_CLOSE_GRACE;
        machine.step(Event::Press(Place::Top), closed);
        machine.step(Event::Release, closed);
        // While the collapse still runs, the phase is already closed: a press reopens.
        assert_eq!(
            machine.step(Event::Press(Place::Top), closed + MS),
            Effect::Focus
        );
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: false });
        machine.step(Event::Release, closed + MS);
        assert_eq!(
            machine.step(Event::Press(Place::Top), closed + MS + TOP_CLOSE_GRACE - MS),
            Effect::None,
            "the new opening has its own grace"
        );
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: false });
    }

    #[test]
    fn a_press_on_a_peek_opens_and_a_press_beside_a_closed_island_does_nothing() {
        let (mut machine, start) = hovered(true);
        machine.step(Event::Tick, start + PEEK_DELAY);
        assert_eq!(machine.phase(), Phase::Peek);
        assert_eq!(
            machine.step(Event::Press(Place::Top), start + PEEK_DELAY),
            Effect::Focus
        );
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: false });
        let mut machine = Machine::new(true);
        let now = Instant::now();
        assert_eq!(
            machine.step(Event::Press(Place::Outside), now),
            Effect::None
        );
        assert_eq!(machine.phase(), Phase::Closed);
    }

    #[test]
    fn a_window_switch_closes_an_island_the_pointer_left_at_once() {
        let (mut machine, open) = expanded_by_hover();
        let left = open + Duration::from_secs(2);
        machine.step(Event::Pointer(false), left);
        assert_eq!(machine.step(Event::WindowSwitch, left + MS), Effect::None);
        assert_eq!(machine.phase(), Phase::Closed, "before the close delay");
        assert_eq!(machine.next_deadline(), None);
        let (mut machine, left) = click_open_then_leave(DEFAULT_CLOSE_DELAY);
        assert_eq!(
            machine.step(Event::WindowSwitch, left),
            Effect::Unfocus,
            "click-opened, then left"
        );
        assert_eq!(machine.phase(), Phase::Closed);
    }

    #[test]
    fn a_window_switch_under_the_pointer_keeps_the_island_open() {
        let (mut machine, open) = expanded_by_hover();
        assert_eq!(machine.step(Event::WindowSwitch, open), Effect::None);
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: true });
        // A click on a button that opens one of the app's own windows: pointer still inside.
        machine.step(Event::Press(Place::Content), open);
        machine.step(Event::WindowSwitch, open + MS);
        machine.step(Event::Release, open + MS);
        machine.step(Event::WindowSwitch, open + 2 * MS);
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: false });
        // Back inside after leaving: the timer stopped, so it stays too.
        let (mut machine, open) = expanded_by_hover();
        machine.step(Event::Pointer(false), open);
        machine.step(Event::Pointer(true), open + MS);
        machine.step(Event::WindowSwitch, open + 2 * MS);
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: true });
    }

    #[test]
    fn a_window_switch_leaves_an_island_opened_away_from_the_pointer() {
        let mut machine = Machine::new(true);
        let now = Instant::now();
        machine.step(Event::Hotkey, now);
        assert_eq!(machine.step(Event::WindowSwitch, now + MS), Effect::None);
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: false });
    }

    #[test]
    fn a_window_switch_does_nothing_to_a_closed_island() {
        let mut machine = Machine::new(true);
        let now = Instant::now();
        assert_eq!(machine.step(Event::WindowSwitch, now), Effect::None);
        assert_eq!(machine.phase(), Phase::Closed);
        let (mut machine, start) = hovered(true);
        machine.step(Event::WindowSwitch, start + MS);
        assert_eq!(
            machine.next_deadline(),
            Some(start + PEEK_DELAY),
            "hover runs on"
        );
        machine.step(Event::Tick, start + PEEK_DELAY);
        assert_eq!(machine.phase(), Phase::Peek);
    }

    #[test]
    fn a_window_switch_ends_a_peek_the_pointer_is_not_on() {
        let (mut machine, start) = hovered(true);
        machine.step(Event::Tick, start + PEEK_DELAY);
        machine.step(Event::WindowSwitch, start + PEEK_DELAY);
        assert_eq!(machine.phase(), Phase::Peek, "under the pointer");
        machine.inside = false;
        assert_eq!(
            machine.step(Event::WindowSwitch, start + PEEK_DELAY),
            Effect::None
        );
        assert_eq!(machine.phase(), Phase::Closed);
    }

    #[test]
    fn a_burst_of_window_switches_closes_once_and_rearms_hover() {
        let (mut machine, left) = click_open_then_leave(DEFAULT_CLOSE_DELAY);
        let effects: Vec<Effect> = (0..5)
            .map(|step| machine.step(Event::WindowSwitch, left + step * MS))
            .collect();
        assert_eq!(effects[0], Effect::Unfocus);
        assert!(
            effects[1..].iter().all(|effect| *effect == Effect::None),
            "{effects:?}"
        );
        assert_eq!(machine.phase(), Phase::Closed);
        let back = left + Duration::from_secs(1);
        machine.step(Event::Pointer(true), back);
        machine.step(Event::Tick, back + DEFAULT_OPEN_DELAY);
        assert_eq!(
            machine.phase(),
            Phase::Expanded { by_hover: true },
            "hover opens again"
        );
    }
}
