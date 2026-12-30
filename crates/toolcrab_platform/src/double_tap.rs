//! A double tap of one modifier key ([`crate::Key::Twice`]), told from the key's presses and
//! releases alone: the OS feeds only report what happened, this decides.

use std::time::Duration;

use crate::{KeySide, ModifierKey};

/// The longest press that still counts as a tap.
pub const TAP_MAX: Duration = Duration::from_millis(300);
/// The longest pause between the first tap's release and the second press.
pub const GAP_MAX: Duration = Duration::from_millis(400);

/// One physical modifier key: the modifier and which of its keys; `None` where the OS does not
/// say.
pub type TapKey = (ModifierKey, Option<KeySide>);

/// What the keyboard did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TapInput {
    /// A modifier key went down (a repeat while it is held is ignored).
    Down(TapKey),
    Up(TapKey),
    /// Any other key.
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    /// The watched key went down alone at this time.
    Pressed(Duration),
    /// The first tap ended at this time.
    Released(Duration),
}

/// Watches one modifier for a double tap. It fires on the second press, so the action starts
/// while the key is still down; holding that press, or a third tap, fires nothing more. Watching
/// one side, any other key, the modifier's other side too, stops it; watching either side, the
/// sides are one key.
#[derive(Debug, Clone)]
pub struct DoubleTap {
    key: TapKey,
    held: Vec<TapKey>,
    phase: Phase,
}

impl DoubleTap {
    /// Watches `key`'s `side`; `None`: either of its keys.
    pub fn new(key: ModifierKey, side: Option<KeySide>) -> Self {
        DoubleTap {
            key: (key, side),
            held: Vec::new(),
            phase: Phase::Idle,
        }
    }

    /// `key` as this watch tells keys apart.
    fn seen(&self, (key, side): TapKey) -> TapKey {
        (key, side.filter(|_| self.key.1.is_some()))
    }

    /// Takes `input` that happened at `at` (any fixed origin; a time earlier than the last
    /// counts as no time passed); `true` when it completes a double tap.
    pub fn feed(&mut self, input: TapInput, at: Duration) -> bool {
        let phase = std::mem::replace(&mut self.phase, Phase::Idle);
        match input {
            TapInput::Other => false,
            TapInput::Down(key) => {
                let key = self.seen(key);
                if self.held.contains(&key) {
                    self.phase = phase;
                    return false;
                }
                let alone = self.held.is_empty();
                self.held.push(key);
                if key != self.key || !alone {
                    return false;
                }
                if let Phase::Released(up) = phase
                    && at.saturating_sub(up) <= GAP_MAX
                {
                    return true;
                }
                self.phase = Phase::Pressed(at);
                false
            }
            TapInput::Up(key) => {
                let key = self.seen(key);
                self.held.retain(|held| *held != key);
                if let Phase::Pressed(down) = phase
                    && key == self.key
                    && at.saturating_sub(down) <= TAP_MAX
                {
                    self.phase = Phase::Released(at);
                }
                false
            }
        }
    }

    /// Forgets each held key `down` says is up, except `input`'s own key. A release the feed
    /// never got (one on the secure desktop) would otherwise leave the key held, and no later
    /// press would count as alone.
    pub fn forget_released(&mut self, input: TapInput, down: impl Fn(TapKey) -> bool) {
        let own = match input {
            TapInput::Down(key) | TapInput::Up(key) => Some(self.seen(key)),
            TapInput::Other => None,
        };
        self.held.retain(|&key| Some(key) == own || down(key));
    }

