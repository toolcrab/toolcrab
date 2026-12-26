//! Read aloud as the app shares it: built once, its model made at `start`, a text read by whoever
//! holds a clone.

use std::io;
use std::sync::{Arc, Mutex};

use toolcrab_engine_kit::Keep;
use toolcrab_platform::TextBlock;

use crate::{Model, Moved, Publish, ReadError, Reading, Source, lock};

/// Gets each refusal or failure of a reading the user is told of in a notice, from any thread.
pub type Tell = Arc<dyn Fn(ReadError) + Send + Sync>;

/// Called once the service was stopped, by any holder and on its thread, after the last
/// `Publish`. The next start waits for its return, so it never starts or stops the service.
pub type Stopped = Arc<dyn Fn() + Send + Sync>;

/// What the running service tells the one who started it.
pub struct Hooks {
    pub publish: Publish,
    pub tell: Tell,
    pub moved: Moved,
    pub stopped: Stopped,
}

/// Starts the model; called by `ReadAloudService::start` only.
pub type StartModel = Box<dyn Fn(Keep, Hooks) -> io::Result<Arc<dyn Model>> + Send + Sync>;

/// A reading of a source with the voices, the speed and the language the user has set now.
pub type AsSet = Arc<dyn Fn(Source) -> Reading + Send + Sync>;

struct Running {
    model: Arc<dyn Model>,
    as_set: AsSet,
    stopped: Stopped,
}

struct Shared {
    start_model: StartModel,
    /// `Some` while started.
    running: Mutex<Option<Running>>,
    /// Taken by `start` and `stop`: one model at a time.
    life: Mutex<()>,
}

/// The app's Read aloud (see the module doc); clones share it. The Read aloud module starts and
/// stops it, so nothing is read anywhere while that module is off.
#[derive(Clone)]
pub struct ReadAloudService(Arc<Shared>);

impl ReadAloudService {
    /// A stopped service; starts and opens nothing.
    pub fn new(start_model: StartModel) -> Self {
        Self(Arc::new(Shared {
            start_model,
            running: Mutex::default(),
            life: Mutex::default(),
        }))
    }

    /// Both are the same service, not two alike.
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Starts the model; the running one, with what it was started with, when it is started
    /// already. An error leaves the service stopped, though `hooks` may have heard of its start.
    pub fn start(&self, keep: Keep, as_set: AsSet, hooks: Hooks) -> io::Result<Arc<dyn Model>> {
        let _life = lock(&self.0.life);
        if let Some(model) = self.model() {
            return Ok(model);
        }
        let stopped = hooks.stopped.clone();
        let model = (self.0.start_model)(keep, hooks)?;
        *lock(&self.0.running) = Some(Running {
            model: model.clone(),
            as_set,
            stopped,
        });
        Ok(model)
    }

    /// Stops the model (`Model::stop`) and tells its starter (`Hooks::stopped`); nothing while
    /// stopped. `start` starts it anew.
    pub fn stop(&self) {
        let _life = lock(&self.0.life);
        let running = lock(&self.0.running).take();
        if let Some(running) = running {
            running.model.stop();
            (running.stopped)();
        }
    }

    /// The running model; `None` while stopped. Ask for it at each use: a kept one is dead after
    /// a `stop`.
    pub fn model(&self) -> Option<Arc<dyn Model>> {
        lock(&self.0.running)
            .as_ref()
            .map(|running| running.model.clone())
    }

