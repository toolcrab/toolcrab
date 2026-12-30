//! Ducking: while a feature needs it (a dictation records, a reading sounds), other apps' sound is
//! lowered. Each feature holds its level through its own [`DuckHold`]; the strongest duck held (the
//! lowest level) is the one applied. The audio service connects to the [`Ducking`] and does the
//! lowering. Thread-safe: holders and sink live on different threads.

use std::sync::{Arc, Mutex, MutexGuard};

/// Receives each new applied level (`None`: nothing is lowered). Called on a holder's thread,
/// or on the connecting one for the replay: keep it short.
pub type Sink = Box<dyn Fn(Option<f32>) + Send>;

/// `level` as a fraction of each app's own volume: clamped to 0..=1, NaN as 1 (no lowering).
pub fn fraction(level: f32) -> f32 {
    if level.is_nan() {
        1.0
    } else {
        level.clamp(0.0, 1.0)
    }
}

/// A feature's `duck_percent` setting: its default, its largest value and the choices the
/// Settings page offers (0 is silent).
pub const DEFAULT_DUCK_PERCENT: i64 = 20;
pub const MAX_DUCK_PERCENT: i64 = 100;
pub const DUCK_PERCENT_CHOICES: [i64; 3] = [0, 20, 50];

/// The level a feature holds for its `duck_others` switch and `duck_percent` setting, as
/// [`DuckHold::set`] takes it; `None` with the switch off. [`DEFAULT_DUCK_PERCENT`] for a percent
/// outside 0 to [`MAX_DUCK_PERCENT`].
pub fn duck_level(duck_others: bool, duck_percent: i64) -> Option<f32> {
    let percent = Some(duck_percent)
        .filter(|p| (0..=MAX_DUCK_PERCENT).contains(p))
        .unwrap_or(DEFAULT_DUCK_PERCENT);
    duck_others.then(|| percent as f32 / 100.0)
}

#[derive(Default)]
struct Inner {
    sink: Option<Sink>,
    /// The level of each holder that holds one, by holder id.
    held: Vec<(u64, f32)>,
    next_id: u64,
    /// The lowest of `held`, as last handed to the sink.
    level: Option<f32>,
}

impl Inner {
    /// Recomputes the applied level and tells the sink when it changed.
    fn apply(&mut self) {
        let level = self.held.iter().map(|&(_, level)| level).reduce(f32::min);
        if self.level == level {
            return;
        }
        self.level = level;
        if let Some(sink) = &self.sink {
            sink(level);
        }
    }
}

/// Where features ask for other apps to be lowered. Cheap to clone; clones share one state and
/// one connection. It remembers the applied level, so a sink connected later still gets it.
#[derive(Clone, Default)]
pub struct Ducking {
    inner: Arc<Mutex<Inner>>,
}

impl Ducking {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A new holder, holding nothing yet: one per feature that lowers other apps.
    pub fn holder(&self) -> DuckHold {
        let mut inner = self.lock();
        let id = inner.next_id;
        inner.next_id += 1;
        DuckHold {
            ducking: self.clone(),
            id,
        }
    }

    /// Connects `sink` (replacing an earlier one) and hands it the applied level at once.
    pub fn connect(&self, sink: Sink) {
        let mut inner = self.lock();
        sink(inner.level);
        inner.sink = Some(sink);
    }

    /// Disconnects the sink; later levels are only remembered.
    pub fn disconnect(&self) {
        self.lock().sink = None;
    }

    /// The level applied now, the lowest any holder holds; `None`: nothing is lowered.
    pub fn level(&self) -> Option<f32> {
        self.lock().level
    }
}

/// One feature's hold on a [`Ducking`]; dropping it releases its level.
pub struct DuckHold {
    ducking: Ducking,
    id: u64,
}

impl DuckHold {
    /// Holds `level` of other apps' own volume (see [`fraction`]) for this holder; `None` releases
    /// it. Only a change of the applied level reaches the sink.
    pub fn set(&self, level: Option<f32>) {
        let mut inner = self.ducking.lock();
        inner.held.retain(|&(id, _)| id != self.id);
        if let Some(level) = level {
            inner.held.push((self.id, fraction(level)));
        }
        inner.apply();
    }
}

