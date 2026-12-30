//! A scripted engine for the tests of other crates: sound, failures and delays without a process
//! or a model. It follows the real engine's rules: the same unit checks, a cancel keeps the loaded
//! model, and a death leaves it dead.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use crate::engine::{Engine, Error, LoadOptions, Result, Unit, duration_samples};

/// Waits for a duration; a test clock moves its time instead of sleeping.
pub trait Clock: Send + Sync {
    fn sleep(&self, duration: Duration);
}

/// Sleeps for real.
#[derive(Debug, Default, Clone, Copy)]
pub struct RealClock;

impl Clock for RealClock {
    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// Samples per character of a unit without a duration (60 ms: 500 characters are 30 s).
pub const SAMPLES_PER_CHAR: usize = 1440;
/// Pieces a unit's sound is delivered in.
pub const CHUNKS: usize = 4;
/// The size of every sample of the fake's square wave, not silence: its sign flips every
/// [`HALF_PERIOD`] samples (from +), as a steady level would be a drift below hearing.
pub const LEVEL: i16 = 1000;
/// Samples per half period: 600 Hz at the fake's 24 kHz.
pub const HALF_PERIOD: usize = 20;

/// A model loaded by [`FakeEngine`].
#[derive(Debug)]
pub struct FakeLoaded {
    pub model: PathBuf,
    pub codec: PathBuf,
    pub options: LoadOptions,
    alive: AtomicBool,
}

#[derive(Debug, Default)]
struct State {
    load_failures: VecDeque<Error>,
    speak_failures: VecDeque<Error>,
    units: Vec<Unit>,
    loads: usize,
}

/// An [`Engine`] that speaks every unit as a [`LEVEL`] square wave, as long as the unit's
/// [`Unit::duration`] (else [`SAMPLES_PER_CHAR`] per character), in [`CHUNKS`] pieces.
pub struct FakeEngine {
    clock: Arc<dyn Clock>,
    load_delay: Duration,
    chunk_delay: Duration,
    state: Mutex<State>,
}

impl FakeEngine {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            load_delay: Duration::ZERO,
            chunk_delay: Duration::ZERO,
            state: Mutex::default(),
        }
    }

    /// Each load waits this long on the clock.
    pub fn with_load_delay(mut self, delay: Duration) -> Self {
        self.load_delay = delay;
        self
    }

    /// Each piece of sound waits this long on the clock before it is delivered.
    pub fn with_chunk_delay(mut self, delay: Duration) -> Self {
        self.chunk_delay = delay;
        self
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A later load (in order) fails with `error`.
    pub fn fail_next_load(&self, error: Error) {
        self.state().load_failures.push_back(error);
    }

    /// A later [`Engine::speak`] (in order) fails with `error` before any sound;
    /// [`Error::HelperDied`], [`Error::GivenUpDied`] and [`Error::NotLoaded`] also leave the model
    /// dead.
    pub fn fail_next_speak(&self, error: Error) {
        self.state().speak_failures.push_back(error);
    }

    /// The units [`Engine::speak`] was called with that passed the checks.
    pub fn units(&self) -> Vec<Unit> {
        self.state().units.clone()
    }

    /// The successful loads so far.
    pub fn loads(&self) -> usize {
        self.state().loads
    }
}

impl std::fmt::Debug for FakeEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeEngine")
            .field("state", &*self.state())
            .finish_non_exhaustive()
    }
}

impl Engine for FakeEngine {
    type Loaded = FakeLoaded;

    fn load(&self, model: &Path, codec: &Path, options: &LoadOptions) -> Result<FakeLoaded> {
        self.clock.sleep(self.load_delay);
        let mut state = self.state();
        if let Some(error) = state.load_failures.pop_front() {
            return Err(error);
        }
        state.loads += 1;
        Ok(FakeLoaded {
            model: model.to_owned(),
            codec: codec.to_owned(),
            options: options.clone(),
            alive: AtomicBool::new(true),
        })
    }