    /// Reads `text` and its `blocks` (as `SelectionRead::blocks`), handed over in the app, as the
    /// user's settings say: it replaces the reading that runs, and the user is told of a refusal
    /// as of any reading's. The reading's number; `None` when refused or while stopped.
    pub fn read_text(&self, text: String, blocks: Vec<TextBlock>) -> Option<u64> {
        let (model, as_set) = {
            let running = lock(&self.0.running);
            let running = running.as_ref()?;
            (running.model.clone(), running.as_set.clone())
        };
        model.read_given(text, blocks, as_set(Source::Given)).ok()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::testing::{FakeFetch, FakeSounds, deps, folder, install, until};
    use crate::{Deps, LANGUAGES, Outcome, Reason, State, language_of};

    fn hooks() -> Hooks {
        Hooks {
            publish: Arc::new(|_| ()),
            tell: Arc::new(|_| ()),
            moved: Arc::new(|| ()),
            stopped: Arc::new(|| ()),
        }
    }

    /// `AsSet` that notes the sources it was asked for.
    fn noting(asked: &Arc<Mutex<Vec<Source>>>) -> AsSet {
        let asked = asked.clone();
        Arc::new(move |source| {
            lock(&asked).push(source);
            Reading {
                source,
                speed: 1.0,
                language: language_of("en"),
                voices: LANGUAGES.map(|_| None),
            }
        })
    }

    #[test]
    fn a_clone_reads_a_text_from_a_start_to_its_stop_only() {
        let dir = folder("service-life");
        install(&dir);
        let made = Arc::new(AtomicUsize::new(0));
        let (at, count) = (dir.clone(), made.clone());
        let service = ReadAloudService::new(Box::new(move |keep, hooks| {
            count.fetch_add(1, Ordering::SeqCst);
            let deps = deps(&at, true, Arc::new(FakeFetch::default()), None);
            Ok(crate::start(deps, keep, hooks.publish)? as Arc<dyn Model>)
        }));
        let user = service.clone();
        assert!(user.same(&service));
        let read = || user.read_text("Hello there.".into(), Vec::new());
        assert_eq!(read(), None, "not started");
        assert!(user.model().is_none());
        user.stop();
        assert_eq!(made.load(Ordering::SeqCst), 0);

        let asked = Arc::default();
        let start = || service.start(Keep::default(), noting(&asked), hooks());
        let model = start().unwrap();
        until("the look", || model.status().state == State::Ready);
        assert!(Arc::ptr_eq(&start().unwrap(), &model), "started once");
        assert_eq!(made.load(Ordering::SeqCst), 1);
        let id = read().expect("ready");
        assert_eq!(*lock(&asked), [Source::Given], "with the settings of now");
        until("the end", || {
            matches!(model.outcome(id), Some(Outcome::Finished { .. }))
        });

        user.stop();
        assert!(service.model().is_none(), "stopped for every holder");
        assert_eq!(read(), None);
        service.stop();
        start().unwrap();
        assert_eq!(made.load(Ordering::SeqCst), 2, "a new model at a new start");
        assert!(user.model().is_some());
        service.stop();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn two_services_built_alike_are_not_the_same() {
        let build = || ReadAloudService::new(Box::new(|_, _| Err(io::Error::other("never"))));
        let (one, two) = (build(), build());
        assert!(!one.same(&two) && !two.same(&one));
        assert!(!one.clone().same(&two), "nor a clone of one and the other");
        assert!(one.same(&one.clone()) && one.same(&one));
    }

    /// A service over the fakes in a fresh folder, without the model's files.
    fn without_files(name: &str, sounds: &Arc<FakeSounds>) -> (ReadAloudService, PathBuf) {
        let dir = folder(name);
        let (at, sounds) = (dir.clone(), sounds.clone());
        let service = ReadAloudService::new(Box::new(move |keep, hooks| {
            let deps = Deps {
                sounds: sounds.clone(),
                ..deps(&at, true, Arc::new(FakeFetch::default()), None)
            };
            Ok(crate::start(deps, keep, hooks.publish)? as Arc<dyn Model>)
        }));
        (service, dir)
    }

    #[test]
    fn the_starter_hears_each_stop_once_whoever_asks_and_nothing_after_it() {
        let (service, dir) = without_files("service-stopped", &Arc::default());
        let told = Arc::<Mutex<Vec<&str>>>::default();
        let start = || {
            let (status, stopped) = (told.clone(), told.clone());
            let hooks = Hooks {
                publish: Arc::new(move |_| lock(&status).push("status")),
                stopped: Arc::new(move || lock(&stopped).push("stopped")),
                ..hooks()
            };
            service
                .start(Keep::default(), noting(&Arc::default()), hooks)
                .unwrap()
        };
        let stops = || {
            lock(&told)
                .iter()
                .filter(|told| **told == "stopped")
                .count()
        };
        let holder = service.clone();
        holder.stop();
        assert_eq!(stops(), 0, "nothing ran");
        for round in 1..=2 {
            let model = start();
            until("the look", || {
                model.status().state == State::Unready(Reason::NoModel)
            });
            assert_eq!(stops(), round - 1, "it runs");
            holder.stop();
            service.stop();
            assert_eq!(stops(), round);
            assert_eq!(lock(&told).last(), Some(&"stopped"), "no status after it");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_read_that_meets_the_stop_is_refused_in_silence() {
        for meets in [false, true] {
            let sounds = Arc::<FakeSounds>::default();
            let (service, dir) = without_files("service-meets-stop", &sounds);
            // `read_text` asks for the settings once it has the model.
            let holder = service.clone();
            let as_set = noting(&Arc::default());
            let as_set: AsSet = Arc::new(move |source| {
                if meets {
                    assert!(holder.model().is_some(), "it runs until now");
                    holder.stop();
                }
                as_set(source)
            });
            let model = service.start(Keep::default(), as_set, hooks()).unwrap();
            until("the look", || {
                model.status().state == State::Unready(Reason::NoModel)
            });
            assert_eq!(service.read_text("Hello.".into(), Vec::new()), None);
            let told = usize::from(!meets);
            assert_eq!(sounds.cues().len(), told, "met the stop: {meets}");
            assert_eq!(sounds.notices().len(), told, "met the stop: {meets}");
            service.stop();
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn a_failed_start_leaves_it_stopped() {
        let service =
            ReadAloudService::new(Box::new(|_, _| Err(io::Error::other("no data folder"))));
        let started = service.start(Keep::default(), noting(&Arc::default()), hooks());
        assert_eq!(started.map(drop).unwrap_err().to_string(), "no data folder");
        assert!(service.model().is_none());
        assert_eq!(service.read_text("Hello.".into(), Vec::new()), None);
    }
}