impl Drop for DuckHold {
    fn drop(&mut self) {
        self.set(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Barrier, mpsc};
    use std::thread;

    fn connected(ducking: &Ducking) -> mpsc::Receiver<Option<f32>> {
        let (sender, receiver) = mpsc::channel();
        let sender = Mutex::new(sender);
        ducking.connect(Box::new(move |level| {
            let _ = sender.lock().unwrap().send(level);
        }));
        receiver
    }

    #[test]
    fn nothing_is_lowered_without_a_holder_or_with_an_idle_one() {
        let ducking = Ducking::default();
        let levels = connected(&ducking);
        assert_eq!(levels.try_recv(), Ok(None), "the replay of nothing held");
        assert_eq!(ducking.level(), None);
        let holder = ducking.holder();
        assert_eq!(ducking.level(), None, "a new holder holds nothing");
        holder.set(None);
        drop(holder);
        assert!(levels.try_recv().is_err(), "no change, no call");
    }

    #[test]
    fn levels_are_clamped_and_nan_lowers_nothing() {
        for (level, held) in [
            (0.0, 0.0),
            (0.2, 0.2),
            (1.0, 1.0),
            (-0.5, 0.0),
            (1.5, 1.0),
            (f32::NEG_INFINITY, 0.0),
            (f32::INFINITY, 1.0),
            (f32::NAN, 1.0),
        ] {
            let ducking = Ducking::default();
            let holder = ducking.holder();
            holder.set(Some(level));
            assert_eq!(ducking.level(), Some(held), "{level}");
        }
    }

    #[test]
    fn a_repeat_reaches_no_sink_but_a_change_and_a_release_do() {
        let ducking = Ducking::default();
        let levels = connected(&ducking);
        levels.try_recv().unwrap();
        let holder = ducking.holder();
        holder.set(Some(0.2));
        holder.set(Some(0.2));
        holder.set(Some(0.5));
        holder.set(None);
        holder.set(None);
        assert_eq!(
            levels.try_iter().collect::<Vec<_>>(),
            [Some(0.2), Some(0.5), None]
        );
    }

    #[test]
    fn the_level_is_the_set_percent_and_a_percent_out_of_range_is_the_default() {
        assert_eq!(duck_level(true, DEFAULT_DUCK_PERCENT), Some(0.2));
        assert_eq!(duck_level(true, 0), Some(0.0), "silent");
        assert_eq!(duck_level(true, 1), Some(0.01));
        assert_eq!(
            duck_level(true, 35),
            Some(0.35),
            "between the offered choices"
        );
        assert_eq!(duck_level(true, MAX_DUCK_PERCENT), Some(1.0));
        for broken in [-1, 101, i64::MIN, i64::MAX] {
            assert_eq!(duck_level(true, broken), Some(0.2), "{broken}");
        }
        for percent in [0, 20, 100, -1] {
            assert_eq!(duck_level(false, percent), None, "off: {percent}");
        }
        assert!(DUCK_PERCENT_CHOICES.contains(&DEFAULT_DUCK_PERCENT));
        assert!(DUCK_PERCENT_CHOICES.is_sorted());
    }

    #[test]
    fn values_that_clamp_to_the_held_level_are_repeats() {
        let ducking = Ducking::default();
        let holder = ducking.holder();
        holder.set(Some(1.0));
        let levels = connected(&ducking);
        holder.set(Some(7.0));
        holder.set(Some(f32::NAN));
        assert_eq!(levels.try_iter().collect::<Vec<_>>(), [Some(1.0)]);
    }

    #[test]
    fn the_lowest_level_wins_and_a_release_falls_back_to_the_other() {
        let ducking = Ducking::default();
        let levels = connected(&ducking);
        levels.try_recv().unwrap();
        let dictation = ducking.holder();
        let reading = ducking.holder();
        dictation.set(Some(0.2));
        reading.set(Some(0.5));
        assert_eq!(ducking.level(), Some(0.2), "the stronger duck stays");
        dictation.set(None);
        assert_eq!(ducking.level(), Some(0.5), "the other's level, not none");
        reading.set(None);
        assert_eq!(ducking.level(), None, "the last release un-ducks");
        assert_eq!(
            levels.try_iter().collect::<Vec<_>>(),
            [Some(0.2), Some(0.5), None],
            "the weaker hold under a stronger one reaches no sink"
        );
    }

    #[test]
    fn release_order_does_not_matter() {
        for lower_first in [true, false] {
            let ducking = Ducking::default();
            let levels = connected(&ducking);
            levels.try_recv().unwrap();
            let lower = ducking.holder();
            let higher = ducking.holder();
            lower.set(Some(0.1));
            higher.set(Some(0.6));
            if lower_first {
                lower.set(None);
                higher.set(None);
                assert_eq!(
                    levels.try_iter().collect::<Vec<_>>(),
                    [Some(0.1), Some(0.6), None]
                );
            } else {
                higher.set(None);
                assert_eq!(ducking.level(), Some(0.1), "the lower one still holds");
                lower.set(None);
                assert_eq!(levels.try_iter().collect::<Vec<_>>(), [Some(0.1), None]);
            }
            assert_eq!(ducking.level(), None);
        }
    }

    #[test]
    fn a_holder_setting_again_replaces_its_own_level() {
        let ducking = Ducking::default();
        let other = ducking.holder();
        let holder = ducking.holder();
        other.set(Some(0.4));
        holder.set(Some(0.1));
        holder.set(Some(0.3));
        assert_eq!(ducking.level(), Some(0.3), "its older 0.1 is gone");
        holder.set(Some(0.9));
        assert_eq!(
            ducking.level(),
            Some(0.4),
            "raised past the other: the other's"
        );
        other.set(None);
        assert_eq!(ducking.level(), Some(0.9));
    }

    #[test]
    fn the_boundaries_and_equal_levels() {
        let ducking = Ducking::default();
        let levels = connected(&ducking);
        levels.try_recv().unwrap();
        let first = ducking.holder();
        let second = ducking.holder();
        first.set(Some(1.0));
        second.set(Some(1.0));
        first.set(None);
        assert_eq!(ducking.level(), Some(1.0), "an equal level still holds");
        second.set(Some(0.0));
        first.set(Some(0.0));
        second.set(None);
        assert_eq!(ducking.level(), Some(0.0), "silent, held by the other");
        first.set(None);
        assert_eq!(
            levels.try_iter().collect::<Vec<_>>(),
            [Some(1.0), Some(0.0), None]
        );
    }

    #[test]
    fn a_dropped_holder_releases_even_in_a_panic() {
        let ducking = Ducking::default();
        let other = ducking.holder();
        other.set(Some(0.5));
        {
            let holder = ducking.holder();
            holder.set(Some(0.2));
        }
        assert_eq!(ducking.level(), Some(0.5), "dropped without a release");
        let holder = ducking.holder();
        let panicked = thread::spawn(move || {
            holder.set(Some(0.1));
            panic!("the holder's thread fails");
        })
        .join();
        assert!(panicked.is_err());
        assert_eq!(ducking.level(), Some(0.5), "released on unwind");
        drop(other);
        assert_eq!(ducking.level(), None);
    }

    #[test]
    fn connect_replays_the_applied_level_and_replaces_the_old_sink() {
        let ducking = Ducking::default();
        let holder = ducking.holder();
        holder.set(Some(0.3));
        let first = connected(&ducking);
        assert_eq!(first.try_recv(), Ok(Some(0.3)));
        let second = connected(&ducking);
        assert_eq!(second.try_recv(), Ok(Some(0.3)));
        holder.set(None);
        assert_eq!(second.try_recv(), Ok(None));
        assert!(first.try_recv().is_err(), "the replaced sink gets nothing");
    }

    #[test]
    fn disconnect_stops_calls_but_the_level_is_remembered() {
        let ducking = Ducking::default();
        let levels = connected(&ducking);
        levels.try_recv().unwrap();
        ducking.disconnect();
        let holder = ducking.holder();
        holder.set(Some(0.1));
        assert!(levels.try_recv().is_err());
        assert_eq!(ducking.level(), Some(0.1));
        let again = connected(&ducking);
        assert_eq!(again.try_recv(), Ok(Some(0.1)));
    }

    #[test]
    fn holders_on_two_threads_lose_no_update() {
        let ducking = Ducking::default();
        let levels = connected(&ducking);
        levels.try_recv().unwrap();
        let start = Arc::new(Barrier::new(2));
        let busy = |held: f32, last: Option<f32>| {
            let holder = ducking.holder();
            let start = Arc::clone(&start);
            thread::spawn(move || {
                start.wait();
                for _ in 0..2000 {
                    holder.set(Some(held));
                    holder.set(None);
                }
                holder.set(last);
                holder
            })
        };
        let first = busy(0.2, Some(0.7));
        let second = busy(0.4, None);
        let first = first.join().unwrap();
        let second = second.join().unwrap();
        assert_eq!(ducking.level(), Some(0.7));
        let heard = levels.try_iter().collect::<Vec<_>>();
        assert_eq!(
            heard.last(),
            Some(&Some(0.7)),
            "the sink ends where the state does"
        );
        assert!(
            heard.windows(2).all(|pair| pair[0] != pair[1]),
            "each call is a change"
        );
        drop((first, second));
        assert_eq!(ducking.level(), None);
    }
}
