//! When the island peeks, opens and closes. A pure state machine: the caller feeds pointer,
//! click, key and clock events with the time, and applies the effects.

use std::time::{Duration, Instant};

use super::tuning::{DEFAULT_CLOSE_DELAY, HOVER_OPEN_DELAY, PEEK_DELAY};

/// How the island is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Closed,
    /// Slightly grown under the pointer: "you can open me".
    Peek,
    /// Open. A click outside or Esc closes it; with `close_on_leave`, so does the pointer
    /// staying away for the close delay. `by_hover`: opened by hovering, so without focus.
    Expanded {
        by_hover: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The pointer is now on the island (`true`) or off it, with the tolerance margin.
    Pointer(bool),
    /// A mouse button went down on the island.
    Click,
    /// A mouse button went down elsewhere.
    ClickOutside,
    /// A mouse button was released.
    Release,
    Escape,
    Hotkey,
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

#[derive(Debug, Clone)]
pub struct Machine {
    phase: Phase,
    /// The pointer is on the island.
    inside: bool,
    /// When the pointer arrived (for the peek and hover-open delays).
    entered_at: Option<Instant>,
    /// When the pointer left the open island (the close timer runs from here).
    left_at: Option<Instant>,
    /// The pointer has been on the island since it opened (an island opened by the hotkey
    /// with the pointer elsewhere waits until the pointer came and went).
    entered_since_open: bool,
    /// Close when the pointer stays away for `close_delay` (`[island] close_on_leave`).
    close_on_leave: bool,
    close_delay: Duration,
    /// A mouse button is down; the island never closes by hover meanwhile (dragging a slider).
    button_down: bool,
    /// False after the island closed under the pointer: hover opens it again only after the
    /// pointer left once, so Esc or a chosen entry does not reopen it at once.
    armed: bool,
    /// Whether hovering may open the island (`[island] open_on_hover`).
    open_on_hover: bool,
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
            entered_since_open: false,
            close_on_leave: true,
            close_delay: DEFAULT_CLOSE_DELAY,
            button_down: false,
            armed: true,
            open_on_hover,
            hover_blocked: false,
        }
    }

    /// Blocks or allows opening by hover. Blocking ends a peek.
    pub fn set_hover_blocked(&mut self, blocked: bool) {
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

    pub fn set_open_on_hover(&mut self, on: bool) {
        self.open_on_hover = on;
    }

    /// Closes from outside (an entry was chosen); like Esc.
    pub fn close(&mut self) -> Effect {
        self.close_now()
    }

    /// When the caller must send the next `Tick`, if a delay is running.
    pub fn next_deadline(&self) -> Option<Instant> {
        match self.phase {
            Phase::Closed if self.inside && self.armed && !self.hover_blocked => {
                self.entered_at.map(|at| at + PEEK_DELAY)
            }
            Phase::Peek if self.inside && self.open_on_hover && !self.hover_blocked => {
                self.entered_at.map(|at| at + HOVER_OPEN_DELAY)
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
            Event::Click => {
                self.button_down = true;
                match self.phase {
                    Phase::Expanded { by_hover: false } => Effect::None,
                    _ => {
                        self.open(false);
                        Effect::Focus
                    }
                }
            }
            Event::ClickOutside => {
                self.button_down = true;
                match self.phase {
                    Phase::Expanded { .. } => self.close_now(),
                    _ => Effect::None,
                }
            }
            Event::Release => {
                self.button_down = false;
                self.tick(now)
            }
            Event::Escape => match self.phase {
                Phase::Expanded { .. } => self.close_now(),
                _ => Effect::None,
            },
            Event::Hotkey => match self.phase {
                Phase::Expanded { .. } => self.close_now(),
                _ => {
                    self.open(false);
                    Effect::Focus
                }
            },
            Event::Tick => self.tick(now),
        }
    }

    fn open(&mut self, by_hover: bool) {
        let was_open = matches!(self.phase, Phase::Expanded { .. });
        self.phase = Phase::Expanded { by_hover };
        if !was_open {
            self.entered_since_open = self.inside;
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
                self.open(true);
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
        machine.step(Event::Tick, start + HOVER_OPEN_DELAY);
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: true });
        (machine, start + HOVER_OPEN_DELAY)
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
            machine.step(Event::Tick, start + HOVER_OPEN_DELAY - MS),
            Effect::None
        );
        assert_eq!(machine.phase(), Phase::Peek);
        assert_eq!(
            machine.step(Event::Tick, start + HOVER_OPEN_DELAY),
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
            machine.step(Event::Click, start + Duration::from_secs(5)),
            Effect::Focus
        );
    }

    #[test]
    fn a_click_opens_at_once_with_focus_from_closed_or_peek() {
        let mut machine = Machine::new(true);
        let now = Instant::now();
        assert_eq!(machine.step(Event::Click, now), Effect::Focus);
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: false });
        let (mut machine, start) = hovered(true);
        machine.step(Event::Tick, start + PEEK_DELAY);
        assert_eq!(
            machine.step(Event::Click, start + PEEK_DELAY),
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
        machine.step(Event::Click, open);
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
        machine.set_hover_blocked(true);
        let now = Instant::now();
        machine.step(Event::Pointer(true), now);
        assert_eq!(machine.next_deadline(), None);
        machine.step(Event::Tick, now + Duration::from_secs(2));
        assert_eq!(machine.phase(), Phase::Closed, "no peek, no open");
        assert_eq!(machine.step(Event::Click, now), Effect::Focus);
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
        machine.set_hover_blocked(true);
        assert_eq!(machine.phase(), Phase::Closed);
        machine.set_hover_blocked(false);
        let back = start + Duration::from_secs(1);
        machine.step(Event::Pointer(false), back);
        machine.step(Event::Pointer(true), back);
        machine.step(Event::Tick, back + HOVER_OPEN_DELAY);
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: true });
    }

    #[test]
    fn click_outside_or_escape_close_at_once() {
        let mut machine = Machine::new(true);
        let now = Instant::now();
        machine.step(Event::Pointer(true), now);
        machine.step(Event::Click, now);
        machine.step(Event::Release, now);
        assert_eq!(machine.step(Event::ClickOutside, now), Effect::Unfocus);
        assert_eq!(machine.phase(), Phase::Closed);
        machine.step(Event::Click, now);
        assert_eq!(machine.step(Event::Escape, now), Effect::Unfocus);
        assert_eq!(machine.phase(), Phase::Closed);
    }

    /// Opened by a click on the island; the pointer then leaves at the returned time.
    fn click_open_then_leave(delay: Duration) -> (Machine, Instant) {
        let mut machine = Machine::new(true);
        machine.set_close_on_leave(true, delay);
        let now = Instant::now();
        machine.step(Event::Pointer(true), now);
        machine.step(Event::Click, now);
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
        machine.step(Event::Click, now); // a drag starts inside and leaves the island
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
        assert_eq!(machine.step(Event::ClickOutside, open), Effect::None);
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
        assert_eq!(machine.step(Event::ClickOutside, now), Effect::None);
        assert_eq!(machine.phase(), Phase::Closed);
    }

    #[test]
    fn a_hover_open_island_closes_on_click_outside_without_unfocus() {
        let (mut machine, open) = expanded_by_hover();
        assert_eq!(
            machine.step(Event::ClickOutside, open),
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
        machine.step(Event::Click, open);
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
        machine.step(Event::Click, open);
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
}
