//! The two-step "Clear all" button: the first click arms it, a second click while it is armed
//! clears. Plain Rust, so the timing rules are tested without a window.

use std::time::{Duration, Instant};

/// How long an armed button waits for the second click before it disarms.
pub const CONFIRM_WINDOW: Duration = Duration::from_secs(3);

/// A click sooner than this after arming is ignored: it is the second half of a double-click,
/// not a confirmation.
pub const DOUBLE_CLICK_GUARD: Duration = Duration::from_millis(300);

/// What a click on the button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClearClick {
    /// Nothing: the button is disabled, or the click came too soon after arming.
    Ignore,
    /// The button is now armed and waits for the second click.
    Arm,
    /// Run `clipboard.clear`; the button is disarmed again.
    Clear,
}

/// The armed state of one "Clear all" button.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ClearArm {
    armed_at: Option<Instant>,
}

impl ClearArm {
    /// True while a second click at `now` would clear: armed less than [`CONFIRM_WINDOW`] ago.
    pub fn armed(&self, now: Instant) -> bool {
        self.armed_at
            .is_some_and(|at| now.saturating_duration_since(at) < CONFIRM_WINDOW)
    }

    /// A click at `now` on a button that is `enabled` (something to clear).
    pub fn click(&mut self, now: Instant, enabled: bool) -> ClearClick {
        if !enabled {
            self.disarm();
            return ClearClick::Ignore;
        }
        match self.armed_at {
            Some(at) if self.armed(now) => {
                if now.saturating_duration_since(at) < DOUBLE_CLICK_GUARD {
                    ClearClick::Ignore
                } else {
                    self.disarm();
                    ClearClick::Clear
                }
            }
            _ => {
                self.armed_at = Some(now);
                ClearClick::Arm
            }
        }
    }

    pub fn disarm(&mut self) {
        self.armed_at = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    fn armed_at(start: Instant) -> ClearArm {
        let mut arm = ClearArm::default();
        assert_eq!(arm.click(start, true), ClearClick::Arm);
        arm
    }

    #[test]
    fn the_first_click_arms_and_never_clears() {
        let start = Instant::now();
        let mut arm = ClearArm::default();
        assert!(!arm.armed(start), "a new button is disarmed");
        assert_eq!(arm.click(start, true), ClearClick::Arm);
        assert!(arm.armed(start));
    }

    #[test]
    fn a_second_click_within_the_window_clears_and_disarms() {
        let start = Instant::now();
        for after in [
            DOUBLE_CLICK_GUARD,
            Duration::from_secs(1),
            CONFIRM_WINDOW - MS,
        ] {
            let mut arm = armed_at(start);
            assert_eq!(
                arm.click(start + after, true),
                ClearClick::Clear,
                "{after:?}"
            );
            assert!(!arm.armed(start + after), "disarmed after clearing");
            assert_eq!(
                arm.click(start + after + MS, true),
                ClearClick::Arm,
                "a third click starts over"
            );
        }
    }

    #[test]
    fn a_click_at_or_after_the_deadline_arms_again() {
        let start = Instant::now();
        for after in [CONFIRM_WINDOW, CONFIRM_WINDOW + MS, Duration::from_secs(60)] {
            let mut arm = armed_at(start);
            assert!(!arm.armed(start + after), "{after:?}: expired");
            assert_eq!(arm.click(start + after, true), ClearClick::Arm, "{after:?}");
            assert!(arm.armed(start + after), "the window starts over");
            assert_eq!(
                arm.click(start + after + DOUBLE_CLICK_GUARD, true),
                ClearClick::Clear,
                "{after:?}: the new window counts from the new arming"
            );
        }
    }

    #[test]
    fn a_double_click_only_arms() {
        let start = Instant::now();
        for after in [Duration::ZERO, MS, DOUBLE_CLICK_GUARD - MS] {
            let mut arm = armed_at(start);
            assert_eq!(
                arm.click(start + after, true),
                ClearClick::Ignore,
                "{after:?}"
            );
            assert!(arm.armed(start + after), "{after:?}: still armed");
            assert_eq!(
                arm.click(start + DOUBLE_CLICK_GUARD, true),
                ClearClick::Clear,
                "{after:?}: the ignored click did not move the deadline"
            );
        }
    }

    #[test]
    fn a_click_right_at_the_guard_clears() {
        let start = Instant::now();
        let mut arm = armed_at(start);
        assert_eq!(
            arm.click(start + DOUBLE_CLICK_GUARD, true),
            ClearClick::Clear
        );
    }

    #[test]
    fn disarm_drops_the_arming() {
        let start = Instant::now();
        let mut arm = armed_at(start);
        arm.disarm();
        assert!(!arm.armed(start + MS));
        assert_eq!(
            arm.click(start + Duration::from_secs(1), true),
            ClearClick::Arm,
            "the pointer left: the next click arms instead of clearing"
        );
        let mut idle = ClearArm::default();
        idle.disarm();
        assert_eq!(
            idle,
            ClearArm::default(),
            "disarming a disarmed button is harmless"
        );
    }

    #[test]
    fn a_disabled_button_neither_arms_nor_clears() {
        let start = Instant::now();
        let mut idle = ClearArm::default();
        assert_eq!(idle.click(start, false), ClearClick::Ignore);
        assert!(!idle.armed(start), "nothing to clear: it cannot arm");

        let mut arm = armed_at(start);
        assert_eq!(
            arm.click(start + Duration::from_secs(1), false),
            ClearClick::Ignore
        );
        assert!(
            !arm.armed(start + Duration::from_secs(1)),
            "disabled disarms"
        );
        assert_eq!(
            arm.click(start + Duration::from_secs(2), true),
            ClearClick::Arm,
            "enabled again: it starts disarmed"
        );
    }
}
