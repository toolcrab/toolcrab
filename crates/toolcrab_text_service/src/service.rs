//! The one owner of the local text model: its files in the models folder, their downloads and
//! deletion, which one is chosen, the model in memory (through a [`TextHolder`]) and one status of
//! all of it, with subscriptions to its changes. Its parts (the folder, the fetch, the holder)
//! are made at [`TextService::start`] and let go at [`TextService::stop`]. Starts no thread of its
//! own.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use toolcrab_fetch::set::{self, Downloads, FailureCause, Fetch, ModelState, Report};
use toolcrab_llm::{ModelKind, Options};

use crate::catalog::{self, Keep, TEXT_DIR, TEXT_MODELS};
use crate::holder::TextHolder;
use crate::prompt::{RewriteError, rewrite_error};

/// The text models as the service knows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextModels {
    pub chosen: ModelKind,
    /// [`catalog::advised`] for `memory`; `None` when it is unknown.
    pub advised: Option<ModelKind>,
    /// The machine's memory in bytes.
    pub memory: Option<u64>,
    /// Every model of [`TEXT_MODELS`], in its order.
    pub models: Vec<TextModelState>,
    /// The model in memory.
    pub loaded: Option<ModelKind>,
    /// The last deletion that failed: its model and why. Cleared when a
    /// [`TextService::delete`] or [`TextService::download`] of that model starts, and by
    /// [`TextService::stop`].
    pub delete_error: Option<(ModelKind, DeleteFailure)>,
}

impl Default for TextModels {
    fn default() -> Self {
        Self {
            chosen: catalog::DEFAULT_TEXT_MODEL,
            advised: None,
            memory: None,
            models: Vec::new(),
            loaded: None,
            delete_error: None,
        }
    }
}

impl TextModels {
    /// The chosen model's file is there.
    pub fn ready(&self) -> bool {
        self.models
            .iter()
            .any(|model| model.kind == self.chosen && model.state == ModelState::Ready)
    }
}

/// A text model's file, as far as the service knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextModelState {
    pub kind: ModelKind,
    pub state: ModelState,
}

/// Why the file system did not delete a model's file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteFailure {
    /// What a window says.
    pub cause: FailureCause,
    /// The error as written, in English, for the CLI, MCP and the log.
    pub detail: String,
}

/// Why the service did not do what it was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// The service is stopped.
    Stopped,
    /// The model downloads now.
    Downloading,
    /// The file system refused.
    Failed(DeleteFailure),
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stopped => f.write_str("the text model service is stopped"),
            Self::Downloading => f.write_str("the text model downloads now"),
            Self::Failed(why) => write!(f, "the text model's file: {}", why.detail),
        }
    }
}

impl std::error::Error for Refused {}

/// Makes the holder of the model in memory.
pub type MakeHolder = Box<dyn Fn() -> std::io::Result<Arc<dyn TextHolder>> + Send + Sync>;

/// Makes the service's parts; called by [`TextService::start`] only.
pub type MakeParts = Box<dyn Fn() -> std::io::Result<Parts> + Send + Sync>;

/// What the service is made of while it runs.
pub struct Parts {
    /// The models folder; the text models live in its [`TEXT_DIR`].
    pub models: PathBuf,
    pub fetch: Arc<dyn Fetch>,
    /// The machine's memory in bytes, for the advice; `None` when unknown.
    pub memory: Option<u64>,
    /// Makes the holder; called by [`TextService::start`] only.
    pub holder: MakeHolder,
}

type Callback = Arc<dyn Fn() + Send + Sync>;

struct State {
    chosen: ModelKind,
    keep: Keep,
    /// Counts the changes of `chosen` and `keep`: a holder given an older choice is given the
    /// latest one again.
    choice: u64,
    downloads: Downloads,
    /// `Some` while started.
    started: Option<Started>,
}

