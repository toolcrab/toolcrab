//! Starting a watch again after its connection broke or failed to open: the growing pause
//! between tries, and the loop that keeps such a watch alive. Plain Rust, tested on every OS.

use std::time::{Duration, Instant};

/// The pause before a broken watch or subscription is started again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backoff {
    pub first: Duration,
    pub max: Duration,
    /// A run that lasted this long was healthy: the next pause is `first` again.
    pub healthy: Duration,
}

impl Backoff {
    pub const SERVER: Self = Self {
        first: Duration::from_secs(1),
        max: Duration::from_secs(30),
        healthy: Duration::from_secs(10),
    };

    /// The pause after a run that lasted `ran`, `previous` being the last pause.
    pub fn next(&self, previous: Option<Duration>, ran: Duration) -> Duration {
        match previous {
            Some(previous) if ran < self.healthy => (previous * 2).clamp(self.first, self.max),
            _ => self.first,
        }
    }
}

/// The pauses between tries that all fail at once: `first`, doubling up to `max`.
pub fn pauses(backoff: Backoff) -> impl Iterator<Item = Duration> {
    std::iter::successors(Some(backoff.first), move |&pause| {
        Some(backoff.next(Some(pause), Duration::ZERO))
    })
}

/// Runs a watch for good: `run` watches over an open connection until it breaks; after that, or
/// after a failed open (`None`), `rest` waits the backoff pause and `connect` opens it again.
/// `first` is the connection the caller already tried to open. Ends only when `rest` returns
/// false.
pub fn keep_alive<C>(
    backoff: Backoff,
    first: Option<C>,
    mut connect: impl FnMut() -> Option<C>,
    mut run: impl FnMut(C),
    mut rest: impl FnMut(Duration) -> bool,
) {
    let mut next = first;
    let mut pause = None;
    loop {
        let started = Instant::now();
        if let Some(connection) = next {
            run(connection);
        }
        let wait = backoff.next(pause, started.elapsed());
        pause = Some(wait);
        if !rest(wait) {
            return;
        }
        next = connect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_up_to_the_most_and_resets_after_a_healthy_run() {
        let backoff = Backoff::SERVER;
        let quick = Duration::from_millis(5);
        let mut pause = None;
        let mut pauses = Vec::new();
        for _ in 0..8 {
            let next = backoff.next(pause, quick);
            pauses.push(next.as_secs());
            pause = Some(next);
        }
        assert_eq!(pauses, [1, 2, 4, 8, 16, 30, 30, 30]);
        assert_eq!(
            backoff.next(Some(Duration::from_secs(30)), Duration::from_secs(10)),
            Duration::from_secs(1)
        );
        assert_eq!(
            backoff.next(Some(Duration::from_secs(30)), Duration::from_secs(9)),
            Duration::from_secs(30)
        );
        assert_eq!(backoff.next(None, Duration::ZERO), Duration::from_secs(1));
    }

    #[test]
    fn pauses_double_from_the_first_up_to_the_most() {
        let secs: Vec<_> = pauses(Backoff::SERVER)
            .take(8)
            .map(|p| p.as_secs())
            .collect();
        assert_eq!(secs, [1, 2, 4, 8, 16, 30, 30, 30]);
    }

    /// What `keep_alive` did, in order: `open n` / `fail` for each connect, `run n`, `rest ms`.
    fn script(first: Option<u32>, opens: &[Option<u32>], rests: usize) -> Vec<String> {
        let backoff = Backoff {
            first: Duration::from_millis(10),
            max: Duration::from_millis(40),
            healthy: Duration::from_secs(60),
        };
        let log = std::cell::RefCell::new(Vec::new());
        let mut opens = opens.iter().copied();
        let mut left = rests;
        keep_alive(
            backoff,
            first,
            || {
                let next = opens.next().flatten();
                log.borrow_mut().push(match next {
                    Some(n) => format!("open {n}"),
                    None => "fail".to_owned(),
                });
                next
            },
            |n| log.borrow_mut().push(format!("run {n}")),
            |pause| {
                log.borrow_mut().push(format!("rest {}", pause.as_millis()));
                left -= 1;
                left > 0
            },
        );
        log.into_inner()
    }

    #[test]
    fn a_failed_first_open_is_tried_again_after_a_pause_and_then_runs() {
        assert_eq!(
            script(None, &[None, Some(1)], 3),
            ["rest 10", "fail", "rest 20", "open 1", "run 1", "rest 40"]
        );
    }

    #[test]
    fn a_broken_connection_is_opened_again_and_runs_again() {
        assert_eq!(
            script(Some(1), &[Some(2), Some(3)], 3),
            [
                "run 1", "rest 10", "open 2", "run 2", "rest 20", "open 3", "run 3", "rest 40"
            ]
        );
    }

    #[test]
    fn the_pause_stops_growing_at_the_most_while_every_open_fails() {
        let log = script(None, &[None; 6], 6);
        let rests: Vec<_> = log.iter().filter(|line| line.starts_with("rest")).collect();
        assert_eq!(
            rests,
            [
                "rest 10", "rest 20", "rest 40", "rest 40", "rest 40", "rest 40"
            ]
        );
    }

    #[test]
    fn stops_when_rest_says_so_without_opening_again() {
        assert_eq!(script(Some(7), &[Some(8)], 1), ["run 7", "rest 10"]);
    }
}
