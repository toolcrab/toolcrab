//! Read aloud as a service, without UI. The app builds one [`ReadAloudService`], and each user of
//! it holds a clone. The Read aloud module starts and stops it. While it is stopped, a holder gets
//! no model ([`ReadAloudService::model`] is `None`), and [`ReadAloudService::read_text`] reads
//! nothing and returns `None`.
//!
//! The crate root is the voice model: the set of files this machine's tier gets, its download,
//! cancel and deletion ([`toolcrab_fetch::set`]), and the holder that keeps it in memory
//! ([`toolcrab_tts::SpeechHolder`], in the app's shared memory budget). Every slow step (a look at
//! the disk, the search for the helper, a download, a deletion, the drop of the holder) runs on
//! a thread of its own; the calls of the feature only read and change the cached state. Each
//! change is published as a [`Status`]. At quit, [`finish_stops`] waits for the holders a
//! stop drops.
//!
//! [`service`] is the shared service, [`system`] its real parts on this computer. [`read`] reads
//! text aloud with the model; [`languages`] has the languages read and their sample sentences;
//! [`samples`] decodes the voices' samples shipped in the app.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use toolcrab_core::duck::Ducking;
use toolcrab_core::fault::Fault;
use toolcrab_engine_kit::{Budget, Clock, Holder, Keep, NoRoom};
use toolcrab_fetch::set::{
    self, DownloadFailure, Downloads, FailureCause, Fetch, ModelState, Report,
};
use toolcrab_fetch::{DownloadError, File};
use toolcrab_platform::TextBlock;
use toolcrab_speech::arbiter::Arbiter;
use toolcrab_tts::models::ModelSet;
use toolcrab_tts::{Engine, Error, LoadOptions, Loads, ModelFiles, SpeechHolder};

mod languages;
mod read;
mod samples;
mod service;
mod system;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;

pub use languages::{LANGUAGES, code_of, language_of, sample};
#[cfg(any(test, feature = "test-support"))]
pub use read::prepared;
pub use read::{
    Chosen, Control, ControlError, Failure, Found, MAX_READ_CHARS, Moved, Outcome, PAUSE_LIMIT,
    ReadError, ReadPlace, Reading, Sampled, Sounds, Source, Sources, UnitText,
};
use read::{Job, silence};
pub use service::{AsSet, Hooks, ReadAloudService, StartModel, Stopped, Tell};
pub use system::{start_system, this_tier};

/// The name of the holder's unloading thread.
const THREAD: &str = "toolcrab-voice-model";

/// The refusal while the service has not looked for the helper and at the files yet.
pub const STARTING: &str = "Read aloud is starting; try again in a moment";
/// The refusal of a download while the files are being deleted.
pub const DELETING: &str = "the voice model is being deleted; try again in a moment";
/// The refusal of a deletion while the files download.
pub const DOWNLOADING: &str = "the voice model is downloading; cancel the download first";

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
    /// The engine or its holder did not start for another reason.
    EngineFailed(Fault),
    NoModel,
    /// Bytes of the whole set.
    Downloading {
        done: u64,
        total: u64,
    },
    DownloadFailed(DownloadFailure),
}

/// Why the last deletion failed: it stopped at a file it could not delete, and the files after
/// it stay. The error itself, with the file's path, is in the log only.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteFailure {
    /// What a window says.
    pub cause: FailureCause,
    /// The kind of the error, for the CLI and MCP.
    pub kind: ErrorKind,
}

/// What the page and `read_aloud.status` show, as the service last found it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub state: State,
    /// The set of files this machine's tier gets.
    pub set: &'static ModelSet,
    /// The download state of the set, for the model block; also while the helper is missing.
    pub model: ModelState,
    /// The last deletion failed, beside `state`: what it left is used as it is, a whole set too.
    /// Kept until the next download or deletion starts.
    pub delete_failure: Option<DeleteFailure>,
    /// A reading runs: from its command until its speech ends or it is stopped.
    pub reading: bool,
    /// The number of the reading that runs ([`Model::read`]'s); `None` while none runs.
    pub reading_number: Option<u64>,
    /// The reading that runs is paused.
    pub paused: bool,
    /// The sample the reading that runs plays, which shows no player; for the app's own
    /// surfaces only, never in an answer.
    pub sample: Option<Sampled>,
    /// The last reading found no room for the model in the memory budget; kept until the next
    /// reading is asked for.
    pub no_room: Option<NoRoom>,
}

