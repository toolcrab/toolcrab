//! The speech model in memory: a [`toolcrab_engine_kit::Holder`] that loads the chosen model at
//! the first unit and unloads it once it has been idle for its [`toolcrab_engine_kit::Keep`]. With
//! [`crate::ProcessEngine`] the unload ends the helper process; the next unit starts it again.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use toolcrab_engine_kit::{Holder, Load};

use crate::engine::{Engine, Error, LoadOptions, Result, Unit};

/// What a speech model is loaded from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelFiles {
    pub model: PathBuf,
    pub codec: PathBuf,
    pub options: LoadOptions,
}

/// Loads [`ModelFiles`] with the engine `E`.
#[derive(Debug)]
pub struct Loads<E>(pub E);

impl<E: Engine + 'static> Load for Loads<E> {
    type Key = ModelFiles;
    type Loaded = E::Loaded;
    type Error = Error;

    fn load(&self, files: &ModelFiles) -> Result<E::Loaded> {
        self.0.load(&files.model, &files.codec, &files.options)
    }

    /// The sizes of the model file and the codec file: the memory they take once loaded, near
    /// enough; a file that cannot be read counts 0, so the load goes on and reports it itself.
    fn bytes(&self, files: &ModelFiles) -> u64 {
        [&files.model, &files.codec]
            .into_iter()
            .map(|path| std::fs::metadata(path).map_or(0, |meta| meta.len()))
            .sum()
    }

    fn alive(&self, loaded: &E::Loaded) -> bool {
        self.0.is_alive(loaded)
    }

    fn no_choice(&self) -> Error {
        Error::LoadFailed("no speech model is chosen".into())
    }

    fn cancelled(&self) -> Error {
        Error::Cancelled
    }
}

/// The holder of the speech model of `E`; [`Holder::configure`] chooses the files.
pub type SpeechHolder<E> = Holder<Loads<E>>;

/// Speaks `unit` as [`Engine::speak`] does, on the model of `holder`, loading it first when it is
/// not in memory. A cancel set before the turn or during the load is [`Error::Cancelled`] without
/// speaking; the model, just loaded or not, stays as its [`toolcrab_engine_kit::Keep`] says, a
/// cancel while it speaks too. A model gone after the unit (a death) is dropped; the next unit
/// loads again. A model that died finishing a given-up unit, before this one was sent
/// ([`Error::GivenUpDied`]), is loaded again and the unit spoken once more on it.
pub fn speak<E: Engine + 'static>(
    holder: &SpeechHolder<E>,
    unit: &Unit,
    on_audio: &mut dyn FnMut(&[i16]),
    cancel: &AtomicBool,
) -> Result<usize> {
    speak_with_start(holder, unit, &mut || {}, on_audio, cancel)
}

