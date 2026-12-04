//! A damped spring as a pure function of time, and a value animated by it (or, with Reduce
//! Motion, by a short linear fade). Interrupting starts from the current value and speed, so
//! the motion never jumps.

use std::f32::consts::TAU;

use super::tuning::{REDUCED_FADE, SETTLE_DISTANCE, SETTLE_SPEED};

/// A spring by its response (seconds for one undamped swing) and damping ratio (1 = critically
/// damped, below 1 = overshoots).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spring {
    pub response: f32,
    pub damping: f32,
}

impl Spring {
    /// Position and speed at `t` seconds for a start at `from` with speed `velocity` towards
    /// `to`.
    pub fn sample(&self, from: f32, velocity: f32, to: f32, t: f32) -> (f32, f32) {
        let omega = TAU / self.response.max(f32::EPSILON);
        let zeta = self.damping.max(0.0);
        let offset = from - to;
        let t = t.max(0.0);
        if zeta < 1.0 {
            let damped = omega * (1.0 - zeta * zeta).sqrt();
            let a = offset;
            let b = (velocity + zeta * omega * a) / damped;
            let decay = (-zeta * omega * t).exp();
            let (sin, cos) = (damped * t).sin_cos();
            let position = to + decay * (a * cos + b * sin);
            let speed = decay
                * ((b * damped - zeta * omega * a) * cos - (a * damped + zeta * omega * b) * sin);
            (position, speed)
        } else {
            // Critically damped (over-damped values are treated the same: no bounce).
            let b = velocity + omega * offset;
            let decay = (-omega * t).exp();
            let position = to + (offset + b * t) * decay;
            let speed = (b - omega * (offset + b * t)) * decay;
            (position, speed)
        }
    }
}

/// A moment on the animation clock, in seconds. f64 keeps millisecond steps over months of
/// uptime, where f32 is down to 31 ms after three days; only differences become f32.
pub type Time = f64;

/// How an `Animated` value moves.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Motion {
    Spring(Spring),
    /// Linear at one full unit per `REDUCED_FADE` seconds (Reduce Motion).
    Fade,
}

/// A value moving towards a target. Times are seconds on the caller's clock.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Animated {
    from: f32,
    velocity: f32,
    to: f32,
    started: Time,
    motion: Motion,
}

impl Animated {
    /// A value resting at `value`.
    pub fn at(value: f32) -> Self {
        Self {
            from: value,
            velocity: 0.0,
            to: value,
            started: 0.0,
            motion: Motion::Fade,
        }
    }

    pub fn target(&self) -> f32 {
        self.to
    }

    /// Position and speed at time `now`.
    pub fn sample(&self, now: Time) -> (f32, f32) {
        let t = (now - self.started).max(0.0) as f32;
        match self.motion {
            Motion::Spring(spring) => spring.sample(self.from, self.velocity, self.to, t),
            Motion::Fade => {
                let distance = self.to - self.from;
                let step = t / REDUCED_FADE;
                // A tiny tolerance: clock subtraction in f32 lands just short of the end.
                if step >= distance.abs() - 1e-4 {
                    (self.to, 0.0)
                } else {
                    let direction = distance.signum();
                    (self.from + direction * step, direction / REDUCED_FADE)
                }
            }
        }
    }

    /// The value at `now`; exactly the target once settled, so a spring's residue never
    /// reads as "still a little out".
    pub fn value(&self, now: Time) -> f32 {
        let (position, speed) = self.sample(now);
        if self.at_rest(position, speed) {
            self.to
        } else {
            position
        }
    }

    /// True when the value is at its target and at rest.
    pub fn settled(&self, now: Time) -> bool {
        let (position, speed) = self.sample(now);
        self.at_rest(position, speed)
    }

    fn at_rest(&self, position: f32, speed: f32) -> bool {
        (position - self.to).abs() < SETTLE_DISTANCE && speed.abs() < SETTLE_SPEED
    }

