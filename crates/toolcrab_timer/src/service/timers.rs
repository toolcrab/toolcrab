//! The timers and every change to them, on wall-clock time (sleep counts). Pure: the caller
//! passes `now`.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::duration::MIN_DURATION;
use super::retention::KeepDone;

/// At most this many timers (running, paused and done together).
pub const MAX_TIMERS: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum State {
    Running {
        /// Unix milliseconds.
        ends_at: u64,
    },
    Paused {
        remaining_ms: u64,
    },
    Done {
        ended_at: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Timer {
    pub id: u32,
    pub label: Option<String>,
    pub total_ms: u64,
    #[serde(flatten)]
    pub state: State,
    /// Never removed automatically once done; written only when set, so older apps read it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// A done timer's removal counts from this (unix ms) when it is later than the end: the
    /// end was announced late (sleep, app closed) or the timer was unpinned. Written only
    /// when set, so older apps read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_from: Option<u64>,
}

/// The time of `ms` unix milliseconds; `None` past what `SystemTime` holds on this OS (a
/// damaged file can hold any value).
pub fn system_time(ms: u64) -> Option<SystemTime> {
    UNIX_EPOCH.checked_add(Duration::from_millis(ms))
}

/// Unix milliseconds of `time` (0 before 1970).
pub fn millis(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

impl Timer {
    pub fn total(&self) -> Duration {
        Duration::from_millis(self.total_ms)
    }

    /// The time left at `now` (zero for a done timer).
    pub fn remaining(&self, now: SystemTime) -> Duration {
        match self.state {
            State::Running { ends_at } => {
                Duration::from_millis(ends_at.saturating_sub(millis(now)))
            }
            State::Paused { remaining_ms } => Duration::from_millis(remaining_ms),
            State::Done { .. } => Duration::ZERO,
        }
    }

    /// The part of the timer still to go at `now`, 0–1 (0 for a done or empty timer).
    pub fn left(&self, now: SystemTime) -> f32 {
        let total = self.total().as_secs_f64();
        if total <= 0.0 || self.is_done() {
            return 0.0;
        }
        (self.remaining(now).as_secs_f64() / total).clamp(0.0, 1.0) as f32
    }

    pub fn is_running(&self) -> bool {
        matches!(self.state, State::Running { .. })
    }

    pub fn is_done(&self) -> bool {
        matches!(self.state, State::Done { .. })
    }

    /// When a done timer is removed under `keep` (unix ms): `keep` after its end or
    /// `kept_from`, whichever is later; `None` while it is not done, pinned or kept for ever.
    fn expires_at(&self, keep: KeepDone) -> Option<u64> {
        let State::Done { ended_at } = self.state else {
            return None;
        };
        if self.pinned {
            return None;
        }
        let keep = keep.duration()?;
        Some(
            self.kept_since(ended_at)
                .saturating_add(keep.as_millis() as u64),
        )
    }

    fn kept_since(&self, ended_at: u64) -> u64 {
        ended_at.max(self.kept_from.unwrap_or(0))
    }

    /// A done timer's keep period starts again at `now` (unix ms) when that is later.
    fn keep_from(&mut self, now: u64) {
        if let State::Done { ended_at } = self.state
            && now > self.kept_since(ended_at)
        {
            self.kept_from = Some(now);
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Timers {
    pub timers: Vec<Timer>,
    /// The id the next timer gets.
    pub next_id: u32,
}

impl Timers {
    fn find(&mut self, id: u32) -> Result<&mut Timer, String> {
        self.timers
            .iter_mut()
            .find(|timer| timer.id == id)
            .ok_or_else(|| format!("there is no timer {id}"))
    }

    pub fn get(&self, id: u32) -> Option<&Timer> {
        self.timers.iter().find(|timer| timer.id == id)
    }

    /// Starts a timer of `total` at `now`; its id.
    pub fn start(
        &mut self,
        total: Duration,
        label: Option<String>,
        now: SystemTime,
    ) -> Result<u32, String> {
        if self.timers.len() >= MAX_TIMERS {
            return Err(format!(
                "at most {MAX_TIMERS} timers; dismiss or cancel one first"
            ));
        }
        let total = total.max(MIN_DURATION);
        self.next_id = self.next_id.max(1);
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.timers.push(Timer {
            id,
            label,
            total_ms: total.as_millis() as u64,
            state: State::Running {
                ends_at: millis(now).saturating_add(total.as_millis() as u64),
            },
            pinned: false,
            kept_from: None,
        });
        Ok(id)
    }

    /// Running timers whose end is at or before `now` become done; their ids. One that ended
    /// before `now` is kept from `now`, so it is not removed before it was announced.
    pub fn refresh(&mut self, now: SystemTime) -> Vec<u32> {
        let now = millis(now);
        let mut ended = Vec::new();
        for timer in &mut self.timers {
            if let State::Running { ends_at } = timer.state
                && ends_at <= now
            {
                timer.state = State::Done { ended_at: ends_at };
                timer.keep_from(now);
                ended.push(timer.id);
            }
        }
        ended
    }

    /// Pauses a running timer. The caller ends due timers first (`refresh`), so their ends
    /// are announced and not taken here.
    pub fn pause(&mut self, id: u32, now: SystemTime) -> Result<(), String> {
        let timer = self.find(id)?;
        match timer.state {
            State::Running { .. } => {
                let remaining = timer.remaining(now).max(Duration::from_millis(1));
                timer.state = State::Paused {
                    remaining_ms: remaining.as_millis() as u64,
                };
                Ok(())
            }
            State::Paused { .. } => Ok(()),
            State::Done { .. } => Err(format!("timer {id} is done")),
        }
    }

    pub fn resume(&mut self, id: u32, now: SystemTime) -> Result<(), String> {
        let timer = self.find(id)?;
        match timer.state {
            State::Paused { remaining_ms } => {
                timer.state = State::Running {
                    ends_at: millis(now).saturating_add(remaining_ms),
                };
                Ok(())
            }
            State::Running { .. } => Ok(()),
            State::Done { .. } => Err(format!("timer {id} is done; restart it")),
        }
    }

    /// Adds `delta` milliseconds (negative: less) to a running or paused timer; it never
    /// drops below 1 s left. The total grows with it, so the progress stays right. Like
    /// `pause`, it leaves ending due timers to the caller.
    pub fn add(&mut self, id: u32, delta_ms: i64, now: SystemTime) -> Result<(), String> {
        let timer = self.find(id)?;
        let floor = MIN_DURATION.as_millis() as i64;
        let remaining = i64::try_from(timer.remaining(now).as_millis()).unwrap_or(i64::MAX);
        let wanted = remaining.saturating_add(delta_ms).max(floor) as u64;
        match &mut timer.state {
            State::Running { ends_at } => *ends_at = millis(now).saturating_add(wanted),
            State::Paused { remaining_ms } => *remaining_ms = wanted,
            State::Done { .. } => return Err(format!("timer {id} is done; restart it")),
        }
        timer.total_ms = (i64::try_from(timer.total_ms)
            .unwrap_or(i64::MAX)
            .saturating_add(delta_ms)
            .max(0) as u64)
            .max(wanted);
        Ok(())
    }

    /// Runs the timer again from its full time.
    pub fn restart(&mut self, id: u32, now: SystemTime) -> Result<(), String> {
        let timer = self.find(id)?;
        timer.state = State::Running {
            ends_at: millis(now).saturating_add(timer.total_ms),
        };
        timer.kept_from = None;
        Ok(())
    }

    pub fn cancel(&mut self, id: u32) -> Result<(), String> {
        let before = self.timers.len();
        self.timers.retain(|timer| timer.id != id);
        if self.timers.len() == before {
            return Err(format!("there is no timer {id}"));
        }
        Ok(())
    }

    /// Pins or unpins a timer in any state. Unpinning a done timer keeps it a full period from
    /// `now`, so an unpin never removes it at once.
    pub fn set_pinned(&mut self, id: u32, pinned: bool, now: SystemTime) -> Result<(), String> {
        let timer = self.find(id)?;
        if timer.pinned && !pinned {
            timer.keep_from(millis(now));
        }
        timer.pinned = pinned;
        Ok(())
    }

    /// Removes a done timer.
    pub fn dismiss(&mut self, id: u32) -> Result<(), String> {
        match self.get(id) {
            Some(timer) if timer.is_done() => self.cancel(id),
            Some(_) => Err(format!("timer {id} is not done; cancel it instead")),
            None => Err(format!("there is no timer {id}")),
        }
    }

    /// Removes every done timer; how many.
    pub fn clear_done(&mut self) -> usize {
        let before = self.timers.len();
        self.timers.retain(|timer| !timer.is_done());
        before - self.timers.len()
    }

    /// Removes the done timers that ended `keep` or longer before `now`; their ids. An end
    /// after `now` (the clock went back) is never old.
    pub fn sweep(&mut self, keep: KeepDone, now: SystemTime) -> Vec<u32> {
        let now = millis(now);
        let mut removed = Vec::new();
        self.timers.retain(|timer| {
            let old = timer.expires_at(keep).is_some_and(|at| at <= now);
            if old {
                removed.push(timer.id);
            }
            !old
        });
        removed
    }

    /// When the next done timer is removed under `keep`; `None` also when that time is past
    /// what `SystemTime` holds on this OS.
    pub fn next_expiry(&self, keep: KeepDone) -> Option<SystemTime> {
        self.timers
            .iter()
            .filter_map(|timer| timer.expires_at(keep))
            .min()
            .and_then(system_time)
    }

    /// The timers as shown: the newest added first, whatever their state. The list keeps the
    /// order of adding (ids can wrap, so they do not tell it).
    pub fn sorted(&self) -> Vec<Timer> {
        self.timers.iter().rev().cloned().collect()
    }

    /// The running timer that ends first (the lowest id on a tie).
    pub fn nearest(&self) -> Option<&Timer> {
        self.timers
            .iter()
            .filter_map(|timer| match timer.state {
                State::Running { ends_at } => Some((ends_at, timer.id, timer)),
                _ => None,
            })
            .min_by_key(|(ends_at, id, _)| (*ends_at, *id))
            .map(|(_, _, timer)| timer)
    }

    /// The timer the tray mark follows: the nearest running one, else the paused one with the
    /// least time left (the lowest id on a tie).
    pub fn next_up(&self) -> Option<&Timer> {
        self.nearest().or_else(|| {
            self.timers
                .iter()
                .filter_map(|timer| match timer.state {
                    State::Paused { remaining_ms } => Some((remaining_ms, timer.id, timer)),
                    _ => None,
                })
                .min_by_key(|(remaining_ms, id, _)| (*remaining_ms, *id))
                .map(|(_, _, timer)| timer)
        })
    }

    /// When the next running timer ends; `None` also when that time is past what `SystemTime`
    /// holds on this OS.
    pub fn next_end(&self) -> Option<SystemTime> {
        self.nearest().and_then(|timer| match timer.state {
            State::Running { ends_at } => system_time(ends_at),
            _ => None,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_000_000 + seconds)
    }

    const MIN: Duration = Duration::from_secs(60);

    #[test]
    fn a_timer_runs_to_its_end_exactly_once() {
        let mut timers = Timers::default();
        let id = timers.start(MIN, Some("tea".into()), at(0)).unwrap();
        assert_eq!(id, 1);
        assert_eq!(
            timers.get(id).unwrap().remaining(at(59)),
            Duration::from_secs(1)
        );
        assert!(timers.refresh(at(59)).is_empty(), "1 s before");
        assert_eq!(timers.refresh(at(60)), [id], "at the end");
        assert!(timers.refresh(at(61)).is_empty(), "only once");
        assert!(timers.get(id).unwrap().is_done());
    }

    #[test]
    fn the_part_left_goes_from_one_to_zero_and_holds_while_paused() {
        let mut timers = Timers::default();
        let id = timers.start(MIN, None, at(0)).unwrap();
        let left = |timers: &Timers, now| timers.get(id).unwrap().left(now);
        assert_eq!(left(&timers, at(0)), 1.0, "just started");
        assert_eq!(left(&timers, at(15)), 0.75);
        assert_eq!(left(&timers, at(60)), 0.0, "at the end");
        assert_eq!(left(&timers, at(90)), 0.0, "never below zero");
        timers.pause(id, at(30)).unwrap();
        assert_eq!(left(&timers, at(1000)), 0.5, "paused");
        timers.resume(id, at(1000)).unwrap();
        timers.refresh(at(1030));
        assert_eq!(left(&timers, at(1030)), 0.0, "done");
        let empty = Timer {
            id: 9,
            label: None,
            total_ms: 0,
            state: State::Paused { remaining_ms: 5 },
            pinned: false,
            kept_from: None,
        };
        assert_eq!(empty.left(at(0)), 0.0, "no total, nothing left");
    }

    #[test]
    fn pause_at_one_second_left_and_resume() {
        let mut timers = Timers::default();
        let id = timers.start(MIN, None, at(0)).unwrap();
        timers.pause(id, at(59)).unwrap();
        assert_eq!(
            timers.get(id).unwrap().remaining(at(1000)),
            Duration::from_secs(1),
            "paused time does not pass"
        );
        assert!(timers.refresh(at(1000)).is_empty());
        timers.resume(id, at(1000)).unwrap();
        assert!(timers.refresh(at(1000)).is_empty());
        assert_eq!(timers.refresh(at(1001)), [id]);
        assert!(
            timers.pause(id, at(1002)).is_err(),
            "a done timer cannot pause"
        );
        assert!(timers.resume(id, at(1002)).is_err());
    }

    #[test]
    fn adding_and_taking_time_never_goes_below_one_second() {
        let mut timers = Timers::default();
        let id = timers.start(MIN, None, at(0)).unwrap();
        timers.add(id, 60_000, at(10)).unwrap();
        assert_eq!(
            timers.get(id).unwrap().remaining(at(10)),
            Duration::from_secs(110)
        );
        assert_eq!(timers.get(id).unwrap().total(), Duration::from_secs(120));
        timers.add(id, -1_000_000, at(10)).unwrap();
        assert_eq!(
            timers.get(id).unwrap().remaining(at(10)),
            Duration::from_secs(1),
            "the floor"
        );
        timers.pause(id, at(10)).unwrap();
        timers.add(id, 5_000, at(10)).unwrap();
        assert_eq!(
            timers.get(id).unwrap().remaining(at(500)),
            Duration::from_secs(6)
        );
        assert!(timers.add(99, 1_000, at(10)).is_err());
    }

    #[test]
    fn restart_a_done_timer_and_cancel_or_dismiss() {
        let mut timers = Timers::default();
        let id = timers.start(MIN, None, at(0)).unwrap();
        timers.refresh(at(60));
        assert!(
            timers.add(id, 1_000, at(61)).is_err(),
            "done: restart instead"
        );
        timers.restart(id, at(100)).unwrap();
        assert_eq!(
            timers.get(id).unwrap().remaining(at(100)),
            MIN,
            "the full time again"
        );
        assert!(
            timers.dismiss(id).is_err(),
            "a running timer is not dismissed"
        );
        assert!(timers.cancel(77).is_err(), "unknown id");
        timers.refresh(at(160));
        timers.dismiss(id).unwrap();
        assert!(timers.timers.is_empty());
        assert!(timers.restart(id, at(0)).is_err());
    }

    #[test]
    fn at_most_twenty_timers_and_ids_keep_counting() {
        let mut timers = Timers::default();
        for _ in 0..MAX_TIMERS {
            timers.start(MIN, None, at(0)).unwrap();
        }
        assert!(timers.start(MIN, None, at(0)).is_err(), "the 21st");
        timers.cancel(1).unwrap();
        assert_eq!(timers.start(MIN, None, at(0)), Ok(21), "ids are not reused");
        timers.refresh(at(60));
        assert_eq!(timers.clear_done(), MAX_TIMERS);
        assert!(timers.timers.is_empty());
    }

    #[test]
    fn the_clock_jumping_forward_or_back() {
        let mut timers = Timers::default();
        let id = timers.start(MIN, None, at(100)).unwrap();
        assert!(
            timers.refresh(at(50)).is_empty(),
            "moved back: still running"
        );
        assert_eq!(
            timers.get(id).unwrap().remaining(at(50)),
            Duration::from_secs(110)
        );
        assert_eq!(
            timers.refresh(at(10_000)),
            [id],
            "moved far forward (sleep): done"
        );
        assert_eq!(
            timers.get(id).unwrap().state,
            State::Done {
                ended_at: millis(at(160))
            },
            "it ended at its own end time"
        );
    }

    #[test]
    fn the_nearest_and_the_next_up_with_ties() {
        let mut timers = Timers::default();
        let late = timers.start(MIN * 10, None, at(0)).unwrap();
        let soon = timers.start(MIN, None, at(0)).unwrap();
        let tie = timers.start(MIN, None, at(0)).unwrap();
        let paused = timers.start(MIN * 5, None, at(0)).unwrap();
        timers.pause(paused, at(0)).unwrap();
        assert_eq!(
            timers.nearest().unwrap().id,
            soon,
            "the lower id wins a tie"
        );
        assert_eq!(timers.next_up().unwrap().id, soon);
        timers.start(Duration::from_secs(1), None, at(0)).unwrap();
        timers.refresh(at(1));
        assert_eq!(timers.next_end(), Some(at(60)));
        for id in timers
            .timers
            .iter()
            .map(|timer| timer.id)
            .collect::<Vec<_>>()
        {
            if id != paused {
                timers.pause(id, at(1)).ok();
            }
        }
        let less_left = timers.start(MIN * 2, None, at(1)).unwrap();
        timers.pause(less_left, at(1)).unwrap();
        assert_eq!(timers.nearest(), None);
        assert_eq!(
            timers.next_up().unwrap().id,
            soon,
            "no running one: the paused one with the least left, the lower id on a tie"
        );
        timers.cancel(soon).unwrap();
        timers.cancel(tie).unwrap();
        assert_eq!(timers.next_up().unwrap().id, less_left);
        timers.cancel(less_left).unwrap();
        timers.cancel(paused).unwrap();
        timers.cancel(late).unwrap();
        assert_eq!(timers.next_up(), None, "only a done timer left");
        assert_eq!(Timers::default().nearest(), None);
        assert_eq!(Timers::default().next_up(), None);
        assert_eq!(Timers::default().next_end(), None);
    }

    fn shown(timers: &Timers) -> Vec<u32> {
        timers.sorted().iter().map(|timer| timer.id).collect()
    }

    #[test]
    fn the_newest_timer_is_shown_first_whatever_its_state() {
        let mut timers = Timers::default();
        assert!(timers.sorted().is_empty());
        let done = timers.start(Duration::from_secs(1), None, at(0)).unwrap();
        assert_eq!(shown(&timers), [done], "a single timer");
        let paused = timers.start(MIN * 5, None, at(0)).unwrap();
        timers.pause(paused, at(0)).unwrap();
        let running = timers.start(MIN * 10, None, at(0)).unwrap();
        timers.refresh(at(1));
        assert!(timers.get(done).unwrap().is_done());
        assert_eq!(shown(&timers), [running, paused, done]);
        let newest = timers.start(MIN * 60, None, at(2)).unwrap();
        assert_eq!(
            shown(&timers),
            [newest, running, paused, done],
            "a new timer comes first, even when it ends last"
        );
        timers.restart(done, at(3)).unwrap();
        timers.resume(paused, at(3)).unwrap();
        assert_eq!(
            shown(&timers),
            [newest, running, paused, done],
            "restarting or resuming does not move a timer"
        );
        timers.cancel(running).unwrap();
        assert_eq!(shown(&timers), [newest, paused, done]);
    }

    /// One timer of 1 s started at 0 s, so it ended at 1 s.
    fn ended_at_one() -> (Timers, u32) {
        let mut timers = Timers::default();
        let id = timers.start(Duration::from_secs(1), None, at(0)).unwrap();
        assert_eq!(timers.refresh(at(1)), [id]);
        (timers, id)
    }

    #[test]
    fn a_done_timer_goes_exactly_at_the_end_of_each_period() {
        for keep in [KeepDone::Hour, KeepDone::Day, KeepDone::Week] {
            let span = keep.duration().unwrap();
            let end = at(1);
            let (mut timers, id) = ended_at_one();
            assert_eq!(timers.next_expiry(keep), Some(end + span), "{keep:?}");
            assert!(timers.sweep(keep, end).is_empty(), "{keep:?} just ended");
            let just_before = end + span - Duration::from_millis(1);
            assert!(
                timers.sweep(keep, just_before).is_empty(),
                "{keep:?} 1 ms before"
            );
            assert_eq!(timers.sweep(keep, end + span), [id], "{keep:?} exactly");
            assert!(timers.timers.is_empty());
            let (mut timers, id) = ended_at_one();
            assert_eq!(
                timers.sweep(keep, end + span * 3),
                [id],
                "{keep:?} long after"
            );
            assert_eq!(timers.next_expiry(keep), None, "{keep:?} nothing left");
        }
    }

    #[test]
    fn an_end_announced_late_is_kept_a_full_period_from_the_announce() {
        let keep = KeepDone::Day;
        let day = keep.duration().unwrap();
        for late in [
            Duration::from_millis(1),
            Duration::from_secs(1800),
            day,
            day * 3,
        ] {
            let mut timers = Timers::default();
            let id = timers.start(Duration::from_secs(1), None, at(0)).unwrap();
            let announced = at(1) + late;
            assert_eq!(timers.refresh(announced), [id], "{late:?}");
            let timer = timers.get(id).unwrap();
            assert_eq!(
                timer.state,
                State::Done {
                    ended_at: millis(at(1))
                },
                "{late:?}: the end stays the planned one"
            );
            assert_eq!(timer.kept_from, Some(millis(announced)), "{late:?}");
            assert!(timers.sweep(keep, announced).is_empty(), "{late:?}");
            assert_eq!(timers.next_expiry(keep), Some(announced + day), "{late:?}");
            let just_before = announced + day - Duration::from_millis(1);
            assert!(timers.sweep(keep, just_before).is_empty(), "{late:?}");
            assert_eq!(timers.sweep(keep, announced + day), [id], "{late:?}");
        }
    }

    #[test]
    fn an_end_on_time_has_no_base_and_a_restart_clears_one() {
        let (mut timers, id) = ended_at_one();
        assert_eq!(timers.get(id).unwrap().kept_from, None, "on time");
        timers.restart(id, at(10)).unwrap();
        timers.refresh(at(500));
        assert_eq!(timers.get(id).unwrap().kept_from, Some(millis(at(500))));
        timers.restart(id, at(600)).unwrap();
        assert_eq!(timers.get(id).unwrap().kept_from, None, "restarted");
        assert_eq!(timers.refresh(at(601)), [id]);
        assert_eq!(
            timers.next_expiry(KeepDone::Hour),
            Some(at(601 + 3600)),
            "the old base is gone"
        );
    }

    #[test]
    fn forever_keeps_every_done_timer() {
        let (mut timers, _) = ended_at_one();
        let far = at(3000 * 365 * 86_400);
        assert!(timers.sweep(KeepDone::Forever, far).is_empty());
        assert_eq!(timers.next_expiry(KeepDone::Forever), None);
        assert_eq!(timers.timers.len(), 1);
    }

    #[test]
    fn huge_times_from_a_damaged_file_neither_panic_nor_remove_a_timer() {
        // Past year 30828 on Windows, still representable on Unix: either way no panic.
        let far = at(3000 * 365 * 86_400);
        for ms in [u64::MAX, u64::MAX - 1, u64::MAX / 2] {
            let mut timers = Timers::default();
            let running = timers.start(MIN, None, at(0)).unwrap();
            timers.find(running).unwrap().state = State::Running { ends_at: ms };
            let ended = timers.start(MIN, None, at(0)).unwrap();
            timers.find(ended).unwrap().state = State::Done { ended_at: ms };
            let kept = timers.start(MIN, None, at(0)).unwrap();
            let timer = timers.find(kept).unwrap();
            timer.state = State::Done { ended_at: 1 };
            timer.kept_from = Some(ms);

            assert!(timers.next_end().is_none_or(|end| end > far), "{ms}");
            assert!(
                timers.next_expiry(KeepDone::Hour).is_none_or(|at| at > far),
                "{ms}"
            );
            assert!(timers.refresh(far).is_empty(), "never due: {ms}");
            assert!(timers.sweep(KeepDone::Hour, far).is_empty(), "{ms}");
            assert_eq!(timers.timers.len(), 3);
        }
        assert_eq!(
            system_time(1_000),
            Some(UNIX_EPOCH + Duration::from_secs(1))
        );
    }

    #[test]
    fn huge_durations_from_a_damaged_file_resume_restart_and_add_without_ending() {
        let later = at(10 * 365 * 86_400);
        for ms in [u64::MAX, u64::MAX - 1] {
            let paused = |timers: &mut Timers| {
                let id = timers.start(MIN, None, at(0)).unwrap();
                timers.find(id).unwrap().state = State::Paused { remaining_ms: ms };
                id
            };
            let mut timers = Timers::default();
            let resumed = paused(&mut timers);
            timers.resume(resumed, at(1)).unwrap();
            let done = timers.start(MIN, None, at(0)).unwrap();
            let timer = timers.find(done).unwrap();
            timer.total_ms = ms;
            timer.state = State::Done { ended_at: 1 };
            timers.restart(done, at(1)).unwrap();
            let added_paused = paused(&mut timers);
            timers.add(added_paused, 60_000, at(1)).unwrap();
            let added_running = paused(&mut timers);
            timers.resume(added_running, at(1)).unwrap();
            timers.add(added_running, 60_000, at(1)).unwrap();
            let taken = paused(&mut timers);
            timers.find(taken).unwrap().total_ms = ms;
            timers.add(taken, -60_000, at(1)).unwrap();

            assert!(timers.refresh(later).is_empty(), "never due: {ms}");
            for id in [resumed, done, added_running] {
                assert!(timers.get(id).unwrap().is_running(), "{id} {ms}");
            }
            for id in [resumed, done, added_paused, added_running, taken] {
                let timer = timers.get(id).unwrap();
                let left = timer.remaining(later);
                assert!(
                    left > Duration::from_secs(1_000_000 * 365 * 86_400),
                    "{id} {ms}"
                );
            }
            for id in [added_paused, added_running, taken] {
                let timer = timers.get(id).unwrap();
                assert!(timer.total() >= timer.remaining(later), "{id} {ms}");
            }
        }
    }

    #[test]
    fn running_and_paused_timers_are_never_swept_whatever_their_age() {
        let mut timers = Timers::default();
        let running = timers
            .start(Duration::from_secs(86_400), None, at(0))
            .unwrap();
        let paused = timers.start(MIN, None, at(0)).unwrap();
        timers.pause(paused, at(1)).unwrap();
        let far = at(365 * 86_400);
        assert!(timers.sweep(KeepDone::Hour, far).is_empty());
        assert_eq!(timers.next_expiry(KeepDone::Hour), None, "none is done");
        assert!(timers.get(running).unwrap().is_running(), "never refreshed");
        assert!(timers.get(paused).is_some());
    }

    #[test]
    fn a_restarted_timer_is_not_swept_and_its_age_starts_again_at_its_next_end() {
        let (mut timers, id) = ended_at_one();
        timers.restart(id, at(3000)).unwrap();
        assert!(timers.sweep(KeepDone::Hour, at(3601)).is_empty(), "running");
        timers.refresh(at(3001));
        assert_eq!(timers.next_expiry(KeepDone::Hour), Some(at(3001 + 3600)));
        assert!(timers.sweep(KeepDone::Hour, at(3601)).is_empty());
        assert_eq!(timers.sweep(KeepDone::Hour, at(3001 + 3600)), [id]);
    }

    #[test]
    fn an_end_after_now_is_never_old() {
        let (mut timers, _) = ended_at_one();
        for back in [at(0), UNIX_EPOCH] {
            assert!(timers.sweep(KeepDone::Hour, back).is_empty(), "{back:?}");
        }
        assert_eq!(timers.timers.len(), 1);
    }

    #[test]
    fn many_timers_that_ended_together_go_together_and_the_newer_stay() {
        let mut timers = Timers::default();
        let together: Vec<u32> = (0..MAX_TIMERS - 2)
            .map(|_| timers.start(MIN, None, at(0)).unwrap())
            .collect();
        let later = timers.start(MIN * 2, None, at(0)).unwrap();
        let running = timers.start(MIN * 600, None, at(0)).unwrap();
        assert_eq!(timers.refresh(at(60)), together);
        timers.refresh(at(120));
        assert_eq!(timers.next_expiry(KeepDone::Hour), Some(at(60 + 3600)));
        assert_eq!(timers.sweep(KeepDone::Hour, at(60 + 3600)), together);
        assert_eq!(shown(&timers), [running, later]);
        assert_eq!(timers.sweep(KeepDone::Hour, at(120 + 3600)), [later]);
        assert_eq!(shown(&timers), [running]);
    }

    #[test]
    fn a_pinned_done_timer_is_never_swept_and_an_unpin_starts_a_full_period() {
        const HOUR: u64 = 3600;
        let (mut timers, id) = ended_at_one();
        timers.set_pinned(id, true, at(1)).unwrap();
        timers.set_pinned(id, true, at(1)).unwrap();
        let far = 1 + 30 * 86_400;
        for keep in KeepDone::ALL {
            assert!(timers.sweep(keep, at(far)).is_empty(), "{keep:?}");
            assert_eq!(timers.next_expiry(keep), None, "{keep:?}");
        }
        timers.set_pinned(id, false, at(far)).unwrap();
        assert!(
            timers.sweep(KeepDone::Hour, at(far)).is_empty(),
            "the unpin removes nothing at once"
        );
        assert_eq!(timers.next_expiry(KeepDone::Hour), Some(at(far + HOUR)));
        assert!(
            timers.sweep(KeepDone::Hour, at(far + HOUR - 1)).is_empty(),
            "1 s before"
        );
        timers.set_pinned(id, true, at(far + 10)).unwrap();
        assert!(
            timers.sweep(KeepDone::Hour, at(far + 10 * HOUR)).is_empty(),
            "pinned again"
        );
        assert_eq!(timers.next_expiry(KeepDone::Hour), None);
        let again = far + 20 * HOUR;
        timers.set_pinned(id, false, at(again)).unwrap();
        assert!(timers.sweep(KeepDone::Forever, at(again * 2)).is_empty());
        assert!(
            timers.sweep(KeepDone::Week, at(again + HOUR)).is_empty(),
            "a full week from the second unpin"
        );
        assert!(
            timers
                .sweep(KeepDone::Hour, at(again + HOUR - 1))
                .is_empty()
        );
        assert_eq!(timers.sweep(KeepDone::Hour, at(again + HOUR)), [id]);
        assert_eq!(
            timers.set_pinned(id, true, at(again)),
            Err(format!("there is no timer {id}"))
        );
    }

    #[test]
    fn an_unpin_within_the_period_restarts_it_and_others_move_nothing() {
        let (mut timers, id) = ended_at_one();
        timers.set_pinned(id, true, at(1)).unwrap();
        timers.set_pinned(id, false, at(1801)).unwrap();
        assert_eq!(
            timers.next_expiry(KeepDone::Hour),
            Some(at(1801 + 3600)),
            "half an hour in: a full hour from the unpin"
        );
        timers.set_pinned(id, false, at(3000)).unwrap();
        assert_eq!(
            timers.next_expiry(KeepDone::Hour),
            Some(at(1801 + 3600)),
            "an unpin of an unpinned timer moves nothing"
        );
        let (mut timers, id) = ended_at_one();
        timers.set_pinned(id, true, at(1)).unwrap();
        timers.set_pinned(id, false, at(0)).unwrap();
        assert_eq!(
            timers.get(id).unwrap().kept_from,
            None,
            "the clock went back: the end stays the base"
        );
        let mut timers = Timers::default();
        let running = timers.start(MIN, None, at(0)).unwrap();
        timers.set_pinned(running, true, at(0)).unwrap();
        timers.set_pinned(running, false, at(30)).unwrap();
        assert_eq!(timers.get(running).unwrap().kept_from, None, "not done");
        timers.refresh(at(60));
        assert_eq!(timers.next_expiry(KeepDone::Hour), Some(at(60 + 3600)));
    }

    #[test]
    fn a_pin_holds_through_every_state_and_only_on_its_own_timer() {
        let mut timers = Timers::default();
        let pinned = timers.start(MIN, Some("tea".into()), at(0)).unwrap();
        let other = timers.start(MIN, None, at(0)).unwrap();
        timers.set_pinned(pinned, true, at(0)).unwrap();
        timers.pause(pinned, at(10)).unwrap();
        timers.resume(pinned, at(20)).unwrap();
        timers.add(pinned, 1_000, at(20)).unwrap();
        timers.refresh(at(1000));
        assert!(timers.get(pinned).unwrap().pinned, "done");
        timers.restart(pinned, at(1000)).unwrap();
        assert!(timers.get(pinned).unwrap().pinned, "restarted");
        assert!(!timers.get(other).unwrap().pinned);
        assert_eq!(timers.sweep(KeepDone::Hour, at(1060 + 3600)), [other]);
        assert_eq!(timers.refresh(at(2000)), [pinned]);
        assert!(timers.sweep(KeepDone::Hour, at(100_000)).is_empty());
        assert_eq!(
            timers.clear_done(),
            1,
            "clearing by hand takes a pinned one"
        );
    }

    #[test]
    fn the_order_survives_ids_that_wrap() {
        let mut timers = Timers {
            next_id: u32::MAX,
            ..Timers::default()
        };
        let before_wrap = timers.start(MIN, None, at(0)).unwrap();
        let after_wrap = timers.start(MIN, None, at(0)).unwrap();
        assert_eq!((before_wrap, after_wrap), (u32::MAX, 1));
        assert_eq!(shown(&timers), [after_wrap, before_wrap]);
    }
}
