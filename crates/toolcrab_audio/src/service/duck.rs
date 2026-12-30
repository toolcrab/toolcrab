//! Ducking: the ramp that lowers other apps while a dictation records and brings them back,
//! and the gain of a ducked app. Pure: the time is passed in.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use toolcrab_core::duck::fraction;
use toolcrab_platform::AppId;

use super::volume::{Setting, duck_denial, gain_of_percent};

/// How long a full fall from 1 to 0 takes; a shorter one takes its share.
pub const FALL: Duration = Duration::from_millis(500);
/// How long a full rise from 0 to 1 takes; a shorter one takes its share.
pub const RISE: Duration = Duration::from_millis(800);

/// The factor apps' volumes are multiplied with over time: from `from` at `start` to `to`
/// after `length`, eased at both ends ([`ease`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ramp {
    pub from: f32,
    pub to: f32,
    pub start: Instant,
    pub length: Duration,
    /// Held at `from` until [`Ramp::go`]: its taps are being made, and no gain is written
    /// meanwhile.
    pub waiting: bool,
    /// The length of a full fall (see [`FALL`]).
    pub fall: Duration,
    /// The length of a full rise (see [`RISE`]).
    pub rise: Duration,
}

impl Ramp {
    /// At 1 (nothing lowered) and settled, with the [`FALL`] and [`RISE`] lengths.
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
            waiting: false,
            fall,
            rise,
        }
    }

    /// The factor at `now`: `from` until `start` (and while waiting), `to` from the end on.
    pub fn factor(&self, now: Instant) -> f32 {
        if self.waiting {
            return self.from;
        }
        if self.settled(now) {
            return self.to;
        }
        self.from + (self.to - self.from) * progress(now, self.start, self.length)
    }

    /// The factor at `now` of a tap that joined the ducking at `joined` (`None`: it was there
    /// when the ramp began): it fades from 1 to `factor` over a full fall from then, so a tap
    /// that starts late never starts low.
    pub fn factor_joined(&self, now: Instant, joined: Option<Instant>) -> f32 {
        let factor = self.factor(now);
        match joined.map(|joined| progress(now, joined, self.fall)) {
            Some(done) if done < 1.0 => 1.0 - (1.0 - factor) * done,
            _ => factor,
        }
    }

    /// True once the ramp has reached `to`.
    pub fn settled(&self, now: Instant) -> bool {
        !self.waiting && now >= self.end()
    }

    /// When the ramp reaches `to` (once it goes).
    pub fn end(&self) -> Instant {
        self.start + self.length
    }

    /// True once the ramp and the fades of the taps that joined at `joined`
    /// ([`Self::factor_joined`]) are over: no gain changes any more.
    pub fn quiet(&self, now: Instant, joined: impl IntoIterator<Item = Instant>) -> bool {
        let end = joined
            .into_iter()
            .map(|at| at + self.fall)
            .fold(self.end(), Instant::max);
        self.settled(now) && now >= end
    }

    /// Starts a waiting ramp at `now`.
    pub fn go(&mut self, now: Instant) {
        if self.waiting {
            self.waiting = false;
            self.start = now;
        }
    }

    /// Heads for `target` (see [`toolcrab_core::duck::fraction`]) from the factor at `now`, so a
    /// reversal mid-way continues from the same value; the length is the full one times the
    /// distance.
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
            waiting: false,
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
            elsewhere: BTreeSet::new(),
            calls: false,
        }
    }
}

/// How far (0..=1, eased) a move of `length` begun at `start` is at `now`: smoothstep, so the
/// volume leaves and reaches each level without a corner. The factor is close to linear in
/// loudness (the gain is the factor squared, loudness about the gain to the power 0.6).
pub fn progress(now: Instant, start: Instant, length: Duration) -> f32 {
    if length.is_zero() {
        return 1.0;
    }
    let done = now.saturating_duration_since(start).as_secs_f32() / length.as_secs_f32();
    ease(done)
}

/// Smoothstep of `done` clamped to 0..=1: 0 and 1 at the ends, flat there, 0.5 mid-way.
pub fn ease(done: f32) -> f32 {
    let done = done.clamp(0.0, 1.0);
    done * done * (3.0 - 2.0 * done)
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
    /// The apps (keys) that play to another device than the default output themselves: a tap
    /// would move their sound to it ([`crate::service::volume::plays_elsewhere`]).
    pub elsewhere: BTreeSet<String>,
    /// Call apps are lowered too: the user allows controlling them (`[audio] allow_call_apps`).
    pub calls: bool,
}