    fn speak(
        &self,
        model: &FakeLoaded,
        unit: &Unit,
        on_audio: &mut dyn FnMut(&[i16]),
        cancel: &AtomicBool,
    ) -> Result<usize> {
        unit.check()?;
        let die = |error: Error| {
            model.alive.store(false, Ordering::SeqCst);
            Err(error)
        };
        if cancel.load(Ordering::SeqCst) {
            return Err(Error::Cancelled);
        }
        if !self.is_alive(model) {
            return Err(Error::NotLoaded);
        }
        let failure = {
            let mut state = self.state();
            state.units.push(unit.clone());
            state.speak_failures.pop_front()
        };
        match failure {
            Some(error @ (Error::HelperDied(_) | Error::GivenUpDied(_) | Error::NotLoaded)) => {
                return die(error);
            }
            Some(error) => return Err(error),
            None => {}
        }
        let total = unit.duration.map_or_else(
            || unit.text.chars().count() * SAMPLES_PER_CHAR,
            duration_samples,
        );
        let sound: Vec<i16> = (0..total)
            .map(|i| {
                if (i / HALF_PERIOD).is_multiple_of(2) {
                    LEVEL
                } else {
                    -LEVEL
                }
            })
            .collect();
        for chunk in sound.chunks(total.div_ceil(CHUNKS)) {
            if cancel.load(Ordering::SeqCst) {
                return Err(Error::Cancelled);
            }
            self.clock.sleep(self.chunk_delay);
            if cancel.load(Ordering::SeqCst) {
                return Err(Error::Cancelled);
            }
            on_audio(chunk);
        }
        Ok(total)
    }

