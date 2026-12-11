//! The voice model of Read aloud, without UI: the set of files this machine's tier gets, its
//! download, cancel and removal (`toolcrab_fetch::set`), and the holder that keeps it in memory
//! (`toolcrab_tts::SpeechHolder`, in the app's shared memory budget). Every slow step (the look
//! at the disk, the search for the helper, a download, a removal) runs on a thread of its own;
//! the calls of the feature only read and change the cached state. Each change is published as a
//! `Status`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use toolcrab_engine_kit::{Budget, Clock, Holder, Keep, NoRoom};
use toolcrab_fetch::File;
use toolcrab_fetch::set::{self, DownloadFailure, Downloads, Fetch, ModelState, Report};
use toolcrab_tts::models::ModelSet;
use toolcrab_tts::{Engine, Error, LoadOptions, Loads, ModelFiles, SpeechHolder};

/// The name of the holder's unloading thread.
const THREAD: &str = "toolcrab-voice-model";

/// Whether the voice model can be used now, and why not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Ready,
    Unready(Reason),
}

/// Why the voice model cannot be used now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    /// The service looks at the model's files and for the helper after its start.
    Starting,
    /// The `toolcrab-tts` helper program is not at this path: the app is installed incompletely.
    HelperMissing(PathBuf),
    NoModel,
    /// Bytes of the whole set.
    Downloading {
        done: u64,
        total: u64,
    },
    DownloadFailed(DownloadFailure),
}

/// What the page and `read_aloud.status` show, as the service last found it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub state: State,
    /// The set of files this machine's tier gets.
    pub set: &'static ModelSet,
    /// The download state of the set, for the model block.
    pub model: ModelState,
}

/// The service's parts that differ in tests.
pub struct Deps<E> {
    /// The folder of the voice model's files.
    pub dir: PathBuf,
    pub set: &'static ModelSet,
    pub fetch: Arc<dyn Fetch>,
    /// Prepares the folders and finds the helper, giving the engine over it or the path where
    /// the helper is missing; looks at the disk, so it runs on the start thread.
    pub engine: Box<dyn FnOnce() -> Result<E, PathBuf> + Send>,
    pub clock: Arc<dyn Clock>,
    /// The memory limit the app's models share; none: the model is counted nowhere.
    pub budget: Option<Arc<Budget>>,
}

/// Gets each new `Status`, on the thread that made the change.
pub type Publish = Arc<dyn Fn(Status) + Send + Sync>;

/// What the feature asks of the running service; `VoiceModel` is the one there is.
pub trait Model: Send + Sync {
    fn status(&self) -> Status;
    /// How long the model stays in memory after a use.
    fn set_keep(&self, keep: Keep);
    /// Downloads the set; nothing when it is there or coming. Refused while the service starts
    /// or removes the files.
    fn download(&self) -> Result<(), String>;
    /// Stops the download; the part kept on disk lets the next one resume.
    fn cancel(&self);
    /// Takes the model out of memory and removes its files, on a thread; refused while it
    /// downloads.
    fn remove(&self) -> Result<(), String>;
    /// Stops the download and drops the holder, which leaves the budget once no removal holds
    /// it; nothing is published after this.
    fn stop(&self);
}

/// The running service of the voice model of engine `E`.
pub struct VoiceModel<E: Engine + 'static> {
    dir: PathBuf,
    set: &'static ModelSet,
    fetch: Arc<dyn Fetch>,
    publish: Publish,
    me: Weak<Self>,
    inner: Mutex<Inner<E>>,
}

struct Inner<E: Engine + 'static> {
    stopped: bool,
    keep: Keep,
    /// `None` until the start thread looked; then the holder over the helper, or where the
    /// helper is missing.
    helper: Option<Result<Arc<SpeechHolder<E>>, PathBuf>>,
    /// Every file of the set is on disk with its size.
    present: bool,
    downloads: Downloads,
    removing: bool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the budget's refusal of a load becomes.