/// What exists only while the service is started.
struct Started {
    /// The text models' folder.
    dir: PathBuf,
    fetch: Arc<dyn Fetch>,
    memory: Option<u64>,
    holder: Arc<dyn TextHolder>,
    /// Whether each file of [`TEXT_MODELS`] was on disk at the last look.
    present: [bool; TEXT_MODELS.len()],
    /// [`TextModels::delete_error`].
    delete_error: Option<(ModelKind, DeleteFailure)>,
}

impl Started {
    fn refresh(&mut self) {
        for (present, model) in self.present.iter_mut().zip(&TEXT_MODELS) {
            *present = set::present(&self.dir, &[model.file.fetch_file()]);
        }
    }

    /// Forgets the failed deletion of `kind`; whether there was one.
    fn clear_delete_error(&mut self, kind: ModelKind) -> bool {
        let failed = matches!(&self.delete_error, Some((failed, _)) if *failed == kind);
        if failed {
            self.delete_error = None;
        }
        failed
    }
}

struct Shared {
    make: MakeParts,
    state: Mutex<State>,
    subscribers: Mutex<(u64, Vec<(u64, Callback)>)>,
    /// Taken by [`TextService::start`] and [`TextService::stop`]: one holder at a time.
    life: Mutex<()>,
}

/// The text model's service (see the module doc); clones share it.
#[derive(Clone)]
pub struct TextService(Arc<Shared>);