    /// Moves towards `to` from where the value is now, keeping its speed (no jump).
    pub fn retarget(&mut self, to: f32, motion: Motion, now: Time) {
        if to == self.to && motion == self.motion {
            return;
        }
        let (position, speed) = self.sample(now);
        *self = Self {
            from: position,
            velocity: if matches!(motion, Motion::Fade) {
                0.0
            } else {
                speed
            },
            to,
            started: now,
            motion,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::tuning::*;

    const EXPAND: Spring = Spring {
        response: EXPAND_RESPONSE,
        damping: EXPAND_DAMPING,
    };
    const COLLAPSE: Spring = Spring {
        response: COLLAPSE_RESPONSE,
        damping: COLLAPSE_DAMPING,
    };

    fn samples(spring: Spring, from: f32, to: f32, seconds: f32) -> Vec<f32> {
        (0..=(seconds * 1000.0) as usize)
            .map(|ms| spring.sample(from, 0.0, to, ms as f32 / 1000.0).0)
            .collect()
    }

    #[test]
    fn both_springs_start_where_they_start_and_end_at_the_target() {
        for spring in [EXPAND, COLLAPSE] {
            assert_eq!(spring.sample(0.0, 0.0, 1.0, 0.0), (0.0, 0.0));
            let (end, speed) = spring.sample(0.0, 0.0, 1.0, 2.0);
            assert!(
                (end - 1.0).abs() < 1e-4 && speed.abs() < 1e-3,
                "{spring:?}: {end} {speed}"
            );
        }
    }

    #[test]
    fn expand_overshoots_a_little_and_settles_within_about_half_a_second() {
        let curve = samples(EXPAND, 0.0, 1.0, 1.0);
        let peak = curve.iter().copied().fold(0.0, f32::max);
        assert!(peak > 1.0, "a visible bounce: {peak}");
        assert!(peak < 1.04, "but small: {peak}");
        let settled = curve
            .iter()
            .rposition(|value| (value - 1.0).abs() >= SETTLE_DISTANCE * 10.0)
            .unwrap();
        assert!(settled < 550, "near rest after {settled} ms");
        assert!(settled > 250, "not instant: {settled} ms");
    }

    #[test]
    fn collapse_falls_without_a_bounce() {
        let curve = samples(COLLAPSE, 1.0, 0.0, 1.0);
        assert!(
            curve.windows(2).all(|pair| pair[1] <= pair[0] + 1e-6),
            "monotonic"
        );
        assert!(
            curve.iter().all(|value| *value >= -1e-6),
            "never below the target"
        );
        let done = curve.iter().position(|value| *value < 0.01).unwrap();
        assert!(done < 400, "nearly closed after {done} ms");
    }

    #[test]
    fn speed_matches_the_slope_of_the_position() {
        for spring in [EXPAND, COLLAPSE] {
            for t in [0.02, 0.1, 0.3] {
                let (before, _) = spring.sample(0.2, 1.5, 1.0, t - 0.0005);
                let (after, _) = spring.sample(0.2, 1.5, 1.0, t + 0.0005);
                let (_, speed) = spring.sample(0.2, 1.5, 1.0, t);
                assert!(
                    ((after - before) / 0.001 - speed).abs() < 0.05,
                    "{spring:?} at {t}"
                );
            }
        }
    }

    #[test]
    fn retargeting_mid_motion_continues_from_the_current_value() {
        let mut value = Animated::at(0.0);
        value.retarget(1.0, Motion::Spring(EXPAND), 0.0);
        let (middle, speed) = value.sample(0.1);
        value.retarget(0.0, Motion::Spring(COLLAPSE), 0.1);
        let (start, start_speed) = value.sample(0.1);
        assert!((start - middle).abs() < 1e-6, "no jump");
        assert!((start_speed - speed).abs() < 1e-4, "keeps its speed");
        assert!(value.value(2.0).abs() < 1e-3, "then goes to the new target");
    }

    #[test]
    fn retargeting_to_the_same_target_changes_nothing() {
        let mut value = Animated::at(0.0);
        value.retarget(1.0, Motion::Spring(EXPAND), 0.0);
        let before = value;
        value.retarget(1.0, Motion::Spring(EXPAND), 0.2);
        assert_eq!(value, before, "the motion is not restarted");
    }

    #[test]
    fn reduced_motion_fades_linearly_in_the_fade_time() {
        let fade = Time::from(REDUCED_FADE);
        let mut value = Animated::at(0.0);
        value.retarget(1.0, Motion::Fade, 1.0);
        assert_eq!(value.value(1.0), 0.0);
        assert!((value.value(1.0 + fade / 2.0) - 0.5).abs() < 1e-5);
        assert_eq!(value.value(1.0 + fade), 1.0);
        assert!(value.settled(1.0 + fade));
        assert!(!value.settled(1.0 + fade * 0.9));
        value.retarget(0.0, Motion::Fade, 1.0 + fade);
        assert_eq!(value.value(1.0 + 2.0 * fade), 0.0, "and back the same way");
    }

    #[test]
    fn a_smaller_size_after_a_larger_one_moves_through_the_sizes_between() {
        let resize = Spring {
            response: RESIZE_RESPONSE,
            damping: RESIZE_DAMPING,
        };
        let mut height = Animated::at(300.0);
        height.retarget(200.0, Motion::Spring(resize), 1.0);
        assert!(!height.settled(1.0), "a new target is not settled at once");
        let mut last = 300.0;
        for frame in 1..=12 {
            let value = height.value(1.0 + Time::from(frame) / 60.0);
            assert!(value < last, "frame {frame}: keeps shrinking");
            assert!(
                value > 200.0 && value < 300.0,
                "frame {frame}: {value} between"
            );
            last = value;
        }
        assert!((height.value(3.0) - 200.0).abs() < 0.5, "and arrives");
    }

    #[test]
    fn a_larger_size_after_a_smaller_one_also_moves_through_the_sizes_between() {
        let resize = Spring {
            response: RESIZE_RESPONSE,
            damping: RESIZE_DAMPING,
        };
        let mut width = Animated::at(480.0);
        width.retarget(560.0, Motion::Spring(resize), 0.0);
        let value = width.value(0.05);
        assert!(value > 480.0 && value < 560.0, "{value}");
    }

    #[test]
    fn a_settled_spring_reads_exactly_its_target_and_a_moving_one_does_not_snap() {
        let mut value = Animated::at(1.0);
        value.retarget(0.0, Motion::Spring(EXPAND), 0.0);
        let frames: Vec<Time> = (0..=180).map(|frame| Time::from(frame) / 60.0).collect();
        let first_settled = frames
            .iter()
            .copied()
            .find(|now| value.settled(*now))
            .expect("settles within three seconds");
        let (residue, _) = value.sample(first_settled);
        assert!(residue != 0.0, "the raw spring is not yet exactly back");
        assert_eq!(value.value(first_settled), 0.0);
        assert_eq!(value.value(3.0), 0.0, "and stays there");
        for now in frames.iter().copied().filter(|now| !value.settled(*now)) {
            assert_eq!(value.value(now), value.sample(now).0, "at {now}");
        }
        let last_moving = frames
            .iter()
            .copied()
            .rfind(|now| *now < first_settled)
            .unwrap();
        assert!(value.value(last_moving) != 0.0, "just before, still moving");
    }

    #[test]
    fn a_motion_after_weeks_of_uptime_moves_each_frame_as_one_at_the_start() {
        let frames = |start: Time| {
            let mut value = Animated::at(0.0);
            value.retarget(1.0, Motion::Spring(EXPAND), start);
            (0..=30)
                .map(|frame| value.value(start + Time::from(frame) / 120.0))
                .collect::<Vec<_>>()
        };
        let fresh = frames(0.0);
        for days in [3.0, 30.0, 365.0] {
            let late = frames(days * 86_400.0);
            for (frame, (a, b)) in fresh.iter().zip(&late).enumerate() {
                assert!(
                    (a - b).abs() < 1e-4,
                    "{days} days, frame {frame}: {a} vs {b}"
                );
            }
        }
    }

    #[test]
    fn a_resting_value_is_settled() {
        let value = Animated::at(0.4);
        assert!(value.settled(0.0));
        assert_eq!(value.value(10.0), 0.4);
    }
}