/// The service's parts that differ in tests.
pub struct Deps<E> {
    /// The folder of the voice model's files.
    pub dir: PathBuf,
    pub set: &'static ModelSet,
    pub fetch: Arc<dyn Fetch>,
    /// Prepares the folders and finds the helper, giving the engine over it, or why not
    /// ([`Error::HelperMissing`] with the path where it is missing); looks at the disk, so it runs
    /// on the start thread.
    pub engine: Box<dyn FnOnce() -> Result<E, Error> + Send>,
    pub clock: Arc<dyn Clock>,
    /// The memory limit the app's models share; none: the model is counted nowhere.
    pub budget: Option<Arc<Budget>>,
    /// Sampling steps per unit: the machine's tier.
    pub steps: u32,
    /// The most characters a reading takes: [`MAX_READ_CHARS`].
    pub max_chars: usize,
    /// The app's one arbiter, which the speech takes the floor of.
    pub arbiter: Arbiter,
    pub sounds: Arc<dyn Sounds>,
    pub sources: Arc<dyn Sources>,
    /// How long a reading may stay paused in one stretch: [`PAUSE_LIMIT`].
    pub pause_limit: Duration,
    /// Told when the reading's place moves ([`Model::place`]).
    pub moved: Moved,
    /// Where each reading holds other apps lower while it sounds ([`Model::set_duck`]).
    pub ducking: Ducking,
}

/// Gets each new [`Status`], on the thread that made the change.
pub type Publish = Arc<dyn Fn(Status) + Send + Sync>;

/// What the feature asks of the running service.
pub trait Model: Send + Sync {
    fn status(&self) -> Status;
    /// How long the model stays in memory after a reading.
    fn set_keep(&self, keep: Keep);
    /// The level other apps play at while a reading sounds and is not paused
    /// ([`toolcrab_core::duck::DuckHold::set`]); `None`: they are not lowered. Reaches the
    /// reading that runs at once.
    fn set_duck(&self, level: Option<f32>);
    /// Downloads the set; nothing when it is there or coming. When the files were there at the
    /// last look, a look on a thread downloads them after all if one is gone. Refused while the
    /// service starts or deletes the files.
    fn download(&self) -> Result<(), String>;
    /// Stops the download; the part kept on disk lets the next one resume.
    fn cancel(&self);
    /// Takes the model out of memory and deletes its files, on a thread; refused while the
    /// service starts or the model downloads.
    fn delete(&self) -> Result<(), String>;
    /// Stops the reading, the download and a deletion that waits for the folder, and hands the
    /// holder to a thread that unloads and drops it (which stops the helper; [`finish_stops`] waits
    /// for it); it leaves the budget once no deletion holds it. Nothing is published after this.
    fn stop(&self);
    /// Starts a reading on a thread of its own, stopping the one before: a
    /// [`toolcrab_speech::cue::Cue::Accepted`] cue once there is text, then the speech. Its number
    /// for [`Self::outcome`], unique while the app runs, or why it cannot start now (with its cue).
    /// Never blocks. [`Source::Given`] is for [`Self::read_given`] only: through `read` it ends as
    /// nothing selected.
    fn read(&self, reading: Reading) -> Result<u64, ReadError>;
    /// [`Self::read`] of `text` and its `blocks` (as [`toolcrab_platform::SelectionRead::blocks`]),
    /// handed over in the app, with `reading`'s settings: read as a selection is (its blocks, its
    /// cut, its "nothing selected"); `reading.source` is taken as [`Source::Given`].
    fn read_given(
        &self,
        text: String,
        blocks: Vec<TextBlock>,
        reading: Reading,
    ) -> Result<u64, ReadError>;
    /// Where reading `id` is; `None` for a number not given yet, and for 0.
    fn outcome(&self, id: u64) -> Option<Outcome>;
    /// Stops the reading at once, a load or a speech under way too; nothing when none runs, and
    /// with `only` nothing unless reading `only` runs. The number of the reading stopped.
    fn stop_reading(&self, only: Option<u64>) -> Option<u64>;
    /// A read the app refused before asking for it, for `error`, as a refused [`Self::read`]: the
    /// reading that runs stops, then the user is told.
    fn refuse(&self, error: ReadError);
    /// Does `control` on the reading that runs; refused when none runs, and a speed change on a
    /// sample does nothing. The status shows the pause asked for at once; the sound follows
    /// shortly, and an output that cannot start again ends the reading as failed.
    fn control(&self, control: Control) -> Result<(), ControlError>;
    /// Where the reading that runs is, for the user's player only; `None` until its text is
    /// prepared and once it ended.
    fn place(&self) -> Option<ReadPlace>;
}