/// A subscription of [`TextService::subscribe`]; dropping it removes the callback.
#[must_use]
pub struct Subscription {
    service: Weak<Shared>,
    id: u64,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(shared) = self.service.upgrade() {
            lock(&shared.subscribers).1.retain(|(id, _)| *id != self.id);
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn path(dir: &Path, kind: ModelKind) -> PathBuf {
    dir.join(catalog::text_model(kind).file.file)
}

impl TextService {
    /// A stopped service with the default model chosen; calls nothing, spawns nothing and reads
    /// nothing. `make` gives the parts at each [`Self::start`].
    pub fn new(make: MakeParts) -> Self {
        Self(Arc::new(Shared {
            make,
            state: Mutex::new(State {
                chosen: catalog::DEFAULT_TEXT_MODEL,
                keep: Keep::default(),
                choice: 0,
                downloads: Downloads::default(),
                started: None,
            }),
            subscribers: Mutex::default(),
            life: Mutex::new(()),
        }))
    }

    /// Both are the same service, not two alike.
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Makes the parts and the holder, gives it the chosen model and looks which files are on
    /// disk; nothing when started. An error of either maker leaves the service stopped.
    ///
    /// Decision record: `docs/adr/0088-model-choice-and-deletion.md`.
    pub fn start(&self) -> std::io::Result<()> {
        {
            let _life = lock(&self.0.life);
            if lock(&self.0.state).started.is_some() {
                return Ok(());
            }
            let parts = (self.0.make)()?;
            let holder = (parts.holder)()?;
            let dir = parts.models.join(TEXT_DIR);
            let me = Arc::downgrade(&self.0);
            holder.on_change(Box::new(move || {
                if let Some(shared) = me.upgrade() {
                    shared.notify();
                }
            }));
            loop {
                let (choice, kind, keep) = {
                    let state = lock(&self.0.state);
                    (state.choice, state.chosen, state.keep)
                };
                holder.configure(kind, path(&dir, kind), keep);
                let mut state = lock(&self.0.state);
                if state.choice == choice {
                    let mut started = Started {
                        dir,
                        fetch: parts.fetch,
                        memory: parts.memory,
                        holder,
                        present: [false; TEXT_MODELS.len()],
                        delete_error: None,
                    };
                    started.refresh();
                    state.started = Some(started);
                    break;
                }
            }
        }
        self.0.notify();
        Ok(())
    }

    /// Stops the download (its part is kept) and lets the parts go: the model leaves memory
    /// once no answer runs. The choice and the last download failure are kept, the last
    /// deletion failure is not; [`Self::start`] starts again.
    pub fn stop(&self) {
        let started = {
            let _life = lock(&self.0.life);
            let mut state = lock(&self.0.state);
            state.downloads.cancel();
            state.started.take()
        };
        drop(started);
        self.0.notify();
    }

    /// Chooses the model and how long it stays in memory after an answer.
    ///
    /// Decision record: `docs/adr/0088-model-choice-and-deletion.md`.
    pub fn configure(&self, kind: ModelKind, keep: Keep) {
        let mut seen = {
            let mut state = lock(&self.0.state);
            state.chosen = kind;
            state.keep = keep;
            state.choice += 1;
            (state.choice, kind, keep, state.holder())
        };
        while let (choice, kind, keep, Some((holder, dir))) = seen {
            holder.configure(kind, path(&dir, kind), keep);
            let state = lock(&self.0.state);
            if state.choice == choice {
                break;
            }
            seen = (state.choice, state.chosen, state.keep, state.holder());
        }
        self.0.notify();
    }

    /// While stopped: `chosen` as set, no model present (so not [`TextModels::ready`]), `advised`,
    /// `memory`, `loaded` and `delete_error` `None`; a download that still ends shows as
    /// [`Downloads`] tells.
    pub fn status(&self) -> TextModels {
        let (chosen, models, memory, holder, delete_error) = {
            let state = lock(&self.0.state);
            let present = state
                .started
                .as_ref()
                .map_or([false; TEXT_MODELS.len()], |started| started.present);
            let models = TEXT_MODELS
                .iter()
                .zip(present)
                .map(|(model, present)| TextModelState {
                    kind: model.kind,
                    state: state.downloads.state(model.file.id, present),
                })
                .collect();
            let started = state.started.as_ref();
            (
                state.chosen,
                models,
                started.and_then(|started| started.memory),
                started.map(|started| started.holder.clone()),
                started.and_then(|started| started.delete_error.clone()),
            )
        };
        TextModels {
            chosen,
            advised: memory.map(catalog::advised),
            memory,
            models,
            loaded: holder.and_then(|holder| holder.state().loaded),
            delete_error,
        }
    }

    /// Calls `call` after each change of [`Self::status`] until the [`Subscription`] is dropped. It
    /// runs on the thread that made the change (a download's, an answer's, the holder's unloading
    /// thread, a caller's), may still run once after the [`Subscription`] was dropped on another
    /// thread, must be quick, and must not call [`Self::start`], [`Self::stop`],
    /// [`Self::configure`], [`Self::delete`] or [`Self::run`].
    pub fn subscribe(&self, call: impl Fn() + Send + Sync + 'static) -> Subscription {
        let mut subscribers = lock(&self.0.subscribers);
        subscribers.0 += 1;
        let id = subscribers.0;
        subscribers.1.push((id, Arc::new(call)));
        Subscription {
            service: Arc::downgrade(&self.0),
            id,
        }
    }

    /// Downloads the file of `kind`; nothing when it is there or coming. Another model's
    /// download stops (its part is kept) and this one follows.
    pub fn download(&self, kind: ModelKind) -> Result<(), Refused> {
        {
            let mut state = lock(&self.0.state);
            let State {
                downloads, started, ..
            } = &mut *state;
            let started = started.as_mut().ok_or(Refused::Stopped)?;
            started.clear_delete_error(kind);
            self.0.start_download(downloads, started, kind);
            started.refresh();
        }
        self.0.notify();
        Ok(())
    }

    /// Stops the download; the part kept on disk lets the next one resume.
    pub fn cancel(&self) {
        {
            let mut state = lock(&self.0.state);
            state.downloads.cancel();
            if let Some(started) = &mut state.started {
                started.refresh();
            }
        }
        self.0.notify();
    }

    /// Deletes the file of `kind`, the chosen one too, after taking it out of memory (waits for
    /// an answer that runs); `false` when it was not there. Refused while it downloads or waits
    /// to, and as [`Refused::Stopped`] when the service was stopped (and maybe started again)
    /// during the wait. A [`Refused::Failed`] stays in [`TextModels::delete_error`].
    ///
    /// Decision record: `docs/adr/0088-model-choice-and-deletion.md`.
    pub fn delete(&self, kind: ModelKind) -> Result<bool, Refused> {
        let (holder, dir, cleared) = {
            let mut state = lock(&self.0.state);
            let (holder, dir) = state.holder().ok_or(Refused::Stopped)?;
            let cleared = state
                .started
                .as_mut()
                .is_some_and(|started| started.clear_delete_error(kind));
            (holder, dir, cleared)
        };
        if cleared {
            self.0.notify();
        }
        let model = catalog::text_model(kind).file;
        let mut result = Err(Refused::Stopped);
        holder.without(&path(&dir, kind), &mut || {
            let mut state = lock(&self.0.state);
            let State {
                downloads, started, ..
            } = &mut *state;
            let Some(started) = started
                .as_mut()
                .filter(|started| Arc::ptr_eq(&started.holder, &holder))
            else {
                result = Err(Refused::Stopped);
                return;
            };
            result = if downloads.holds(model.id) {
                Err(Refused::Downloading)
            } else {
                set::remove(&started.dir, &[model.fetch_file()]).map_err(|error| {
                    Refused::Failed(DeleteFailure {
                        cause: FailureCause::of_disk(&error),
                        detail: error.to_string(),
                    })
                })
            };
            if let Err(Refused::Failed(why)) = &result {
                started.delete_error = Some((kind, why.clone()));
            }
            started.refresh();
        });
        self.0.notify();
        result
    }

    /// The answer of the chosen model to `user` under the instruction `system`, generated with
    /// `opts` ([`crate::actions::options`]), each piece to `on_piece` as it grows; waits for an
    /// answer that runs. [`RewriteError::NoModel`] while stopped, [`RewriteError::Cancelled`] soon
    /// after `cancel` is set, also while it waits.
    pub fn run(
        &self,
        system: &str,
        user: &str,
        opts: &Options,
        on_piece: &mut dyn FnMut(&str),
        cancel: &AtomicBool,
    ) -> Result<String, RewriteError> {
        let (holder, _) = lock(&self.0.state).holder().ok_or(RewriteError::NoModel)?;
        holder
            .run(system, user, opts, on_piece, cancel)
            .map_err(rewrite_error)
    }
}

impl State {
    /// The holder and the text models' folder while started.
    fn holder(&self) -> Option<(Arc<dyn TextHolder>, PathBuf)> {
        self.started
            .as_ref()
            .map(|started| (started.holder.clone(), started.dir.clone()))
    }
}

impl Shared {
    fn start_download(
        self: &Arc<Self>,
        downloads: &mut Downloads,
        started: &Started,
        kind: ModelKind,
    ) {
        let model = catalog::text_model(kind).file;
        let files = vec![model.fetch_file()];
        if set::present(&started.dir, &files) {
            return;
        }
        let me = Arc::downgrade(self);
        downloads.start(
            model.id,
            files,
            started.dir.clone(),
            started.fetch.clone(),
            move |report| {
                if let Some(shared) = me.upgrade() {
                    shared.reported(report);
                }
            },
        );
    }

    /// A report of the download's thread; while stopped it touches only the downloads.
    fn reported(self: &Arc<Self>, report: Report) {
        {
            let mut state = lock(&self.state);
            let State {
                downloads, started, ..
            } = &mut *state;
            match report {
                Report::Progress { done, total } => downloads.progress(done, total),
                Report::Finished(result) => {
                    let again = downloads.finished(result);
                    if let Some(started) = started {
                        started.refresh();
                        if let Some(kind) = again.and_then(ModelKind::from_id) {
                            self.start_download(downloads, started, kind);
                        }
                    }
                }
            }
        }
        self.notify();
    }

    fn notify(&self) {
        let calls: Vec<Callback> = lock(&self.subscribers)
            .1
            .iter()
            .map(|(_, call)| call.clone())
            .collect();
        for call in calls {
            call();
        }
    }
}

#[cfg(test)]
mod tests;
