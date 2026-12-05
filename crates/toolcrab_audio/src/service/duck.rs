//! Ducking: the ramp that lowers other apps while a dictation records and brings them back,
//! and the gain of a ducked app. Pure: the time is passed in.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use toolcrab_core::duck::fraction;
use toolcrab_platform::AppId;

use super::volume::{Setting, duck_denial, gain_of_percent};

/// How long a full fall from 1 to 0 takes; a shorter one takes its share.
pub const FALL: Duration = Duration::from_millis(200);
/// How long a full rise from 0 to 1 takes; a shorter one takes its share.
pub const RISE: Duration = Duration::from_millis(500);

/// The factor apps' volumes are multiplied with over time: linear from `from` at `start` to
/// `to` after `length`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ramp {
    pub from: f32,
    pub to: f32,
    pub start: Instant,
    pub length: Duration,
    /// The length of a full fall (see `FALL`).
    pub fall: Duration,
    /// The length of a full rise (see `RISE`).
    pub rise: Duration,
}

impl Ramp {
    /// At 1 (nothing lowered) and settled, with the `FALL` and `RISE` lengths.
    pub fn idle(now: Instant) -> Self {
        Self::with_lengths(now, FALL, RISE)
    }

    /// At 1 and settled, a full fall taking `fall` and a full rise `rise`.
    pub fn with_lengths(now: Instant, fall: Duration, rise: Duration) -> Self {
        Self {
            from: 1.0,
            to: 1.0,
            start: now,
            length: Duration::ZERO,
            fall,
            rise,
        }
    }

    /// The factor at `now`: `from` until `start`, `to` from the end on.
    pub fn factor(&self, now: Instant) -> f32 {
        if self.settled(now) {
            return self.to;
        }
        let done =
            now.saturating_duration_since(self.start).as_secs_f32() / self.length.as_secs_f32();
        self.from + (self.to - self.from) * done.clamp(0.0, 1.0)
    }

    /// True once the ramp has reached `to`.
    pub fn settled(&self, now: Instant) -> bool {
        now >= self.start + self.length
    }

    /// Heads for `target` (see `toolcrab_core::duck::fraction`) from the factor at `now`, so a
    /// reversal mid-way continues smoothly; the length is the full one times the distance.
    pub fn toward(&mut self, target: f32, now: Instant) {
        let target = fraction(target);
        if target == self.to {
            return;
        }
        let from = self.factor(now);
        let full = if target < from { self.fall } else { self.rise };
        *self = Self {
            from,
            to: target,
            start: now,
            length: full.mul_f32((target - from).abs()),
            ..*self
        };
    }

    /// What the planner needs at `now`; `playing` are the apps that play sound now.
    pub fn duck(&self, now: Instant, playing: BTreeSet<String>) -> Duck {
        let factor = self.factor(now);
        Duck {
            factor,
            active: factor < 1.0 || !self.settled(now),
            playing,
        }
    }
}

/// The ducking as the tap planner sees it at one moment.
#[derive(Debug, Clone, PartialEq)]
pub struct Duck {
    /// The factor app volumes are multiplied with (1: not lowered).
    pub factor: f32,
    /// Lowering or coming back: apps that play get a tap even at their default setting.
    pub active: bool,
    /// The apps (keys) that play sound now.
    pub playing: BTreeSet<String>,
}

impl Duck {
    /// Nothing lowered: the plan is as without ducking.
    pub const NONE: Duck = Duck {
        factor: 1.0,
        active: false,
        playing: BTreeSet::new(),
    };
}

/// True when the app (key) is lowered by a duck: never call apps (even where the user allows
/// controlling them), music production apps or Toolcrab (see `duck_denial`).
pub fn duckable(app: &str) -> bool {
    duck_denial(&AppId::parse(app)).is_none()
}