/// The running service of the voice model of engine `E`.
pub struct VoiceModel<E: Engine + 'static> {
    dir: PathBuf,
    set: &'static ModelSet,
    fetch: Arc<dyn Fetch>,
    publish: Publish,
    steps: u32,
    max_chars: usize,
    arbiter: Arbiter,
    sounds: Arc<dyn Sounds>,
    sources: Arc<dyn Sources>,
    clock: Arc<dyn Clock>,
    pause_limit: Duration,
    moved: Moved,
    ducking: Ducking,
    me: Weak<Self>,
    /// Set by [`Model::stop`] under `inner`; also the cancel of the claims the service waits for.
    stopped: AtomicBool,
    inner: Mutex<Inner<E>>,
}

struct Inner<E: Engine + 'static> {
    keep: Keep,
    /// [`Model::set_duck`]'s level, for each reading begun.
    duck: Option<f32>,
    /// `None` until the start thread looked; then the holder over the helper, or why there is
    /// none ([`Reason::HelperMissing`] or [`Reason::EngineFailed`]).
    helper: Option<Result<Arc<SpeechHolder<E>>, Reason>>,
    /// Every file of the set was on disk with its size at the last look.
    present: bool,
    downloads: Downloads,
    deleting: bool,
    delete_failure: Option<DeleteFailure>,
    /// The reading that runs.
    job: Option<Arc<Job>>,
    /// The number of the last reading begun, 0 before the first; unique in the process.
    jobs: u64,
    /// Where reading `jobs` is.
    outcome: Outcome,
    no_room: Option<NoRoom>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// The folders whose files a look, a download or a deletion reads or changes now, of every
/// service. A service started again after a stop can meet the download thread of the stopped
/// one, which ends only at its next read (a stalled network takes up to a minute), or its
/// deletion: the new one waits for it.
static BUSY: Mutex<Busy> = Mutex::new(Busy {
    claimed: Vec::new(),
    waiting: Vec::new(),
});
static FREED: Condvar = Condvar::new();

struct Busy {
    claimed: Vec<PathBuf>,
    /// A folder once for each claim that waits for it, so the tests see a wait begin.
    waiting: Vec<PathBuf>,
}

/// A folder claimed in [`BUSY`], given back when dropped.
struct Claim(PathBuf);

impl Claim {
    /// Waits until no one else claims `dir`; `None` once `cancel` is set, before or while it
    /// waits.
    fn take(dir: &Path, cancel: &AtomicBool) -> Option<Self> {
        let mut busy = lock(&BUSY);
        let mut waits = false;
        let free = loop {
            if cancel.load(Ordering::Relaxed) {
                break false;
            }
            if !busy.claimed.iter().any(|claimed| claimed == dir) {
                break true;
            }
            if !waits {
                busy.waiting.push(dir.to_path_buf());
                waits = true;
            }
            busy = FREED
                .wait_timeout(busy, Duration::from_millis(50))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        };
        if waits && let Some(at) = busy.waiting.iter().position(|waiting| waiting == dir) {
            busy.waiting.remove(at);
        }
        if !free {
            return None;
        }
        busy.claimed.push(dir.to_path_buf());
        Some(Self(dir.to_path_buf()))
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        lock(&BUSY).claimed.retain(|claimed| *claimed != self.0);
        FREED.notify_all();
    }
}

