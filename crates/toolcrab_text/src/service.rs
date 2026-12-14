//! The one owner of the local text model: its files in the models folder, their downloads and
//! deletion, which one is chosen, the model in memory (through a `TextHolder`) and one status of
//! all of it, with subscriptions to its changes. Starts no thread of its own.

use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use toolcrab_fetch::set::{self, Downloads, Fetch, ModelState, Report};
use toolcrab_llm::ModelKind;

use crate::catalog::{self, Keep, TEXT_DIR, TEXT_MODELS};
use crate::holder::TextHolder;
use crate::prompt::{RewriteError, rewrite_error};

/// The text models as the service knows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextModels {
    /// The chosen model.
    pub chosen: ModelKind,
    /// `catalog::advised` for `memory`; `None` when it is unknown.
    pub advised: Option<ModelKind>,
    /// The machine's memory in bytes.
    pub memory: Option<u64>,
    /// Every model of `catalog::TEXT_MODELS`, in its order.
    pub models: Vec<TextModelState>,
    /// The model in memory.
    pub loaded: Option<ModelKind>,
}

impl Default for TextModels {
    fn default() -> Self {
        Self {
            chosen: catalog::DEFAULT_TEXT_MODEL,
            advised: None,
            memory: None,
            models: Vec::new(),
            loaded: None,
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

/// Why the service did not do what it was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// The service is stopped.
    Stopped,
    /// The model downloads now.
    Downloading,
    /// The file system refused; its error.
    Failed(String),
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stopped => f.write_str("the text model service is stopped"),
            Self::Downloading => f.write_str("the text model downloads now"),
            Self::Failed(why) => write!(f, "the text model's file: {why}"),
        }
    }
}

impl std::error::Error for Refused {}

/// Makes the holder of the model in memory.
pub type MakeHolder = Box<dyn Fn() -> std::io::Result<Arc<dyn TextHolder>> + Send + Sync>;

/// What the service is made of.
pub struct Parts {
    /// The models folder; the text models live in its `catalog::TEXT_DIR`.
    pub models: PathBuf,
    pub fetch: Arc<dyn Fetch>,
    /// The machine's memory in bytes, for the advice; `None` when unknown.
    pub memory: Option<u64>,
    /// Makes the holder; called by `start` only.
    pub holder: MakeHolder,
}

type Callback = Arc<dyn Fn() + Send + Sync>;

struct State {
    chosen: ModelKind,
    keep: Keep,
    /// Counts the changes of `chosen` and `keep`: a holder given an older choice is given the
    /// latest one again.
    choice: u64,
    /// `Some` while started.
    holder: Option<Arc<dyn TextHolder>>,
    downloads: Downloads,
    /// Whether each file of `TEXT_MODELS` was on disk at the last look.
    present: [bool; TEXT_MODELS.len()],
}

struct Shared {
    dir: PathBuf,
    fetch: Arc<dyn Fetch>,
    memory: Option<u64>,
    make: MakeHolder,
    state: Mutex<State>,
    subscribers: Mutex<(u64, Vec<(u64, Callback)>)>,
    /// Taken by `start` and `stop`: one holder at a time.
    life: Mutex<()>,
}

/// The text model's service (see the module doc); clones share it.
#[derive(Clone)]
pub struct TextService(Arc<Shared>);

/// A subscription of `TextService::subscribe`; dropping it removes the callback.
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

impl TextService {
    /// A stopped service with the default model chosen; spawns nothing and reads nothing.
    pub fn new(parts: Parts) -> Self {
        Self(Arc::new(Shared {
            dir: parts.models.join(TEXT_DIR),
            fetch: parts.fetch,
            memory: parts.memory,
            make: parts.holder,
            state: Mutex::new(State {
                chosen: catalog::DEFAULT_TEXT_MODEL,
                keep: Keep::default(),
                choice: 0,
                holder: None,
                downloads: Downloads::default(),
                present: [false; TEXT_MODELS.len()],
            }),
            subscribers: Mutex::default(),
            life: Mutex::new(()),
        }))
    }