    fn is_alive(&self, model: &FakeLoaded) -> bool {
        model.alive.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Voice;

    /// Runs after each sleep with the time slept so far.
    type Hook = Box<dyn Fn(Duration) + Send>;

    /// Moves its time by each sleep and runs a hook after it.
    #[derive(Default)]
    struct TestClock {
        slept: Mutex<Duration>,
        after: Mutex<Option<Hook>>,
    }

    impl Clock for TestClock {
        fn sleep(&self, duration: Duration) {
            let now = {
                let mut slept = self.slept.lock().unwrap();
                *slept += duration;
                *slept
            };
            if let Some(after) = &*self.after.lock().unwrap() {
                after(now);
            }
        }
    }

    fn setup() -> (Arc<TestClock>, FakeEngine, FakeLoaded) {
        let clock = Arc::new(TestClock::default());
        let engine = FakeEngine::new(clock.clone()).with_chunk_delay(Duration::from_millis(10));
        let model = engine
            .load(
                Path::new("m.gguf"),
                Path::new("c.gguf"),
                &LoadOptions::default(),
            )
            .unwrap();
        (clock, engine, model)
    }

    fn unit(text: &str, duration: Option<f64>) -> Unit {
        Unit {
            duration,
            ..Unit::new(
                text,
                Voice {
                    path: "v.rvq".into(),
                    text: "ref".into(),
                },
            )
        }
    }

    fn speak(
        engine: &FakeEngine,
        model: &FakeLoaded,
        unit: &Unit,
        cancel: &AtomicBool,
    ) -> (Vec<usize>, Result<usize>) {
        let mut pieces = Vec::new();
        let result = engine.speak(model, unit, &mut |pcm| pieces.push(pcm.len()), cancel);
        (pieces, result)
    }

    #[test]
    fn sound_length_follows_the_duration_or_the_text() {
        let (clock, engine, model) = setup();
        let no = AtomicBool::new(false);
        let (pieces, total) = speak(&engine, &model, &unit("Привіт.", Some(3.0)), &no);
        assert_eq!(total, Ok(72_000));
        assert_eq!(pieces, [18_000; 4]);
        let (pieces, total) = speak(&engine, &model, &unit("abc", None), &no);
        assert_eq!(total, Ok(3 * SAMPLES_PER_CHAR));
        assert_eq!(pieces.iter().sum::<usize>(), 3 * SAMPLES_PER_CHAR);
        assert_eq!(*clock.slept.lock().unwrap(), Duration::from_millis(80));
        assert_eq!(engine.units().len(), 2);
        assert!(engine.is_alive(&model));
    }

    #[test]
    fn a_bad_unit_fails_without_being_recorded() {
        let (_, engine, model) = setup();
        let (pieces, result) = speak(&engine, &model, &unit(" ", None), &AtomicBool::new(false));
        assert!(pieces.is_empty());
        assert!(matches!(result, Err(Error::BadRequest(_))));
        assert!(engine.units().is_empty());
        assert!(engine.is_alive(&model));
    }

    #[test]
    fn scripted_failures_play_in_order_and_death_sticks() {
        let (_, engine, model) = setup();
        let no = AtomicBool::new(false);
        engine.fail_next_speak(Error::BadRequest("no voice".into()));
        engine.fail_next_speak(Error::HelperDied("crash".into()));
        let u = unit("a", None);
        assert_eq!(
            speak(&engine, &model, &u, &no).1,
            Err(Error::BadRequest("no voice".into()))
        );
        assert!(engine.is_alive(&model));
        assert_eq!(
            speak(&engine, &model, &u, &no).1,
            Err(Error::HelperDied("crash".into()))
        );
        assert!(!engine.is_alive(&model));
        assert_eq!(speak(&engine, &model, &u, &no).1, Err(Error::NotLoaded));
    }

    #[test]
    fn a_scripted_not_loaded_leaves_the_model_dead() {
        let (_, engine, model) = setup();
        engine.fail_next_speak(Error::NotLoaded);
        let no = AtomicBool::new(false);
        assert_eq!(
            speak(&engine, &model, &unit("a", None), &no).1,
            Err(Error::NotLoaded)
        );
        assert!(!engine.is_alive(&model));
    }

    #[test]
    fn cancel_during_a_delay_stops_and_keeps_the_model() {
        let (clock, engine, model) = setup();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        *clock.after.lock().unwrap() = Some(Box::new(move |now| {
            if now >= Duration::from_millis(20) {
                flag.store(true, Ordering::SeqCst);
            }
        }));
        let (pieces, result) = speak(&engine, &model, &unit("a", Some(1.0)), &cancel);
        assert_eq!(pieces, [6000]);
        assert_eq!(result, Err(Error::Cancelled));
        assert!(engine.is_alive(&model));
        let (pieces, result) = speak(
            &engine,
            &model,
            &unit("b", Some(1.0)),
            &AtomicBool::new(false),
        );
        assert_eq!((pieces, result), (vec![6000; 4], Ok(24_000)));
    }

    #[test]
    fn a_cancel_set_before_speak_wins_over_a_scripted_failure() {
        let (_, engine, model) = setup();
        engine.fail_next_speak(Error::BadRequest("no voice".into()));
        let cancel = AtomicBool::new(true);
        let (pieces, result) = speak(&engine, &model, &unit("a", None), &cancel);
        assert!(pieces.is_empty());
        assert_eq!(result, Err(Error::Cancelled));
        assert!(engine.is_alive(&model));
        assert_eq!(engine.state().speak_failures.len(), 1);
    }

    #[test]
    fn a_failed_load_counts_no_load_and_the_next_one_works() {
        let clock = Arc::new(TestClock::default());
        let engine = FakeEngine::new(clock.clone()).with_load_delay(Duration::from_secs(1));
        engine.fail_next_load(Error::LoadFailed("bad file".into()));
        let load = || {
            engine.load(
                Path::new("m"),
                Path::new("c"),
                &LoadOptions { threads: Some(2) },
            )
        };
        assert_eq!(load().unwrap_err(), Error::LoadFailed("bad file".into()));
        assert_eq!(engine.loads(), 0);
        let model = load().unwrap();
        assert_eq!(model.options.threads, Some(2));
        assert_eq!(engine.loads(), 1);
        assert_eq!(*clock.slept.lock().unwrap(), Duration::from_secs(2));
    }
}