/// [`speak`], calling `on_start` when the engine begins the unit, past the load, the wait for the
/// turn and the rest of a given-up unit (see [`Engine::speak_with_start`]).
pub fn speak_with_start<E: Engine + 'static>(
    holder: &SpeechHolder<E>,
    unit: &Unit,
    on_start: &mut dyn FnMut(),
    on_audio: &mut dyn FnMut(&[i16]),
    cancel: &AtomicBool,
) -> Result<usize> {
    let engine = &holder.loader().0;
    let mut once = || {
        holder.run(cancel, |model| {
            engine.speak_with_start(model, unit, on_start, on_audio, cancel)
        })
    };
    match once() {
        Err(Error::GivenUpDied(_)) => once(),
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Voice;
    use crate::fake::{FakeEngine, RealClock};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    use toolcrab_engine_kit::{Clock, Held, IDLE_MS, Keep};

    /// Wall time moved by hand, waking the unloading thread.
    #[derive(Default)]
    struct HandClock {
        now: AtomicU64,
        wakers: Mutex<Vec<Box<dyn Fn() + Send + Sync>>>,
    }

    impl HandClock {
        fn advance(&self, ms: u64) {
            self.now.fetch_add(ms, Ordering::SeqCst);
            for wake in self.wakers.lock().unwrap().iter() {
                wake();
            }
        }
    }

    impl Clock for HandClock {
        fn now_ms(&self) -> u64 {
            self.now.load(Ordering::SeqCst)
        }
        fn on_jump(&self, wake: Box<dyn Fn() + Send + Sync>) {
            self.wakers.lock().unwrap().push(wake);
        }
    }

    fn files() -> ModelFiles {
        ModelFiles {
            model: "omnivoice-q8.gguf".into(),
            codec: "codec.gguf".into(),
            options: LoadOptions { threads: Some(3) },
        }
    }

    fn rig() -> (Arc<HandClock>, Arc<SpeechHolder<FakeEngine>>) {
        let clock = Arc::new(HandClock::default());
        let engine = FakeEngine::new(Arc::new(RealClock));
        let holder = Holder::start(Loads(engine), clock.clone(), "test-speech").unwrap();
        holder.configure(files(), Keep::FiveMinutes);
        (clock, holder)
    }

    fn say(holder: &SpeechHolder<FakeEngine>, cancel: bool) -> Result<usize> {
        let unit = Unit {
            duration: Some(1.0),
            ..Unit::new(
                "Привіт.",
                Voice {
                    path: "uk.rvq".into(),
                    text: "Так.".into(),
                },
            )
        };
        speak(holder, &unit, &mut |_| {}, &AtomicBool::new(cancel))
    }

    fn loads(holder: &SpeechHolder<FakeEngine>) -> usize {
        holder.loader().0.loads()
    }

    fn wait_for(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn the_first_unit_loads_the_chosen_files_and_the_next_reuses_them() {
        let (_, holder) = rig();
        assert_eq!(loads(&holder), 0, "nothing before the first unit");
        assert_eq!(say(&holder, false), Ok(24_000));
        assert_eq!(say(&holder, false), Ok(24_000));
        assert_eq!(loads(&holder), 1);
        assert_eq!(
            holder.state(),
            Held {
                loaded: Some(files()),
                busy: false
            }
        );
        assert_eq!(holder.loader().0.units().len(), 2);
    }

    #[test]
    fn idle_for_the_keep_unloads_and_the_next_unit_loads_again() {
        let (clock, holder) = rig();
        say(&holder, false).unwrap();
        clock.advance(IDLE_MS - 1);
        holder.expire();
        assert_eq!(holder.state().loaded, Some(files()), "just before");
        clock.advance(1);
        wait_for("the unload", || holder.state().loaded.is_none());
        assert_eq!(say(&holder, false), Ok(24_000));
        assert_eq!(loads(&holder), 2);
    }

    #[test]
    fn a_cancel_before_the_turn_skips_the_unit_without_a_load() {
        let (_, holder) = rig();
        assert_eq!(say(&holder, true), Err(Error::Cancelled));
        assert_eq!(loads(&holder), 0, "nothing loaded");
        assert!(holder.loader().0.units().is_empty());
        say(&holder, false).unwrap();
        assert_eq!(say(&holder, true), Err(Error::Cancelled));
        assert_eq!(holder.state().loaded, Some(files()), "the model stays");
        assert_eq!(holder.loader().0.units().len(), 1, "only the first unit");
        assert_eq!(loads(&holder), 1);
    }

    #[test]
    fn a_helper_that_died_is_dropped_and_the_next_unit_loads_again() {
        let (_, holder) = rig();
        say(&holder, false).unwrap();
        holder
            .loader()
            .0
            .fail_next_speak(Error::HelperDied("crash".into()));
        assert_eq!(say(&holder, false), Err(Error::HelperDied("crash".into())));
        assert_eq!(holder.state().loaded, None, "the dead helper is dropped");
        assert_eq!(say(&holder, false), Ok(24_000));
        assert_eq!(loads(&holder), 2);
    }

    #[test]
    fn a_death_on_the_given_up_unit_loads_again_and_speaks_the_unit_once() {
        let (_, holder) = rig();
        say(&holder, false).unwrap();
        holder
            .loader()
            .0
            .fail_next_speak(Error::GivenUpDied("hung".into()));
        assert_eq!(say(&holder, false), Ok(24_000));
        assert_eq!(loads(&holder), 2, "a fresh model");
        assert_eq!(holder.loader().0.units().len(), 3, "the unit tried twice");
    }

    #[test]
    fn a_second_failure_after_the_reload_is_not_retried() {
        let (_, holder) = rig();
        say(&holder, false).unwrap();
        let engine = &holder.loader().0;
        engine.fail_next_speak(Error::GivenUpDied("hung".into()));
        engine.fail_next_speak(Error::GivenUpDied("hung again".into()));
        assert_eq!(
            say(&holder, false),
            Err(Error::GivenUpDied("hung again".into()))
        );
        assert_eq!(loads(&holder), 2, "one reload only");
        assert_eq!(say(&holder, false), Ok(24_000));
    }

    #[test]
    fn a_cancel_during_a_unit_keeps_the_model_for_the_next_unit() {
        let (_, holder) = rig();
        say(&holder, false).unwrap();
        holder.loader().0.fail_next_speak(Error::Cancelled);
        assert_eq!(say(&holder, false), Err(Error::Cancelled));
        assert_eq!(holder.state().loaded, Some(files()), "the helper stays");
        assert_eq!(say(&holder, false), Ok(24_000));
        assert_eq!(loads(&holder), 1, "no second load");
    }

    /// An engine clock whose first sleep sets `cancel`.
    struct CancelOnSleep(Mutex<Option<Arc<AtomicBool>>>);

    impl crate::fake::Clock for CancelOnSleep {
        fn sleep(&self, _: Duration) {
            if let Some(cancel) = self.0.lock().unwrap().take() {
                cancel.store(true, Ordering::SeqCst);
            }
        }
    }

    #[test]
    fn a_cancel_during_the_load_speaks_nothing_and_keeps_the_helper_for_the_next_unit() {
        let cancel = Arc::new(AtomicBool::new(false));
        let engine = FakeEngine::new(Arc::new(CancelOnSleep(Mutex::new(Some(cancel.clone())))))
            .with_load_delay(Duration::from_millis(1));
        let holder =
            Holder::start(Loads(engine), Arc::new(HandClock::default()), "test-speech").unwrap();
        holder.configure(files(), Keep::FiveMinutes);
        let unit = Unit::new(
            "Привіт.",
            Voice {
                path: "uk.rvq".into(),
                text: "Так.".into(),
            },
        );
        assert_eq!(
            speak(&holder, &unit, &mut |_| {}, &cancel),
            Err(Error::Cancelled)
        );
        assert!(holder.loader().0.units().is_empty(), "nothing spoken");
        assert_eq!(holder.state().loaded, Some(files()), "the helper stays");
        assert_eq!(say(&holder, false), Ok(24_000));
        assert_eq!(loads(&holder), 1, "no second load");
    }

    #[test]
    fn a_failed_load_speaks_nothing_and_the_next_unit_tries_again() {
        let (_, holder) = rig();
        holder
            .loader()
            .0
            .fail_next_load(Error::LoadFailed("bad file".into()));
        assert_eq!(
            say(&holder, false),
            Err(Error::LoadFailed("bad file".into()))
        );
        assert_eq!(holder.state(), Held::default());
        assert!(holder.loader().0.units().is_empty());
        assert_eq!(say(&holder, false), Ok(24_000));
        assert_eq!(loads(&holder), 1);
    }

    #[test]
    fn the_bytes_are_both_files_on_disk_and_a_missing_one_counts_nothing() {
        let dir = std::env::temp_dir().join(format!("toolcrab-tts-bytes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (model, codec) = (dir.join("model.gguf"), dir.join("codec.gguf"));
        std::fs::write(&model, [0; 7]).unwrap();
        std::fs::File::create(&codec)
            .unwrap()
            .set_len(5_000_000_001)
            .unwrap();
        let load = Loads(FakeEngine::new(Arc::new(RealClock)));
        let bytes = |model: &std::path::Path, codec: &std::path::Path| {
            load.bytes(&ModelFiles {
                model: model.into(),
                codec: codec.into(),
                options: LoadOptions::default(),
            })
        };
        assert_eq!(bytes(&model, &codec), 5_000_000_008, "both, past 4 GB");
        let absent = dir.join("absent.gguf");
        assert_eq!(bytes(&model, &absent), 7, "no codec: the model alone");
        assert_eq!(
            bytes(&absent, &codec),
            5_000_000_001,
            "no model: the codec alone"
        );
        assert_eq!(bytes(&absent, &absent), 0, "neither, no failure");
        assert_eq!(bytes("".as_ref(), "".as_ref()), 0, "no paths at all");
        std::fs::write(&model, b"").unwrap();
        assert_eq!(bytes(&model, &model), 0, "empty files");
        let holder = rig().1;
        assert_eq!(
            holder.loader().bytes(&files()),
            0,
            "the rig's names are no files"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn no_chosen_files_is_a_load_failure() {
        let holder = Holder::start(
            Loads(FakeEngine::new(Arc::new(RealClock))),
            Arc::new(HandClock::default()),
            "test-speech",
        )
        .unwrap();
        assert_eq!(
            say(&holder, false),
            Err(Error::LoadFailed("no speech model is chosen".into()))
        );
        assert_eq!(loads(&holder), 0);
    }
}
