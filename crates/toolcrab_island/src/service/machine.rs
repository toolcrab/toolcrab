//! When the island peeks, opens and closes. A pure state machine: the caller feeds pointer,
//! click, key and clock events with the time, and applies the effects.

use std::time::{Duration, Instant};

use super::tuning::{HOVER_CLOSE_DELAY, HOVER_OPEN_DELAY, PEEK_DELAY};

/// How the island is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Closed,
    /// Slightly grown under the pointer: "you can open me".
    Peek,
    /// Open; `by_hover` closes it when the pointer leaves, otherwise a click outside or Esc does.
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
    /// When the pointer left an island opened by hover.
    left_at: Option<Instant>,
    /// A mouse button is down; the island never closes by hover meanwhile (dragging a slider).
    button_down: bool,
    /// False after the island closed under the pointer: hover opens it again only after the
    /// pointer left once, so Esc or a chosen entry does not reopen it at once.
    armed: bool,
    /// Whether hovering may open the island (`[island] open_on_hover`).
    open_on_hover: bool,
}

impl Machine {
    pub fn new(open_on_hover: bool) -> Self {
        Self {
            phase: Phase::Closed,
            inside: false,
            entered_at: None,
            left_at: None,
            button_down: false,
            armed: true,
            open_on_hover,
        }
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
            Phase::Closed if self.inside && self.armed => self.entered_at.map(|at| at + PEEK_DELAY),
            Phase::Peek if self.inside && self.open_on_hover => {
                self.entered_at.map(|at| at + HOVER_OPEN_DELAY)
            }
            Phase::Expanded { by_hover: true } if !self.button_down => {
                self.left_at.map(|at| at + HOVER_CLOSE_DELAY)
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
                        self.phase = Phase::Expanded { by_hover: false };
                        self.left_at = None;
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
                    self.phase = Phase::Expanded { by_hover: false };
                    self.left_at = None;
                    Effect::Focus
                }
            },
            Event::Tick => self.tick(now),
        }
    }

    fn pointer(&mut self, inside: bool, now: Instant) -> Effect {
        if inside == self.inside {
            return self.tick(now);
        }
        self.inside = inside;
        if inside {
            self.entered_at = Some(now);
            self.left_at = None;
        } else {
            self.entered_at = None;
            self.armed = true;
            match self.phase {
                Phase::Peek => self.phase = Phase::Closed,
                Phase::Expanded { by_hover: true } => self.left_at = Some(now),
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
                self.phase = Phase::Expanded { by_hover: true };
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
        machine.step(Event::Tick, left + HOVER_CLOSE_DELAY - MS);
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: true });
        assert_eq!(
            machine.step(Event::Tick, left + HOVER_CLOSE_DELAY),
            Effect::None
        );
        assert_eq!(machine.phase(), Phase::Closed);
    }

    #[test]
    fn coming_back_in_time_keeps_it_open() {
        let (mut machine, open) = expanded_by_hover();
        machine.step(Event::Pointer(false), open);
        machine.step(Event::Pointer(true), open + HOVER_CLOSE_DELAY - MS);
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
    fn click_open_ignores_leaving_and_closes_on_click_outside_or_escape() {
        let mut machine = Machine::new(true);
        let now = Instant::now();
        machine.step(Event::Click, now);
        machine.step(Event::Release, now);
        machine.step(Event::Pointer(false), now);
        machine.step(Event::Tick, now + Duration::from_secs(10));
        assert_eq!(machine.phase(), Phase::Expanded { by_hover: false });
        assert_eq!(machine.step(Event::ClickOutside, now), Effect::Unfocus);
        assert_eq!(machine.phase(), Phase::Closed);
        machine.step(Event::Click, now);
        assert_eq!(machine.step(Event::Escape, now), Effect::Unfocus);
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