    /// Makes the holder, gives it the chosen model and looks which files are on disk; nothing
    /// when started.
    pub fn start(&self) -> std::io::Result<()> {
        {
            let _life = lock(&self.0.life);
            if lock(&self.0.state).holder.is_some() {
                return Ok(());
            }
            let holder = (self.0.make)()?;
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
                // Nothing is loaded yet, so this calls no subscriber.
                holder.configure(kind, self.0.path(kind), keep);
                let mut state = lock(&self.0.state);
                if state.choice == choice {
                    state.holder = Some(holder);
                    self.0.refresh(&mut state);
                    break;
                }
            }
        }
        self.0.notify();
        Ok(())
    }

    /// Stops the download (its part is kept) and lets the holder go: the model leaves memory
    /// once no answer runs. The last download failure is kept; `start` starts again.
    pub fn stop(&self) {
        let holder = {
            let _life = lock(&self.0.life);
            let mut state = lock(&self.0.state);
            state.downloads.cancel();
            state.holder.take()
        };
        drop(holder);
        self.0.notify();
    }

    /// Chooses the model and how long it stays in memory after an answer.
    pub fn configure(&self, kind: ModelKind, keep: Keep) {
        let mut seen = {
            let mut state = lock(&self.0.state);
            state.chosen = kind;
            state.keep = keep;
            state.choice += 1;
            (state.choice, kind, keep, state.holder.clone())
        };
        // Two at once may reach the holder in either order: whoever gave an older choice gives
        // the latest one after it.
        while let (choice, kind, keep, Some(holder)) = seen {
            holder.configure(kind, self.0.path(kind), keep);
            let state = lock(&self.0.state);
            if state.choice == choice {
                break;
            }
            seen = (state.choice, state.chosen, state.keep, state.holder.clone());
        }
        self.0.notify();
    }

    pub fn status(&self) -> TextModels {
        let (chosen, models, holder) = {
            let state = lock(&self.0.state);
            let models = TEXT_MODELS
                .iter()
                .zip(state.present)
                .map(|(model, present)| TextModelState {
                    kind: model.kind,
                    state: state.downloads.state(model.file.id, present),
                })
                .collect();
            (state.chosen, models, state.holder.clone())
        };
        TextModels {
            chosen,
            advised: self.0.memory.map(catalog::advised),
            memory: self.0.memory,
            models,
            loaded: holder.and_then(|holder| holder.state().loaded),
        }
    }

    /// Calls `call` after each change of `status` until the `Subscription` is dropped. It runs
    /// on the thread that made the change (a download's, an answer's, the holder's unloading
    /// thread, a caller's), may still run once after the `Subscription` was dropped on another
    /// thread, must be quick, and must not call `start`, `stop`, `configure` or `delete`.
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
            if state.holder.is_none() {
                return Err(Refused::Stopped);
            }
            self.0.start_download(&mut state, kind);
            self.0.refresh(&mut state);
        }
        self.0.notify();
        Ok(())
    }

    /// Stops the download; the part kept on disk lets the next one resume.
    pub fn cancel(&self) {
        {
            let mut state = lock(&self.0.state);
            state.downloads.cancel();
            self.0.refresh(&mut state);
        }
        self.0.notify();
    }

    /// Deletes the file of `kind`, the chosen one too, after taking it out of memory (waits for
    /// an answer that runs); `false` when it was not there. Refused while it downloads.
    pub fn delete(&self, kind: ModelKind) -> Result<bool, Refused> {
        let holder = lock(&self.0.state).holder.clone().ok_or(Refused::Stopped)?;
        let model = catalog::text_model(kind).file;
        let mut result = Err(Refused::Stopped);
        holder.without(&self.0.path(kind), &mut || {
            // Under the state lock, so no download of it starts between the look and the removal.
            let mut state = lock(&self.0.state);
            result = if state.holder.is_none() {
                Err(Refused::Stopped)
            } else if state.downloads.running() == Some(model.id) {
                Err(Refused::Downloading)
            } else {
                set::remove(&self.0.dir, &[model.fetch_file()])
                    .map_err(|error| Refused::Failed(error.to_string()))
            };
            self.0.refresh(&mut state);
        });
        self.0.notify();
        result
    }

    /// The answer of the chosen model to `user` under the instruction `system`, each piece to
    /// `on_piece` as it grows; waits for an answer that runs. `RewriteError::NoModel` while
    /// stopped, `RewriteError::Cancelled` soon after `cancel` is set, also while it waits.
    pub fn run(
        &self,
        system: &str,
        user: &str,
        on_piece: &mut dyn FnMut(&str),
        cancel: &AtomicBool,
    ) -> Result<String, RewriteError> {
        let holder = lock(&self.0.state)
            .holder
            .clone()
            .ok_or(RewriteError::NoModel)?;
        holder
            .run(system, user, on_piece, cancel)
            .map_err(rewrite_error)
    }
}

impl Shared {
    fn path(&self, kind: ModelKind) -> PathBuf {
        self.dir.join(catalog::text_model(kind).file.file)
    }

    fn refresh(&self, state: &mut State) {
        for (present, model) in state.present.iter_mut().zip(&TEXT_MODELS) {
            *present = set::present(&self.dir, &[model.file.fetch_file()]);
        }
    }

    fn start_download(self: &Arc<Self>, state: &mut State, kind: ModelKind) {
        let model = catalog::text_model(kind).file;
        let files = vec![model.fetch_file()];
        if set::present(&self.dir, &files) {
            return;
        }
        let me = Arc::downgrade(self);
        state.downloads.start(
            model.id,
            files,
            self.dir.clone(),
            self.fetch.clone(),
            move |report| {
                if let Some(shared) = me.upgrade() {
                    shared.reported(report);
                }
            },
        );
    }

    /// A report of the download's thread.
    fn reported(self: &Arc<Self>, report: Report) {
        {
            let mut state = lock(&self.state);
            match report {
                Report::Progress { done, total } => state.downloads.progress(done, total),
                Report::Finished(result) => {
                    let again = state.downloads.finished(result);
                    self.refresh(&mut state);
                    if let Some(kind) = again.and_then(ModelKind::from_id)
                        && state.holder.is_some()
                    {
                        self.start_download(&mut state, kind);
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