impl Duck {
    /// Nothing lowered: the plan is as without ducking.
    pub const NONE: Duck = Duck {
        factor: 1.0,
        active: false,
        playing: BTreeSet::new(),
        elsewhere: BTreeSet::new(),
        calls: false,
    };
}

/// True when the app (key) is lowered by a duck: never music production apps or Toolcrab, and
/// call apps only with `allow_calls` (see [`duck_denial`]).
pub fn duckable(app: &str, allow_calls: bool) -> bool {
    duck_denial(&AppId::parse(app), allow_calls).is_none()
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
    fn ease_is_flat_at_both_ends_and_even_in_the_middle() {
        assert_eq!(ease(0.0), 0.0);
        assert_eq!(ease(1.0), 1.0);
        assert_eq!(ease(0.5), 0.5);
        assert!(close(ease(0.25), 0.15625));
        assert!(close(ease(0.25) + ease(0.75), 1.0), "symmetric");
        assert!(ease(0.01) < 0.001, "leaves 0 without a corner");
        assert!(1.0 - ease(0.99) < 0.001, "reaches 1 without a corner");
        assert_eq!((ease(-1.0), ease(2.0)), (0.0, 1.0), "clamped");
        let steps: Vec<f32> = (0..=100).map(|step| ease(step as f32 / 100.0)).collect();
        assert!(
            steps.windows(2).all(|pair| pair[0] <= pair[1]),
            "never back"
        );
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
        assert!(
            close(ramp.factor(t0 + FALL / 4), 0.84375),
            "a quarter, eased"
        );
        assert!(ramp.factor(t0 + MS) > 0.999, "a gentle start");
        assert!(ramp.factor(t0 + FALL - MS) < 0.001, "a gentle end");
        assert_eq!(ramp.factor(t0 + FALL), 0.0, "at the end");
        assert!(ramp.settled(t0 + FALL));
        assert_eq!(ramp.end(), t0 + FALL);
        assert_eq!(ramp.factor(t0 + FALL * 10), 0.0, "past the end");
    }

    #[test]
    fn a_partial_fall_takes_its_share_of_the_full_length() {
        let t0 = Instant::now();
        let mut ramp = Ramp::idle(t0);
        ramp.toward(0.2, t0);
        assert!(close(ramp.length.as_secs_f32(), 0.4));
        assert!(close(ramp.factor(t0 + FALL.mul_f32(0.4)), 0.6), "half way");
        assert_eq!(ramp.factor(t0 + FALL), 0.2);
        ramp.toward(1.0, t0 + FALL);
        assert!(close(ramp.length.as_secs_f32(), 0.64), "the rise back");
        assert!(close(ramp.factor(t0 + FALL + RISE.mul_f32(0.4)), 0.6));
        assert_eq!(ramp.factor(t0 + FALL + RISE), 1.0);
    }

    #[test]
    fn a_reversal_mid_fall_continues_from_the_current_value() {
        let t0 = Instant::now();
        let mut ramp = Ramp::with_lengths(t0, 100 * MS, 400 * MS);
        ramp.toward(0.0, t0);
        let mid = t0 + 25 * MS;
        let at_mid = ramp.factor(mid);
        assert!(close(at_mid, 0.84375));
        ramp.toward(1.0, mid);
        assert_eq!(ramp.from, at_mid, "no jump");
        assert_eq!(ramp.factor(mid), at_mid);
        assert!(ramp.factor(mid + MS) >= at_mid, "on its way up at once");
        assert!(ramp.factor(mid + MS) - at_mid < 0.001, "without a corner");
        assert_eq!(ramp.length, (400 * MS).mul_f32(ramp.to - ramp.from));
        assert!(
            close(ramp.length.as_secs_f32(), 0.0625),
            "its share of the rise"
        );
        assert!(!ramp.settled(mid + 62 * MS));
        assert_eq!(ramp.factor(mid + 63 * MS), 1.0);
        let back = mid + 50 * MS;
        let before = ramp.factor(back);
        assert!(close(before, at_mid + (1.0 - at_mid) * ease(0.8)));
        ramp.toward(0.0, back);
        assert_eq!(ramp.from, before, "start-stop-start stays continuous");
        assert_eq!(ramp.factor(back), before);
        assert!(close(ramp.length.as_secs_f32(), 0.1 * before));
    }

    #[test]
    fn a_waiting_ramp_holds_its_start_value_until_it_goes() {
        let t0 = Instant::now();
        let mut ramp = Ramp::idle(t0);
        ramp.toward(0.2, t0);
        ramp.waiting = true;
        let later = t0 + FALL * 3;
        assert_eq!(ramp.factor(later), 1.0, "held while its taps are made");
        assert!(!ramp.settled(later));
        assert!(ramp.duck(later, BTreeSet::new()).active, "taps are wanted");
        ramp.go(later);
        assert_eq!(ramp.start, later);
        assert_eq!(ramp.factor(later), 1.0, "the fall starts now");
        assert!(close(ramp.factor(later + FALL.mul_f32(0.4)), 0.6));
        assert_eq!(ramp.end(), later + ramp.length);
        ramp.go(later + FALL);
        assert_eq!(ramp.start, later, "a ramp that goes is not restarted");
        let mut reversed = Ramp::idle(t0);
        reversed.toward(0.2, t0);
        reversed.waiting = true;
        reversed.toward(1.0, later);
        assert_eq!(reversed.length, Duration::ZERO, "back where it waited");
        assert!(!reversed.waiting);
        assert!(reversed.settled(later));
    }

    #[test]
    fn a_tap_that_joins_late_fades_from_1_to_the_factor() {
        let t0 = Instant::now();
        let mut ramp = Ramp::idle(t0);
        ramp.toward(0.2, t0);
        assert_eq!(ramp.factor_joined(t0, None), 1.0);
        let settled = t0 + FALL;
        assert_eq!(
            ramp.factor_joined(settled, None),
            0.2,
            "there from the start"
        );
        let joined = settled + FALL;
        assert_eq!(ramp.factor_joined(joined, Some(joined)), 1.0, "starts at 1");
        assert!(ramp.factor_joined(joined + MS, Some(joined)) > 0.999);
        assert!(close(
            ramp.factor_joined(joined + FALL / 2, Some(joined)),
            0.6
        ));
        assert_eq!(ramp.factor_joined(joined + FALL, Some(joined)), 0.2);
        assert_eq!(ramp.factor_joined(joined + FALL * 9, Some(joined)), 0.2);
        let mid_fall = t0 + FALL / 4;
        let early = ramp.factor_joined(mid_fall + MS, Some(mid_fall));
        assert!(
            early <= 1.0 && early > ramp.factor(mid_fall + MS),
            "never below the ramp's"
        );
        ramp.toward(1.0, joined + FALL);
        let up = joined + FALL + RISE;
        assert_eq!(
            ramp.factor_joined(up, Some(joined)),
            1.0,
            "back with the rest"
        );
        let mut instant = Ramp::with_lengths(t0, Duration::ZERO, Duration::ZERO);
        instant.toward(0.3, t0);
        assert_eq!(
            instant.factor_joined(t0, Some(t0)),
            0.3,
            "no fade without a length"
        );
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
        let back = ramp.end();
        assert!(ramp.duck(back - MS, BTreeSet::new()).active, "still rising");
        assert!(!ramp.duck(back, BTreeSet::new()).active, "back and settled");
    }

    #[test]
    fn quiet_once_the_ramp_and_late_fades_are_over() {
        let t0 = Instant::now();
        let mut ramp = Ramp::idle(t0);
        assert!(ramp.quiet(t0, []), "idle");
        ramp.toward(0.2, t0);
        let end = ramp.end();
        assert!(!ramp.quiet(end - MS, []));
        assert!(ramp.quiet(end, []), "lowered: no hold");
        let joined = end - 10 * MS;
        assert!(!ramp.quiet(end, [joined]), "a late tap still fades");
        assert!(!ramp.quiet(joined + FALL - MS, [t0, joined]));
        assert!(ramp.quiet(joined + FALL, [t0, joined]));
        ramp.toward(1.0, end);
        let back = ramp.end();
        assert!(!ramp.quiet(back - MS, []));
        assert!(
            ramp.quiet(back, []),
            "back at 1: no hold, the taps linger or go"
        );
        ramp.waiting = true;
        assert!(!ramp.quiet(back + FALL, []), "waiting is not quiet");
    }

    #[test]
    fn call_apps_are_lowered_only_when_allowed_and_music_production_never() {
        for (app, as_default, with_calls) in [
            ("com.apple.Music", true, true),
            ("exe:/usr/bin/mpv", true, true),
            ("us.zoom.xos", false, true),
            ("desktop:us.zoom.Zoom", false, true),
            (r"exe:C:\Apps\Discord.exe", false, true),
            ("com.apple.logic10", false, false),
            ("exe:/opt/REAPER/reaper", false, false),
            ("org.toolcrab.Toolcrab", false, false),
        ] {
            assert_eq!(duckable(app, false), as_default, "{app}, calls kept");
            assert_eq!(duckable(app, true), with_calls, "{app}, calls allowed");
        }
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
