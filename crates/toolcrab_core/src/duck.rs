//! Ducking: while one feature (a dictation) records, other apps' sound is lowered. The
//! recording feature holds a level on a `Ducking`; the audio service connects to it and does
//! the lowering. Thread-safe: holder and sink live on different threads.

use std::sync::{Arc, Mutex, MutexGuard};

/// Receives each new held level (`None`: released). Called on the holder's thread, or on the
/// connecting one for the replay: keep it short.
pub type Sink = Box<dyn Fn(Option<f32>) + Send>;

/// `level` as a fraction of each app's own volume: clamped to 0..=1, NaN as 1 (no lowering).
pub fn fraction(level: f32) -> f32 {
    if level.is_nan() {
        1.0
    } else {
        level.clamp(0.0, 1.0)
    }
}

#[derive(Default)]
struct Inner {
    sink: Option<Sink>,
    level: Option<f32>,
}

/// Where a feature asks for other apps to be lowered. Cheap to clone; clones share one state
/// and one connection. It remembers the held level, so a sink connected later still gets it.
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

    /// Lowers other apps to `level` of their own volume (see `fraction`); `None` brings them
    /// back. A repeat of the held level reaches no sink.
    pub fn hold(&self, level: Option<f32>) {
        let level = level.map(fraction);
        let mut inner = self.lock();
        if inner.level == level {
            return;
        }
        inner.level = level;
        if let Some(sink) = &inner.sink {
            sink(level);
        }
    }

    /// Connects `sink` (replacing an earlier one) and hands it the held level at once.
    pub fn connect(&self, sink: Sink) {
        let mut inner = self.lock();
        sink(inner.level);
        inner.sink = Some(sink);
    }

    /// Disconnects the sink; later levels are only remembered.
    pub fn disconnect(&self) {
        self.lock().sink = None;
    }

    /// The level held now; `None`: nothing is lowered.
    pub fn level(&self) -> Option<f32> {
        self.lock().level
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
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
            ducking.hold(Some(level));
            assert_eq!(ducking.level(), Some(held), "{level}");
        }
    }

    #[test]
    fn a_repeat_reaches_no_sink_but_a_change_and_a_release_do() {
        let ducking = Ducking::default();
        let levels = connected(&ducking);
        assert_eq!(levels.try_recv(), Ok(None), "the replay of nothing held");
        ducking.hold(Some(0.2));
        ducking.hold(Some(0.2));
        ducking.hold(Some(0.5));
        ducking.hold(None);
        ducking.hold(None);
        assert_eq!(
            levels.try_iter().collect::<Vec<_>>(),
            [Some(0.2), Some(0.5), None]
        );
    }

    #[test]
    fn values_that_clamp_to_the_held_level_are_repeats() {
        let ducking = Ducking::default();
        ducking.hold(Some(1.0));
        let levels = connected(&ducking);
        ducking.hold(Some(7.0));
        ducking.hold(Some(f32::NAN));
        assert_eq!(levels.try_iter().collect::<Vec<_>>(), [Some(1.0)]);
    }

    #[test]
    fn connect_replays_the_held_level_and_replaces_the_old_sink() {
        let ducking = Ducking::default();
        ducking.hold(Some(0.3));
        let first = connected(&ducking);
        assert_eq!(first.try_recv(), Ok(Some(0.3)));
        let second = connected(&ducking);
        assert_eq!(second.try_recv(), Ok(Some(0.3)));
        ducking.hold(None);
        assert_eq!(second.try_recv(), Ok(None));
        assert!(first.try_recv().is_err(), "the replaced sink gets nothing");
    }

    #[test]
    fn disconnect_stops_calls_but_the_level_is_remembered() {
        let ducking = Ducking::default();
        let levels = connected(&ducking);
        levels.try_recv().unwrap();
        ducking.disconnect();
        ducking.hold(Some(0.1));
        assert!(levels.try_recv().is_err());
        assert_eq!(ducking.level(), Some(0.1));
        let again = connected(&ducking);
        assert_eq!(again.try_recv(), Ok(Some(0.1)));
    }

    #[test]
    fn clones_share_the_level_across_threads() {
        let ducking = Ducking::default();
        let levels = connected(&ducking);
        levels.try_recv().unwrap();
        let holder = ducking.clone();
        thread::spawn(move || holder.hold(Some(0.25)))
            .join()
            .unwrap();
        assert_eq!(ducking.level(), Some(0.25));
        assert_eq!(levels.try_recv(), Ok(Some(0.25)));
    }
}