/// The claims that wait for `dir` now.
#[cfg(test)]
pub(crate) fn waiting_for(dir: &Path) -> usize {
    lock(&BUSY)
        .waiting
        .iter()
        .filter(|waiting| *waiting == dir)
        .count()
}

/// The holders [`Model::stop`] handed to their drop threads, not dropped yet, of every service.
static DROPPING: Mutex<usize> = Mutex::new(0);
static DROPPED: Condvar = Condvar::new();

/// A holder counted in [`DROPPING`] until this is dropped, an unwind too.
struct Dropping;

impl Dropping {
    fn count() -> Self {
        *lock(&DROPPING) += 1;
        Self
    }
}

impl Drop for Dropping {
    fn drop(&mut self) {
        *lock(&DROPPING) -= 1;
        DROPPED.notify_all();
    }
}

/// At quit, after the service stopped: waits up to `within` until the holders its stops handed
/// to threads are unloaded and dropped, so their helper processes end before the app does;
/// false when one is not yet.
pub fn finish_stops(within: Duration) -> bool {
    let deadline = Instant::now().checked_add(within);
    let mut dropping = lock(&DROPPING);
    while *dropping > 0 {
        let left = deadline.map_or(Duration::MAX, |at| {
            at.saturating_duration_since(Instant::now())
        });
        if left.is_zero() {
            return false;
        }
        dropping = DROPPED
            .wait_timeout(dropping, left)
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
    true
}

/// A [`Fetch`] that claims the folder for each file, so a `.part` never has two writers.
struct OneWriter(Arc<dyn Fetch>);

impl Fetch for OneWriter {
    fn fetch(
        &self,
        file: &File,
        dir: &Path,
        cancel: &AtomicBool,
        progress: &dyn Fn(u64, u64),
    ) -> Result<PathBuf, DownloadError> {
        let Some(_claim) = Claim::take(dir, cancel) else {
            return Err(DownloadError::Cancelled);
        };
        self.0.fetch(file, dir, cancel, progress)
    }
}

/// The reason an engine that did not start gives, logged.
fn engine_failed(error: Error) -> Reason {
    match error {
        Error::HelperMissing(path) => {
            log::warn!("read aloud: no speech helper at {}", path.display());
            Reason::HelperMissing(path)
        }
        other => {
            log::error!("read aloud: the speech engine did not start: {other}");
            Reason::EngineFailed(Fault::other(other.to_string()))
        }
    }
}

/// Starts the service: publishes [`Reason::Starting`] at once, then looks for the helper and the
/// files on a thread of its own.
///
/// Decision record: `docs/adr/0105-voice-model-files.md`.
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
        steps,
        max_chars,
        arbiter,
        sounds,
        sources,
        pause_limit,
        moved,
        ducking,
    } = deps;
    let model = Arc::new_cyclic(|me| VoiceModel {
        dir,
        set,
        fetch: Arc::new(OneWriter(fetch)),
        publish,
        steps,
        max_chars,
        arbiter,
        sounds,
        sources,
        clock: clock.clone(),
        pause_limit,
        moved,
        ducking,
        me: me.clone(),
        stopped: AtomicBool::new(false),
        inner: Mutex::new(Inner {
            keep,
            duck: None,
            helper: None,
            present: false,
            downloads: Downloads::default(),
            deleting: false,
            delete_failure: None,
            job: None,
            jobs: 0,
            outcome: Outcome::Stopped,
            no_room: None,
        }),
    });
    model.changed(&lock(&model.inner));
    let me = Arc::downgrade(&model);
    std::thread::Builder::new()
        .name("toolcrab-read-aloud-start".into())
        .spawn(move || {
            let Some(model) = me.upgrade() else { return };
            let found = engine().map_err(engine_failed).and_then(|engine| {
                let loads = Loads(engine);
                let holder = match &budget {
                    Some(budget) => {
                        Holder::start_sharing(loads, clock, THREAD, budget, Error::NoRoom)
                    }
                    None => Holder::start(loads, clock, THREAD),
                };
                holder.map_err(|error| {
                    let why = format!("the voice model's holder did not start: {error}");
                    log::error!("read aloud: {why}");
                    Reason::EngineFailed(Fault::other(why))
                })
            });
            let Some(claim) = Claim::take(&model.dir, &model.stopped) else {
                return;
            };
            let present = model.on_disk();
            drop(claim);
            {
                let mut inner = lock(&model.inner);
                if model.is_stopped() {
                    return;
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
    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }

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
            (Some(Err(reason)), _) => State::Unready(reason.clone()),
            (Some(Ok(_)), ModelState::Downloading { done, total }) => {
                State::Unready(Reason::Downloading {
                    done: *done,
                    total: *total,
                })
            }
            (Some(Ok(_)), ModelState::Ready) => State::Ready,
            (Some(Ok(_)), ModelState::Missing) => State::Unready(Reason::NoModel),
            (Some(Ok(_)), ModelState::Failed(why)) => {
                State::Unready(Reason::DownloadFailed(why.clone()))
            }
        };
        Status {
            state,
            set: self.set,
            model,
            delete_failure: inner.delete_failure.clone(),
            reading: inner.job.is_some(),
            reading_number: inner.job.as_ref().map(|job| job.id),
            paused: inner.job.as_ref().is_some_and(|job| job.paused()),
            sample: inner.job.as_ref().and_then(|job| job.sample),
            no_room: inner.no_room,
        }
    }

    /// Publishes the status of `inner`, unless the service stopped.
    fn changed(&self, inner: &Inner<E>) {
        if !self.is_stopped() {
            (self.publish)(self.status_of(inner));
        }
    }

    /// Gives the holder the files and the keep while the files are there. Called without the
    /// lock: the holder may unload, which may call back.
    fn configure(&self) {
        let (holder, keep) = {
            let inner = lock(&self.inner);
            match &inner.helper {
                Some(Ok(holder)) if inner.present && !self.is_stopped() => {
                    (holder.clone(), inner.keep)
                }
                _ => return,
            }
        };
        holder.configure(self.model_files(), keep);
    }

    /// The holder, for the tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn holder(&self) -> Option<Arc<SpeechHolder<E>>> {
        lock(&self.inner).helper.clone()?.ok()
    }

    fn start_download(&self, inner: &mut Inner<E>) {
        inner.downloads.clear_failure();
        inner.delete_failure = None;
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
                    if again.is_some() && !present && !self.is_stopped() {
                        self.start_download(&mut inner);
                    }
                    self.changed(&inner);
                }
                self.configure();
            }
        }
    }

    /// Downloads the set after all when a look at the disk finds a file gone since the last
    /// look (deleted by hand); on a thread of its own. Publishes once it has looked.
    ///
    /// Decision record: `docs/adr/0105-voice-model-files.md`.
    fn look_again(&self) {
        let Some(me) = self.me.upgrade() else { return };
        let spawned = std::thread::Builder::new()
            .name("toolcrab-voice-model-look".into())
            .spawn(move || {
                let present = me.on_disk();
                let mut inner = lock(&me.inner);
                if !present && inner.present && !inner.deleting && inner.helper.is_some() {
                    log::info!("read aloud: a voice model file is gone; downloading it again");
                    inner.present = false;
                    me.start_download(&mut inner);
                }
                me.changed(&inner);
            });
        if let Err(error) = spawned {
            log::warn!("read aloud: cannot look at the voice model's files: {error}");
        }
    }

    /// Takes the model out of memory, then deletes the files; on the deletion's thread. A stop
    /// before it has the folder ends it: the next service may look at the files meanwhile.
    fn deleted(&self, holder: Option<Arc<SpeechHolder<E>>>) {
        let Some(_claim) = Claim::take(&self.dir, &self.stopped) else {
            log::info!("read aloud: the service stopped before the voice model was deleted");
            return;
        };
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
        let failure = match result {
            Ok(removed) => {
                log::info!("read aloud: voice model deleted ({removed})");
                None
            }
            Err(error) => {
                log::warn!("read aloud: the voice model was not deleted: {error}");
                Some(DeleteFailure {
                    cause: FailureCause::of_disk(&error),
                    kind: error.kind(),
                })
            }
        };
        let present = self.on_disk();
        let mut inner = lock(&self.inner);
        inner.deleting = false;
        inner.present = present;
        inner.delete_failure = failure;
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

    fn set_duck(&self, level: Option<f32>) {
        let mut inner = lock(&self.inner);
        inner.duck = level;
        if let Some(job) = &inner.job {
            job.set_duck(level);
        }
    }

    fn download(&self) -> Result<(), String> {
        let mut inner = lock(&self.inner);
        if inner.deleting {
            return Err(DELETING.into());
        }
        if inner.helper.is_none() {
            return Err(STARTING.into());
        }
        if inner.present {
            drop(inner);
            self.look_again();
            return Ok(());
        }
        self.start_download(&mut inner);
        self.changed(&inner);
        Ok(())
    }

    fn cancel(&self) {
        let mut inner = lock(&self.inner);
        inner.downloads.cancel();
        self.changed(&inner);
    }

    /// Decision record: `docs/adr/0105-voice-model-files.md`.
    fn delete(&self) -> Result<(), String> {
        let mut inner = lock(&self.inner);
        if inner.helper.is_none() {
            return Err(STARTING.into());
        }
        if inner.downloads.running().is_some() {
            return Err(DOWNLOADING.into());
        }
        if inner.deleting {
            return Ok(());
        }
        let Some(me) = self.me.upgrade() else {
            return Ok(());
        };
        let holder = inner.helper.clone().and_then(Result::ok);
        let spawned = std::thread::Builder::new()
            .name("toolcrab-voice-model-delete".into())
            .spawn(move || me.deleted(holder));
        match spawned {
            Ok(_) => {
                inner.deleting = true;
                inner.downloads.clear_failure();
                inner.delete_failure = None;
                let reading = Self::halt_reading(&mut inner);
                self.changed(&inner);
                drop(inner);
                silence(reading);
                Ok(())
            }
            Err(error) => Err(format!("cannot start the deletion: {error}")),
        }
    }

    /// Decision record: `docs/adr/0105-voice-model-files.md`.
    fn stop(&self) {
        let (helper, reading) = {
            let mut inner = lock(&self.inner);
            self.stopped.store(true, Ordering::Relaxed);
            inner.downloads.cancel();
            (inner.helper.take(), Self::halt_reading(&mut inner))
        };
        silence(reading);
        if let Some(Ok(holder)) = helper {
            let counted = Dropping::count();
            let dropped = std::thread::Builder::new()
                .name("toolcrab-voice-model-drop".into())
                .spawn(move || {
                    let _counted = counted;
                    holder.without(|_| true, &mut || {});
                    drop(holder);
                });
            if let Err(error) = dropped {
                log::warn!("read aloud: the voice model's holder dropped in place: {error}");
            }
        }
    }

    fn read(&self, reading: Reading) -> Result<u64, ReadError> {
        self.begin(reading, None)
    }

    fn read_given(
        &self,
        text: String,
        blocks: Vec<TextBlock>,
        reading: Reading,
    ) -> Result<u64, ReadError> {
        let reading = Reading {
            source: Source::Given,
            ..reading
        };
        self.begin(reading, Some((text, blocks)))
    }

    fn outcome(&self, id: u64) -> Option<Outcome> {
        self.outcome_of(id)
    }

    fn stop_reading(&self, only: Option<u64>) -> Option<u64> {
        self.end_reading(only)
    }

    fn refuse(&self, error: ReadError) {
        self.end_reading(None);
        self.tell(&error);
    }

    fn control(&self, control: Control) -> Result<(), ControlError> {
        self.control_reading(control)
    }

    fn place(&self) -> Option<ReadPlace> {
        self.place_of_reading()
    }
}

#[cfg(test)]
mod tests;