    /// Takes the modifier keys `held` at `at` as the presses and releases since the last call
    /// (releases first, the watched key's press last: keys that went down together are not a
    /// tap); `true` when they complete a double tap.
    pub fn feed_held(&mut self, held: &[TapKey], at: Duration) -> bool {
        let mut now: Vec<TapKey> = Vec::new();
        for key in held.iter().map(|key| self.seen(*key)) {
            if !now.contains(&key) {
                now.push(key);
            }
        }
        let released: Vec<TapKey> = self
            .held
            .iter()
            .filter(|key| !now.contains(key))
            .copied()
            .collect();
        let mut pressed: Vec<TapKey> = now
            .iter()
            .filter(|key| !self.held.contains(key))
            .copied()
            .collect();
        pressed.sort_by_key(|key| *key == self.key);
        let mut fired = false;
        for key in released {
            fired |= self.feed(TapInput::Up(key), at);
        }
        for key in pressed {
            fired |= self.feed(TapInput::Down(key), at);
        }
        fired
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ModifierKey::{Command, Control, Option as Opt, Shift};
    use TapInput::{Down, Other, Up};

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    /// The times `fed` fired, fed in order.
    fn fires(tap: &mut DoubleTap, fed: &[(TapInput, u64)]) -> Vec<u64> {
        fed.iter()
            .filter(|(input, at)| tap.feed(*input, ms(*at)))
            .map(|(_, at)| *at)
            .collect()
    }

    fn double(key: ModifierKey, press: u64, gap: u64) -> Vec<(TapInput, u64)> {
        vec![
            (Down((key, None)), 1000),
            (Up((key, None)), 1000 + press),
            (Down((key, None)), 1000 + press + gap),
            (Up((key, None)), 1000 + press + gap + 50),
        ]
    }

    #[test]
    fn a_release_never_fed_is_forgotten_once_the_key_is_seen_up() {
        let win = (Command, Some(KeySide::Left));
        let lost_release = || {
            let mut tap = DoubleTap::new(Control, None);
            assert!(
                !tap.feed(Down(win), ms(0)),
                "Win down; its up goes to the lock screen"
            );
            tap
        };
        let mut stuck = lost_release();
        assert!(
            fires(&mut stuck, &double(Control, 80, 120)).is_empty(),
            "without a re-sync no tap is alone"
        );
        let mut tap = lost_release();
        let fed = double(Control, 80, 120);
        let fired: Vec<u64> = fed
            .iter()
            .filter(|(input, at)| {
                tap.forget_released(*input, |key| key.0 == Control);
                tap.feed(*input, ms(*at))
            })
            .map(|(_, at)| *at)
            .collect();
        assert_eq!(fired, [1200], "Win seen up, Control is alone");
    }

    #[test]
    fn a_held_key_still_down_or_being_fed_is_kept() {
        let mut tap = DoubleTap::new(Control, None);
        tap.feed(Down((Shift, None)), ms(0));
        tap.forget_released(Other, |key| key.0 == Shift);
        assert!(
            fires(&mut tap, &double(Control, 80, 120)).is_empty(),
            "Shift really held: Control is not alone"
        );
        let mut tap = DoubleTap::new(Control, None);
        tap.feed(Down((Control, None)), ms(0));
        tap.forget_released(Down((Control, Some(KeySide::Right))), |_| false);
        assert!(
            !tap.feed(Down((Control, None)), ms(100)),
            "the key being fed stays held, so its repeat stays a repeat"
        );
        let mut tap = DoubleTap::new(Control, Some(KeySide::Left));
        tap.feed(Down((Control, Some(KeySide::Right))), ms(0));
        tap.forget_released(Down((Control, Some(KeySide::Left))), |_| false);
        assert_eq!(
            fires(&mut tap, &double_side(Control, KeySide::Left)),
            [1200],
            "the other side, seen up, is forgotten"
        );
    }

    fn double_side(key: ModifierKey, side: KeySide) -> Vec<(TapInput, u64)> {
        let key = (key, Some(side));
        vec![
            (Down(key), 1000),
            (Up(key), 1080),
            (Down(key), 1200),
            (Up(key), 1250),
        ]
    }

    #[test]
    fn a_clean_double_tap_fires_on_the_second_press() {
        for key in [Opt, Control, Shift, Command] {
            let mut tap = DoubleTap::new(key, None);
            assert_eq!(fires(&mut tap, &double(key, 80, 120)), [1200], "{key:?}");
        }
    }

    #[test]
    fn a_press_of_exactly_tap_max_counts_and_one_just_over_does_not() {
        let max = TAP_MAX.as_millis() as u64;
        let mut tap = DoubleTap::new(Opt, None);
        assert_eq!(fires(&mut tap, &double(Opt, max, 100)).len(), 1);
        let mut tap = DoubleTap::new(Opt, None);
        assert!(fires(&mut tap, &double(Opt, max + 1, 100)).is_empty());
    }

    #[test]
    fn a_gap_of_exactly_gap_max_counts_and_one_just_over_does_not() {
        let max = GAP_MAX.as_millis() as u64;
        let mut tap = DoubleTap::new(Control, None);
        assert_eq!(fires(&mut tap, &double(Control, 50, max)).len(), 1);
        let mut tap = DoubleTap::new(Control, None);
        assert!(fires(&mut tap, &double(Control, 50, max + 1)).is_empty());
    }

    #[test]
    fn a_too_late_second_press_starts_a_new_sequence() {
        let mut tap = DoubleTap::new(Opt, None);
        let fed = [
            (Down((Opt, None)), 0),
            (Up((Opt, None)), 50),
            (Down((Opt, None)), 1000),
            (Up((Opt, None)), 1050),
            (Down((Opt, None)), 1200),
        ];
        assert_eq!(fires(&mut tap, &fed), [1200]);
    }

    #[test]
    fn another_key_between_the_taps_or_during_one_stops_it() {
        for at in [30, 100] {
            let mut fed = double(Opt, 50, 150);
            fed.insert(if at < 50 { 1 } else { 2 }, (Other, 1000 + at));
            let mut tap = DoubleTap::new(Opt, None);
            assert!(fires(&mut tap, &fed).is_empty(), "other key at {at}");
        }
    }

    #[test]
    fn another_modifier_held_stops_it() {
        let mut tap = DoubleTap::new(Opt, None);
        let fed = [
            (Down((Shift, None)), 900),
            (Down((Opt, None)), 1000),
            (Up((Opt, None)), 1050),
            (Down((Opt, None)), 1100),
            (Up((Opt, None)), 1150),
            (Up((Shift, None)), 1200),
        ];
        assert!(fires(&mut tap, &fed).is_empty(), "shift held throughout");
        let mut tap = DoubleTap::new(Opt, None);
        let fed = [
            (Down((Opt, None)), 1000),
            (Down((Shift, None)), 1020),
            (Up((Shift, None)), 1030),
            (Up((Opt, None)), 1050),
            (Down((Opt, None)), 1100),
        ];
        assert!(
            fires(&mut tap, &fed).is_empty(),
            "shift during the first tap"
        );
        let mut tap = DoubleTap::new(Opt, None);
        let fed = [
            (Down((Opt, None)), 1000),
            (Up((Opt, None)), 1050),
            (Down((Shift, None)), 1100),
            (Down((Opt, None)), 1150),
        ];
        assert!(fires(&mut tap, &fed).is_empty(), "shift down at the second");
    }

    #[test]
    fn a_different_modifier_second_does_not_fire_but_starts_its_own_sequence() {
        let fed = [
            (Down((Opt, None)), 1000),
            (Up((Opt, None)), 1050),
            (Down((Control, None)), 1100),
            (Up((Control, None)), 1150),
            (Down((Control, None)), 1200),
            (Up((Control, None)), 1250),
            (Down((Opt, None)), 1300),
        ];
        let mut option = DoubleTap::new(Opt, None);
        assert!(fires(&mut option, &fed).is_empty(), "control came between");
        let mut control = DoubleTap::new(Control, None);
        assert_eq!(fires(&mut control, &fed), [1200]);
    }

    #[test]
    fn two_watched_modifiers_keep_separate_sequences() {
        let mut option = DoubleTap::new(Opt, None);
        let mut control = DoubleTap::new(Control, None);
        let mut fed = double(Opt, 50, 100);
        fed.extend(
            double(Control, 50, 100)
                .into_iter()
                .map(|(input, at)| (input, at + 1000)),
        );
        let fired: Vec<_> = fed
            .iter()
            .map(|(input, at)| (option.feed(*input, ms(*at)), control.feed(*input, ms(*at))))
            .collect();
        assert_eq!(
            fired,
            [
                (false, false),
                (false, false),
                (true, false),
                (false, false),
                (false, false),
                (false, false),
                (false, true),
                (false, false),
            ]
        );
    }

    #[test]
    fn a_triple_tap_fires_once_and_a_fourth_starts_over() {
        let mut tap = DoubleTap::new(Shift, None);
        let mut fed = Vec::new();
        for n in 0..4 {
            fed.push((Down((Shift, None)), 1000 + n * 100));
            fed.push((Up((Shift, None)), 1000 + n * 100 + 40));
        }
        assert_eq!(fires(&mut tap, &fed[..6]), [1100], "three taps");
        let mut tap = DoubleTap::new(Shift, None);
        assert_eq!(fires(&mut tap, &fed), [1100, 1300], "four are two pairs");
    }

    #[test]
    fn holding_the_second_press_does_not_repeat() {
        let mut tap = DoubleTap::new(Control, None);
        let mut fed = vec![(Down((Control, None)), 1000), (Up((Control, None)), 1050)];
        fed.extend((0..20).map(|n| (Down((Control, None)), 1100 + n * 30)));
        fed.push((Up((Control, None)), 2000));
        assert_eq!(fires(&mut tap, &fed), [1100]);
    }

    #[test]
    fn key_repeats_of_the_first_press_keep_its_start() {
        let mut tap = DoubleTap::new(Control, None);
        let fed = [
            (Down((Control, None)), 1000),
            (Down((Control, None)), 1200),
            (Down((Control, None)), 1290),
            (Up((Control, None)), 1350),
            (Down((Control, None)), 1400),
        ];
        assert!(fires(&mut tap, &fed).is_empty(), "a 350 ms press");
    }

    #[test]
    fn a_long_hold_then_a_tap_does_not_fire() {
        let mut tap = DoubleTap::new(Opt, None);
        let fed = [
            (Down((Opt, None)), 1000),
            (Up((Opt, None)), 3000),
            (Down((Opt, None)), 3100),
            (Up((Opt, None)), 3150),
        ];
        assert!(fires(&mut tap, &fed).is_empty());
    }

    #[test]
    fn equal_or_earlier_times_do_not_panic_and_count_as_no_time() {
        let mut tap = DoubleTap::new(Opt, None);
        let fed = [
            (Down((Opt, None)), 500),
            (Up((Opt, None)), 500),
            (Down((Opt, None)), 500),
        ];
        assert_eq!(fires(&mut tap, &fed), [500]);
        let mut tap = DoubleTap::new(Opt, None);
        let fed = [
            (Down((Opt, None)), 900),
            (Up((Opt, None)), 100),
            (Down((Opt, None)), 0),
        ];
        assert_eq!(fires(&mut tap, &fed), [0]);
        let mut tap = DoubleTap::new(Opt, None);
        assert!(
            !tap.feed(Up((Opt, None)), Duration::ZERO),
            "a release never seen pressed"
        );
        assert!(!tap.feed(Down((Opt, None)), Duration::MAX));
        assert!(!tap.feed(Up((Opt, None)), Duration::ZERO));
    }

    #[test]
    fn held_states_read_as_presses_and_releases() {
        let mut tap = DoubleTap::new(Opt, None);
        let states: [(&[TapKey], u64); 5] = [
            (&[], 0),
            (&[(Opt, None)], 1000),
            (&[], 1050),
            (&[], 1080),
            (&[(Opt, None)], 1100),
        ];
        let fired: Vec<bool> = states
            .iter()
            .map(|(held, at)| tap.feed_held(held, ms(*at)))
            .collect();
        assert_eq!(fired, [false, false, false, false, true]);
        let mut tap = DoubleTap::new(Opt, None);
        let states: [(&[TapKey], u64); 3] = [
            (&[(Opt, None)], 1000),
            (&[], 1050),
            (&[(Opt, None), (Shift, None)], 1100),
        ];
        assert!(
            !states.iter().any(|(held, at)| tap.feed_held(held, ms(*at))),
            "shift went down with the second press"
        );
    }

    const LEFT: Option<KeySide> = Some(KeySide::Left);
    const RIGHT: Option<KeySide> = Some(KeySide::Right);

    /// Two taps: the first of `first`, the second of `second`, of `key`.
    fn taps(
        key: ModifierKey,
        first: Option<KeySide>,
        second: Option<KeySide>,
    ) -> Vec<(TapInput, u64)> {
        vec![
            (Down((key, first)), 1000),
            (Up((key, first)), 1050),
            (Down((key, second)), 1150),
            (Up((key, second)), 1200),
        ]
    }

    fn double_on(
        key: ModifierKey,
        side: Option<KeySide>,
        press: u64,
        gap: u64,
    ) -> Vec<(TapInput, u64)> {
        double(key, press, gap)
            .into_iter()
            .map(|(input, at)| match input {
                Down((key, _)) => (Down((key, side)), at),
                Up((key, _)) => (Up((key, side)), at),
                Other => (Other, at),
            })
            .collect()
    }

    #[test]
    fn a_sided_watch_fires_for_two_taps_of_its_side_only() {
        for key in [Opt, Control, Shift, Command] {
            for (watched, other) in [(RIGHT, LEFT), (LEFT, RIGHT)] {
                let mut tap = DoubleTap::new(key, watched);
                assert_eq!(
                    fires(&mut tap, &taps(key, watched, watched)),
                    [1150],
                    "{key:?}"
                );
                for (first, second) in [(other, other), (other, watched), (watched, other)] {
                    let mut tap = DoubleTap::new(key, watched);
                    assert!(
                        fires(&mut tap, &taps(key, first, second)).is_empty(),
                        "{key:?} {watched:?}: {first:?} then {second:?}"
                    );
                }
                let mut tap = DoubleTap::new(key, watched);
                assert!(
                    fires(&mut tap, &taps(key, None, None)).is_empty(),
                    "{key:?}: a key of no known side is not the watched one"
                );
            }
        }
    }

    #[test]
    fn a_tap_of_the_other_side_between_cancels_and_the_next_pair_fires() {
        let mut tap = DoubleTap::new(Command, RIGHT);
        let fed = [
            (Down((Command, RIGHT)), 1000),
            (Up((Command, RIGHT)), 1050),
            (Down((Command, LEFT)), 1100),
            (Up((Command, LEFT)), 1150),
            (Down((Command, RIGHT)), 1200),
            (Up((Command, RIGHT)), 1250),
            (Down((Command, RIGHT)), 1300),
        ];
        assert_eq!(fires(&mut tap, &fed), [1300]);
    }

    #[test]
    fn the_other_side_or_another_modifier_held_stops_a_sided_watch() {
        for held in [(Command, LEFT), (Shift, None), (Shift, RIGHT)] {
            let mut fed = vec![(Down(held), 900)];
            fed.extend(taps(Command, RIGHT, RIGHT));
            fed.push((Up(held), 1300));
            let mut tap = DoubleTap::new(Command, RIGHT);
            assert!(fires(&mut tap, &fed).is_empty(), "{held:?} held throughout");
        }
        let mut tap = DoubleTap::new(Command, RIGHT);
        let fed = [
            (Down((Command, RIGHT)), 1000),
            (Down((Command, LEFT)), 1020),
            (Up((Command, LEFT)), 1030),
            (Up((Command, RIGHT)), 1050),
            (Down((Command, RIGHT)), 1100),
        ];
        assert!(
            fires(&mut tap, &fed).is_empty(),
            "the left one during the first tap"
        );
    }

    #[test]
    fn a_sided_watch_keeps_the_tap_and_gap_limits() {
        let tap_max = TAP_MAX.as_millis() as u64;
        let gap_max = GAP_MAX.as_millis() as u64;
        for (press, gap, fired) in [
            (tap_max, 100, true),
            (tap_max + 1, 100, false),
            (50, gap_max, true),
            (50, gap_max + 1, false),
            (1, 0, true),
        ] {
            let mut tap = DoubleTap::new(Opt, RIGHT);
            assert_eq!(
                fires(&mut tap, &double_on(Opt, RIGHT, press, gap)).len(),
                usize::from(fired),
                "press {press}, gap {gap}"
            );
        }
    }

    #[test]
    fn watching_either_side_the_two_keys_are_one_as_before() {
        for (first, second) in [
            (LEFT, RIGHT),
            (RIGHT, LEFT),
            (LEFT, LEFT),
            (RIGHT, RIGHT),
            (None, RIGHT),
            (LEFT, None),
        ] {
            let mut tap = DoubleTap::new(Command, None);
            assert_eq!(
                fires(&mut tap, &taps(Command, first, second)),
                [1150],
                "{first:?} then {second:?}"
            );
        }
        let mut tap = DoubleTap::new(Command, None);
        let fed = [
            (Down((Command, LEFT)), 1000),
            (Down((Command, RIGHT)), 1020),
            (Up((Command, RIGHT)), 1040),
            (Down((Command, RIGHT)), 1100),
        ];
        assert_eq!(
            fires(&mut tap, &fed),
            [1100],
            "one key: the right one's press is a repeat, its release ends the tap"
        );
    }

    #[test]
    fn held_states_tell_the_sides_apart_only_for_a_sided_watch() {
        let states: [(&[TapKey], u64); 4] = [
            (&[(Command, LEFT)], 1000),
            (&[(Command, LEFT), (Command, RIGHT)], 1020),
            (&[], 1050),
            (&[(Command, RIGHT)], 1100),
        ];
        let mut either = DoubleTap::new(Command, None);
        let fired: Vec<bool> = states
            .iter()
            .map(|(held, at)| either.feed_held(held, ms(*at)))
            .collect();
        assert_eq!(
            fired,
            [false, false, false, true],
            "both held read as one key"
        );
        let mut right = DoubleTap::new(Command, RIGHT);
        assert!(
            !states
                .iter()
                .any(|(held, at)| right.feed_held(held, ms(*at))),
            "the right key went down with the left held"
        );
        let mut right = DoubleTap::new(Command, RIGHT);
        let states: [(&[TapKey], u64); 3] = [
            (&[(Command, RIGHT)], 1000),
            (&[], 1050),
            (&[(Command, RIGHT)], 1100),
        ];
        let fired: Vec<bool> = states
            .iter()
            .map(|(held, at)| right.feed_held(held, ms(*at)))
            .collect();
        assert_eq!(fired, [false, false, true]);
    }
}
