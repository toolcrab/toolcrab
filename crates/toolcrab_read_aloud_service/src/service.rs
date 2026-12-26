//! Read aloud as the app shares it: built once, its model made at `start`, a text read by whoever
//! holds a clone.

use std::io;
use std::sync::{Arc, Mutex};

use toolcrab_engine_kit::Keep;
use toolcrab_platform::TextBlock;

use crate::{Model, Moved, Publish, ReadError, Reading, Source, lock};

/// Gets each refusal or failure of a reading the user is told of in a notice, from any thread.
pub type Tell = Arc<dyn Fn(ReadError) + Send + Sync>;

/// What the running service tells the one who started it.
pub struct Hooks {
    pub publish: Publish,
    pub tell: Tell,
    pub moved: Moved,
}

/// Starts the model; called by `ReadAloudService::start` only.
pub type StartModel = Box<dyn Fn(Keep, Hooks) -> io::Result<Arc<dyn Model>> + Send + Sync>;

/// A reading of a source with the voices, the speed and the language the user has set now.
pub type AsSet = Arc<dyn Fn(Source) -> Reading + Send + Sync>;

struct Running {
    model: Arc<dyn Model>,
    as_set: AsSet,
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
        let model = (self.0.start_model)(keep, hooks)?;
        *lock(&self.0.running) = Some(Running {
            model: model.clone(),
            as_set,
        });
        Ok(model)
    }

    /// Stops the model (`Model::stop`); whether it was started. `start` starts it anew.
    pub fn stop(&self) -> bool {
        let _life = lock(&self.0.life);
        let running = lock(&self.0.running).take();
        if let Some(running) = &running {
            running.model.stop();
        }
        running.is_some()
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
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::testing::{FakeFetch, deps, folder, install, until};
    use crate::{LANGUAGES, Outcome, State, language_of};

    fn hooks() -> Hooks {
        Hooks {
            publish: Arc::new(|_| ()),
            tell: Arc::new(|_| ()),
            moved: Arc::new(|| ()),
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
        assert!(!user.stop(), "nothing to stop");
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

        assert!(user.stop());
        assert!(service.model().is_none(), "stopped for every holder");
        assert_eq!(read(), None);
        assert!(!service.stop(), "once");
        start().unwrap();
        assert_eq!(made.load(Ordering::SeqCst), 2, "a new model at a new start");
        assert!(user.model().is_some());
        service.stop();
        std::fs::remove_dir_all(&dir).unwrap();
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