/// The gain of an app at `setting` lowered by `factor` (clamped to 0..=1): the volume curve
/// at `volume × factor`, so the fall sounds even; 0 when muted.
pub fn ducked_gain(setting: &Setting, factor: f32) -> f32 {
    if setting.muted {
        return 0.0;
    }
    gain_of_percent(f32::from(setting.volume) * fraction(factor))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    fn close(got: f32, want: f32) -> bool {
        (got - want).abs() < 1e-4
    }

    #[test]
    fn an_idle_ramp_is_settled_at_1() {
        let now = Instant::now();
        let ramp = Ramp::idle(now);
        assert_eq!(ramp.factor(now), 1.0);
        assert!(ramp.settled(now));
        assert_eq!((ramp.fall, ramp.rise), (FALL, RISE));
        let duck = ramp.duck(now, BTreeSet::new());
        assert!(!duck.active);
        assert_eq!(duck, Duck::NONE);
    }

    #[test]
    fn a_fall_before_at_mid_end_and_past_its_end() {
        let t0 = Instant::now() + Duration::from_secs(1);
        let mut ramp = Ramp::idle(t0);
        ramp.toward(0.0, t0);
        assert_eq!(ramp.length, FALL, "a full fall");
        assert_eq!(ramp.factor(t0 - MS), 1.0, "before the start");
        assert_eq!(ramp.factor(t0), 1.0, "at the start");
        assert!(!ramp.settled(t0));
        assert!(close(ramp.factor(t0 + FALL / 2), 0.5), "mid-way");
        assert!(close(ramp.factor(t0 + FALL / 4), 0.75), "a quarter");
        assert_eq!(ramp.factor(t0 + FALL), 0.0, "at the end");
        assert!(ramp.settled(t0 + FALL));
        assert_eq!(ramp.factor(t0 + FALL * 10), 0.0, "past the end");
    }

    #[test]
    fn a_partial_fall_takes_its_share_of_the_full_length() {
        let t0 = Instant::now();
        let mut ramp = Ramp::idle(t0);
        ramp.toward(0.2, t0);
        assert!(close(ramp.length.as_secs_f32(), 0.16));
        assert!(close(ramp.factor(t0 + FALL.mul_f32(0.4)), 0.6));
        assert_eq!(ramp.factor(t0 + FALL), 0.2);
        ramp.toward(1.0, t0 + FALL);
        assert!(close(ramp.length.as_secs_f32(), 0.4), "the rise back");
        assert!(close(ramp.factor(t0 + FALL + RISE.mul_f32(0.4)), 0.6));
        assert_eq!(ramp.factor(t0 + FALL + RISE), 1.0);
    }

    #[test]
    fn a_reversal_mid_fall_continues_from_the_current_factor() {
        let t0 = Instant::now();
        let mut ramp = Ramp::with_lengths(t0, 100 * MS, 400 * MS);
        ramp.toward(0.0, t0);
        let mid = t0 + 25 * MS;
        assert!(close(ramp.factor(mid), 0.75));
        ramp.toward(1.0, mid);
        assert!(close(ramp.from, 0.75), "no jump");
        assert!(close(ramp.factor(mid), 0.75));
        assert_eq!(ramp.length, (400 * MS).mul_f32(ramp.to - ramp.from));
        assert!(
            close(ramp.length.as_secs_f32(), 0.1),
            "a quarter of the full rise"
        );
        assert!(!ramp.settled(mid + 99 * MS));
        assert_eq!(ramp.factor(mid + 100 * MS), 1.0);
        ramp.toward(0.0, mid + 50 * MS);
        assert!(close(ramp.from, 0.875), "start-stop-start stays continuous");
        assert!(close(ramp.length.as_secs_f32(), 0.0875));
    }

    #[test]
    fn heading_where_it_already_is_settles_at_once() {
        let t0 = Instant::now();
        let mut ramp = Ramp::idle(t0);
        ramp.toward(1.0, t0);
        assert!(ramp.settled(t0));
        ramp.toward(0.4, t0);
        let end = t0 + FALL;
        ramp.toward(0.4, end);
        assert_eq!(ramp.start, t0, "the same target keeps its ramp");
        let mut at_rest = Ramp {
            from: 0.4,
            to: 0.4,
            start: end,
            length: Duration::ZERO,
            ..ramp
        };
        at_rest.toward(0.4 + f32::EPSILON, end);
        assert!(at_rest.length < MS, "a tiny distance is near instant");
        assert!(at_rest.settled(end + MS));
    }

    #[test]
    fn targets_out_of_range_are_clamped_and_nan_is_no_duck() {
        let t0 = Instant::now();
        let mut ramp = Ramp::idle(t0);
        ramp.toward(-3.0, t0);
        assert_eq!((ramp.to, ramp.length), (0.0, FALL));
        ramp.toward(f32::NAN, t0 + FALL);
        assert_eq!((ramp.to, ramp.length), (1.0, RISE));
        ramp.toward(9.0, t0 + FALL);
        assert_eq!(ramp.to, 1.0);
    }

    #[test]
    fn zero_lengths_jump_and_settle_at_once() {
        let t0 = Instant::now();
        let mut ramp = Ramp::with_lengths(t0, Duration::ZERO, Duration::ZERO);
        ramp.toward(0.3, t0);
        assert_eq!(ramp.factor(t0), 0.3);
        assert!(ramp.settled(t0));
        assert!(
            ramp.duck(t0, BTreeSet::new()).active,
            "lowered while below 1"
        );
    }

    #[test]
    fn the_duck_is_active_while_lowered_or_moving() {
        let t0 = Instant::now();
        let mut ramp = Ramp::idle(t0);
        ramp.toward(0.2, t0);
        let playing = BTreeSet::from(["a".to_string()]);
        let starting = ramp.duck(t0, playing.clone());
        assert_eq!(starting.factor, 1.0);
        assert!(starting.active, "the fall has begun");
        assert_eq!(starting.playing, playing);
        assert!(ramp.duck(t0 + FALL, BTreeSet::new()).active, "held low");
        ramp.toward(1.0, t0 + FALL);
        let back = ramp.start + ramp.length;
        assert!(ramp.duck(back - MS, BTreeSet::new()).active, "still rising");
        assert!(!ramp.duck(back, BTreeSet::new()).active, "back and settled");
    }

    #[test]
    fn ducked_gain_follows_the_volume_curve() {
        for volume in [0, 1, 20, 50, 99, 100, 101, 150, 200] {
            let setting = Setting::new(volume, false);
            assert_eq!(ducked_gain(&setting, 1.0), setting.gain(), "{volume}%");
            assert_eq!(ducked_gain(&setting, 0.0), 0.0, "{volume}%");
        }
        assert_eq!(ducked_gain(&Setting::new(80, true), 1.0), 0.0, "muted");
        assert_eq!(ducked_gain(&Setting::new(80, true), 0.5), 0.0, "muted");
        let boosted = Setting::new(150, false);
        assert!(close(
            ducked_gain(&boosted, 0.2),
            Setting::new(30, false).gain()
        ));
        assert!(
            close(ducked_gain(&Setting::default(), 0.5), 0.25),
            "the curve, not linear"
        );
        assert!(
            close(ducked_gain(&boosted, 0.8), 1.2),
            "above 100 % stays linear"
        );
        assert_eq!(ducked_gain(&boosted, 2.0), boosted.gain(), "clamped to 1");
        assert_eq!(ducked_gain(&boosted, -1.0), 0.0, "clamped to 0");
        assert_eq!(
            ducked_gain(&boosted, f32::NAN),
            boosted.gain(),
            "NaN lowers nothing"
        );
    }
}