fn no_room(why: NoRoom) -> Error {
    Error::LoadFailed(why.to_string())
}

/// Starts the service: publishes `Reason::Starting` at once, then looks for the helper and the
/// files on a thread of its own.
pub fn start<E: Engine + 'static>(
    deps: Deps<E>,
    keep: Keep,
    publish: Publish,
) -> std::io::Result<Arc<VoiceModel<E>>> {
    let Deps {
        dir,
        set,
        fetch,
        engine,
        clock,
        budget,
    } = deps;
    let model = Arc::new_cyclic(|me| VoiceModel {
        dir,
        set,
        fetch,
        publish,
        me: me.clone(),
        inner: Mutex::new(Inner {
            stopped: false,
            keep,
            helper: None,
            present: false,
            downloads: Downloads::default(),
            removing: false,
        }),
    });
    model.changed(&lock(&model.inner));
    let me = Arc::downgrade(&model);
    std::thread::Builder::new()
        .name("toolcrab-read-aloud-start".into())
        .spawn(move || {
            let Some(model) = me.upgrade() else { return };
            let found = engine().and_then(|engine| {
                let loads = Loads(engine);
                let holder = match &budget {
                    Some(budget) => Holder::start_sharing(loads, clock, THREAD, budget, no_room),
                    None => Holder::start(loads, clock, THREAD),
                };
                holder.map_err(|error| {
                    log::error!("read aloud: the voice model's holder did not start: {error}");
                    PathBuf::new()
                })
            });
            let present = model.on_disk();
            {
                let mut inner = lock(&model.inner);
                if inner.stopped {
                    return;
                }
                if let Err(path) = &found {
                    log::warn!("read aloud: no speech helper at {}", path.display());
                }
                inner.helper = Some(found);
                inner.present = present;
                model.changed(&inner);
            }
            model.configure();
        })?;
    Ok(model)
}

impl<E: Engine + 'static> VoiceModel<E> {
    fn files(&self) -> [File<'static>; 2] {
        self.set.files()
    }

    /// Whether every file of the set is on disk; reads the disk.
    fn on_disk(&self) -> bool {
        set::present(&self.dir, &self.files())
    }

    fn model_files(&self) -> ModelFiles {
        ModelFiles {
            model: self.dir.join(self.set.model.name),
            codec: self.dir.join(self.set.codec.name),
            options: LoadOptions::default(),
        }
    }

    fn status_of(&self, inner: &Inner<E>) -> Status {
        let model = inner.downloads.state(self.set.id, inner.present);
        let state = match (&inner.helper, &model) {
            (None, _) => State::Unready(Reason::Starting),
            (Some(Err(path)), _) => State::Unready(Reason::HelperMissing(path.clone())),
            (Some(Ok(_)), ModelState::Ready) => State::Ready,
            (Some(Ok(_)), ModelState::Missing) => State::Unready(Reason::NoModel),
            (Some(Ok(_)), ModelState::Downloading { done, total }) => {
                State::Unready(Reason::Downloading {
                    done: *done,
                    total: *total,
                })
            }
            (Some(Ok(_)), ModelState::Failed(why)) => {
                State::Unready(Reason::DownloadFailed(why.clone()))
            }
        };
        Status {
            state,
            set: self.set,
            model,
        }
    }

    /// Publishes the status of `inner`, unless the service stopped.
    fn changed(&self, inner: &Inner<E>) {
        if !inner.stopped {
            (self.publish)(self.status_of(inner));
        }
    }

    /// Gives the holder the files and the keep while the files are there. Called without the
    /// lock: the holder may unload, which may call back.
    fn configure(&self) {
        let (holder, keep) = {
            let inner = lock(&self.inner);
            match &inner.helper {
                Some(Ok(holder)) if inner.present && !inner.stopped => (holder.clone(), inner.keep),
                _ => return,
            }
        };
        holder.configure(self.model_files(), keep);
    }

    /// The holder, for the tests.
    #[cfg(test)]
    pub(crate) fn holder(&self) -> Option<Arc<SpeechHolder<E>>> {
        lock(&self.inner).helper.clone()?.ok()
    }

    fn start_download(&self, inner: &mut Inner<E>) {
        let me = self.me.clone();
        inner.downloads.start(
            self.set.id,
            self.files().to_vec(),
            self.dir.clone(),
            self.fetch.clone(),
            move |report| {
                if let Some(model) = me.upgrade() {
                    model.reported(report);
                }
            },
        );
    }

    /// A report of the download's thread.
    fn reported(&self, report: Report) {
        match report {
            Report::Progress { done, total } => {
                let mut inner = lock(&self.inner);
                inner.downloads.progress(done, total);
                self.changed(&inner);
            }
            Report::Finished(result) => {
                let present = self.on_disk();
                {
                    let mut inner = lock(&self.inner);
                    let again = inner.downloads.finished(result);
                    inner.present = present;
                    if again.is_some() && !present && !inner.stopped {
                        self.start_download(&mut inner);
                    }
                    self.changed(&inner);
                }
                self.configure();
            }
        }
    }

    /// Takes the model out of memory, then removes the files; on the removal's thread.
    fn removed(&self, holder: Option<Arc<SpeechHolder<E>>>) {
        let files = self.files();
        let mut result = Ok(false);
        let mut remove = || result = set::remove(&self.dir, &files);
        match &holder {
            Some(holder) => {
                let model = self.dir.join(self.set.model.name);
                holder.without(|chosen| chosen.model == model, &mut remove);
            }
            None => remove(),
        }
        match &result {
            Ok(removed) => log::info!("read aloud: voice model removed ({removed})"),
            Err(error) => log::warn!("read aloud: the voice model was not removed: {error}"),
        }
        let present = self.on_disk();
        let mut inner = lock(&self.inner);
        inner.removing = false;
        inner.present = present;
        self.changed(&inner);
    }
}

