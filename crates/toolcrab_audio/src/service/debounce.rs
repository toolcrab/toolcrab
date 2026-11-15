//! Waits until changes stop for a moment before acting once (used to save volumes while a
//! slider is dragged). Pure: the caller passes the clock.

use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct Debounce {
    delay: Duration,
    due: Option<Instant>,
}

impl Debounce {
    pub fn new(delay: Duration) -> Self {
        Self { delay, due: None }
    }

    /// Something changed at `now`: act `delay` after the last change.
    pub fn poke(&mut self, now: Instant) {
        self.due = Some(now + self.delay);
    }

    /// How long until it is due; `None` when nothing is pending.
    pub fn wait(&self, now: Instant) -> Option<Duration> {
        self.due.map(|due| due.saturating_duration_since(now))
    }

    /// True (once) when the delay has passed since the last change.
    pub fn take_due(&mut self, now: Instant) -> bool {
        match self.due {
            Some(due) if now >= due => {
                self.due = None;
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DELAY: Duration = Duration::from_millis(500);

    #[test]
    fn nothing_pending_is_never_due() {
        let mut debounce = Debounce::new(DELAY);
        let now = Instant::now();
        assert_eq!(debounce.wait(now), None);
        assert!(!debounce.take_due(now + DELAY * 10));
    }

    #[test]
    fn due_exactly_at_the_delay_not_one_moment_before() {
        let mut debounce = Debounce::new(DELAY);
        let start = Instant::now();
        debounce.poke(start);
        assert!(!debounce.take_due(start + DELAY - Duration::from_millis(1)));
        assert_eq!(
            debounce.wait(start + Duration::from_millis(100)),
            Some(Duration::from_millis(400))
        );
        assert!(debounce.take_due(start + DELAY));
        assert!(!debounce.take_due(start + DELAY * 2), "only once");
    }

    #[test]
    fn every_change_pushes_the_moment_back() {
        let mut debounce = Debounce::new(DELAY);
        let start = Instant::now();
        for step in 0..10 {
            debounce.poke(start + Duration::from_millis(100) * step);
        }
        let last = start + Duration::from_millis(900);
        assert!(!debounce.take_due(last + DELAY - Duration::from_millis(1)));
        assert!(debounce.take_due(last + DELAY));
    }

    #[test]
    fn overdue_wait_is_zero() {
        let mut debounce = Debounce::new(DELAY);
        let start = Instant::now();
        debounce.poke(start);
        assert_eq!(debounce.wait(start + DELAY * 3), Some(Duration::ZERO));
    }
}
