//! A double tap of one modifier key (`Key::Twice`), told from the key's presses and releases
//! alone: the OS feeds only report what happened, this decides.

use std::time::Duration;

use crate::ModifierKey;

/// The longest press that still counts as a tap.
pub const TAP_MAX: Duration = Duration::from_millis(300);
/// The longest pause between the first tap's release and the second press.
pub const GAP_MAX: Duration = Duration::from_millis(400);

/// What the keyboard did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TapInput {
    /// A modifier went down (a repeat while it is held is ignored).
    Down(ModifierKey),
    Up(ModifierKey),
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
/// while the key is still down; holding that press, or a third tap, fires nothing more.
#[derive(Debug, Clone)]
pub struct DoubleTap {
    key: ModifierKey,
    held: Vec<ModifierKey>,
    phase: Phase,
}

impl DoubleTap {
    pub fn new(key: ModifierKey) -> Self {
        DoubleTap {
            key,
            held: Vec::new(),
            phase: Phase::Idle,
        }
    }

    /// Takes `input` that happened at `at` (any fixed origin; a time earlier than the last
    /// counts as no time passed); `true` when it completes a double tap.
    pub fn feed(&mut self, input: TapInput, at: Duration) -> bool {
        let phase = std::mem::replace(&mut self.phase, Phase::Idle);
        match input {
            TapInput::Other => false,
            TapInput::Down(key) => {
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

    /// Takes the modifiers `held` at `at` as the presses and releases since the last call
    /// (releases first, the watched key's press last: keys that went down together are not a
    /// tap); `true` when they complete a double tap.
    pub fn feed_held(&mut self, held: &[ModifierKey], at: Duration) -> bool {
        let released: Vec<ModifierKey> = self
            .held
            .iter()
            .filter(|key| !held.contains(key))
            .copied()
            .collect();
        let mut pressed: Vec<ModifierKey> = held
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
            (Down(key), 1000),
            (Up(key), 1000 + press),
            (Down(key), 1000 + press + gap),
            (Up(key), 1000 + press + gap + 50),
        ]
    }

    #[test]
    fn a_clean_double_tap_fires_on_the_second_press() {
        for key in [Opt, Control, Shift, Command] {
            let mut tap = DoubleTap::new(key);
            assert_eq!(fires(&mut tap, &double(key, 80, 120)), [1200], "{key:?}");
        }
    }

    #[test]
    fn a_press_of_exactly_tap_max_counts_and_one_just_over_does_not() {
        let max = TAP_MAX.as_millis() as u64;
        let mut tap = DoubleTap::new(Opt);
        assert_eq!(fires(&mut tap, &double(Opt, max, 100)).len(), 1);
        let mut tap = DoubleTap::new(Opt);
        assert!(fires(&mut tap, &double(Opt, max + 1, 100)).is_empty());
    }

    #[test]
    fn a_gap_of_exactly_gap_max_counts_and_one_just_over_does_not() {
        let max = GAP_MAX.as_millis() as u64;
        let mut tap = DoubleTap::new(Control);
        assert_eq!(fires(&mut tap, &double(Control, 50, max)).len(), 1);
        let mut tap = DoubleTap::new(Control);
        assert!(fires(&mut tap, &double(Control, 50, max + 1)).is_empty());
    }

    #[test]
    fn a_too_late_second_press_starts_a_new_sequence() {
        let mut tap = DoubleTap::new(Opt);
        let fed = [
            (Down(Opt), 0),
            (Up(Opt), 50),
            (Down(Opt), 1000),
            (Up(Opt), 1050),
            (Down(Opt), 1200),
        ];
        assert_eq!(fires(&mut tap, &fed), [1200]);
    }

    #[test]
    fn another_key_between_the_taps_or_during_one_stops_it() {
        for at in [30, 100] {
            let mut fed = double(Opt, 50, 150);
            fed.insert(if at < 50 { 1 } else { 2 }, (Other, 1000 + at));
            let mut tap = DoubleTap::new(Opt);
            assert!(fires(&mut tap, &fed).is_empty(), "other key at {at}");
        }
    }

    #[test]
    fn another_modifier_held_stops_it() {
        let mut tap = DoubleTap::new(Opt);
        let fed = [
            (Down(Shift), 900),
            (Down(Opt), 1000),
            (Up(Opt), 1050),
            (Down(Opt), 1100),
            (Up(Opt), 1150),
            (Up(Shift), 1200),
        ];
        assert!(fires(&mut tap, &fed).is_empty(), "shift held throughout");
        let mut tap = DoubleTap::new(Opt);
        let fed = [
            (Down(Opt), 1000),
            (Down(Shift), 1020),
            (Up(Shift), 1030),
            (Up(Opt), 1050),
            (Down(Opt), 1100),
        ];
        assert!(
            fires(&mut tap, &fed).is_empty(),
            "shift during the first tap"
        );
        let mut tap = DoubleTap::new(Opt);
        let fed = [
            (Down(Opt), 1000),
            (Up(Opt), 1050),
            (Down(Shift), 1100),
            (Down(Opt), 1150),
        ];
        assert!(fires(&mut tap, &fed).is_empty(), "shift down at the second");
    }

    #[test]
    fn a_different_modifier_second_does_not_fire_but_starts_its_own_sequence() {
        let fed = [
            (Down(Opt), 1000),
            (Up(Opt), 1050),
            (Down(Control), 1100),
            (Up(Control), 1150),
            (Down(Control), 1200),
            (Up(Control), 1250),
            (Down(Opt), 1300),
        ];
        let mut option = DoubleTap::new(Opt);
        assert!(fires(&mut option, &fed).is_empty(), "control came between");
        let mut control = DoubleTap::new(Control);
        assert_eq!(fires(&mut control, &fed), [1200]);
    }

    #[test]
    fn two_watched_modifiers_keep_separate_sequences() {
        let mut option = DoubleTap::new(Opt);
        let mut control = DoubleTap::new(Control);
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
        let mut tap = DoubleTap::new(Shift);
        let mut fed = Vec::new();
        for n in 0..4 {
            fed.push((Down(Shift), 1000 + n * 100));
            fed.push((Up(Shift), 1000 + n * 100 + 40));
        }
        assert_eq!(fires(&mut tap, &fed[..6]), [1100], "three taps");
        let mut tap = DoubleTap::new(Shift);
        assert_eq!(fires(&mut tap, &fed), [1100, 1300], "four are two pairs");
    }

    #[test]
    fn holding_the_second_press_does_not_repeat() {
        let mut tap = DoubleTap::new(Control);
        let mut fed = vec![(Down(Control), 1000), (Up(Control), 1050)];
        fed.extend((0..20).map(|n| (Down(Control), 1100 + n * 30)));
        fed.push((Up(Control), 2000));
        assert_eq!(fires(&mut tap, &fed), [1100]);
    }

    #[test]
    fn key_repeats_of_the_first_press_keep_its_start() {
        let mut tap = DoubleTap::new(Control);
        let fed = [
            (Down(Control), 1000),
            (Down(Control), 1200),
            (Down(Control), 1290),
            (Up(Control), 1350),
            (Down(Control), 1400),
        ];
        assert!(fires(&mut tap, &fed).is_empty(), "a 350 ms press");
    }

    #[test]
    fn a_long_hold_then_a_tap_does_not_fire() {
        let mut tap = DoubleTap::new(Opt);
        let fed = [
            (Down(Opt), 1000),
            (Up(Opt), 3000),
            (Down(Opt), 3100),
            (Up(Opt), 3150),
        ];
        assert!(fires(&mut tap, &fed).is_empty());
    }

    #[test]
    fn equal_or_earlier_times_do_not_panic_and_count_as_no_time() {
        let mut tap = DoubleTap::new(Opt);
        let fed = [(Down(Opt), 500), (Up(Opt), 500), (Down(Opt), 500)];
        assert_eq!(fires(&mut tap, &fed), [500]);
        let mut tap = DoubleTap::new(Opt);
        let fed = [(Down(Opt), 900), (Up(Opt), 100), (Down(Opt), 0)];
        assert_eq!(fires(&mut tap, &fed), [0]);
        let mut tap = DoubleTap::new(Opt);
        assert!(
            !tap.feed(Up(Opt), Duration::ZERO),
            "a release never seen pressed"
        );
        assert!(!tap.feed(Down(Opt), Duration::MAX));
        assert!(!tap.feed(Up(Opt), Duration::ZERO));
    }

    #[test]
    fn held_states_read_as_presses_and_releases() {
        let mut tap = DoubleTap::new(Opt);
        let states: [(&[ModifierKey], u64); 5] = [
            (&[], 0),
            (&[Opt], 1000),
            (&[], 1050),
            (&[], 1080),
            (&[Opt], 1100),
        ];
        let fired: Vec<bool> = states
            .iter()
            .map(|(held, at)| tap.feed_held(held, ms(*at)))
            .collect();
        assert_eq!(fired, [false, false, false, false, true]);
        let mut tap = DoubleTap::new(Opt);
        let states: [(&[ModifierKey], u64); 3] =
            [(&[Opt], 1000), (&[], 1050), (&[Opt, Shift], 1100)];
        assert!(
            !states.iter().any(|(held, at)| tap.feed_held(held, ms(*at))),
            "shift went down with the second press"
        );
    }
}