impl<E: Engine + 'static> Model for VoiceModel<E> {
    fn status(&self) -> Status {
        self.status_of(&lock(&self.inner))
    }

    fn set_keep(&self, keep: Keep) {
        let changed = {
            let mut inner = lock(&self.inner);
            std::mem::replace(&mut inner.keep, keep) != keep
        };
        if changed {
            self.configure();
        }
    }

    fn download(&self) -> Result<(), String> {
        let mut inner = lock(&self.inner);
        if inner.removing {
            return Err("the voice model is being removed; try again in a moment".into());
        }
        if inner.helper.is_none() {
            return Err("Read aloud is starting; try again in a moment".into());
        }
        if inner.present {
            return Ok(());
        }
        inner.downloads.clear_failure();
        self.start_download(&mut inner);
        self.changed(&inner);
        Ok(())
    }

    fn cancel(&self) {
        let mut inner = lock(&self.inner);
        inner.downloads.cancel();
        self.changed(&inner);
    }

    fn remove(&self) -> Result<(), String> {
        let mut inner = lock(&self.inner);
        if inner.downloads.running().is_some() {
            return Err("the voice model is downloading; cancel the download first".into());
        }
        if inner.removing {
            return Ok(());
        }
        let Some(me) = self.me.upgrade() else {
            return Ok(());
        };
        let holder = inner.helper.clone().and_then(Result::ok);
        let spawned = std::thread::Builder::new()
            .name("toolcrab-voice-model-remove".into())
            .spawn(move || me.removed(holder));
        match spawned {
            Ok(_) => {
                inner.removing = true;
                inner.downloads.clear_failure();
                Ok(())
            }
            Err(error) => Err(format!("cannot start the removal: {error}")),
        }
    }

    fn stop(&self) {
        let mut inner = lock(&self.inner);
        inner.stopped = true;
        inner.downloads.cancel();
        inner.helper = None;
    }
}

#[cfg(test)]
pub(crate) mod tests;
