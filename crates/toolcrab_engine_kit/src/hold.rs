//! A loaded model in memory: loaded by the first use, one use at a time, unloaded once it has
//! been idle for its [`Keep`]. The idle time runs on a [`Clock`]; a thread of the holder unloads.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::thread;
use std::time::Duration;

/// The longest the unloading thread waits without looking at the clock: a wall clock that
/// steps is seen within this.
const MAX_WAIT: Duration = Duration::from_secs(60);

/// How long a model stays in memory after a use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Keep {
    /// Unloaded after each use.
    AtOnce,
    /// Unloaded once `IDLE_MS` passed without a use.
    #[default]
    FiveMinutes,
    /// Kept while the app runs.
    WhileRunning,
}

/// The idle time of `Keep::FiveMinutes`.
pub const IDLE_MS: u64 = 5 * 60 * 1000;

impl Keep {
    pub const ALL: [Keep; 3] = [Self::AtOnce, Self::FiveMinutes, Self::WhileRunning];

    /// The word of the setting that stores it.
    pub fn as_config(self) -> &'static str {
        match self {
            Self::AtOnce => "at_once",
            Self::FiveMinutes => "five_minutes",
            Self::WhileRunning => "while_running",
        }
    }

    pub fn from_config(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|keep| keep.as_config() == word)
    }

    /// The idle time after which the model is unloaded; `None` for never.
    pub fn idle_ms(self) -> Option<u64> {
        match self {
            Self::AtOnce => Some(0),
            Self::FiveMinutes => Some(IDLE_MS),
            Self::WhileRunning => None,
        }
    }
}

/// The time the idle time runs on, behind a trait so tests move it by hand.
pub trait Clock: Send + Sync {
    /// Milliseconds of wall time.
    fn now_ms(&self) -> u64;
    /// Calls `wake` each time the time moves other than by passing (a test clock), so the
    /// unloading thread looks at it again. The real clock never calls it.
    fn on_jump(&self, wake: Box<dyn Fn() + Send + Sync>) {
        drop(wake);
    }
}

/// How a holder loads its model.
pub trait Load: Send + Sync + 'static {
    /// What is loaded, such as the model's files; a use with another key chosen unloads the
    /// model in memory first.
    type Key: Clone + PartialEq + Send + 'static;
    /// A loaded model; dropping it unloads it.
    type Loaded: Send + 'static;
    type Error;

    fn load(&self, key: &Self::Key) -> Result<Self::Loaded, Self::Error>;

    /// False once `loaded` is gone by itself (a helper process that died): the holder drops it
    /// after the use, or before one, and the next use loads again.
    fn alive(&self, loaded: &Self::Loaded) -> bool {
        let _ = loaded;
        true
    }

    /// The error of a use while no key is chosen.
    fn no_choice(&self) -> Self::Error;

    /// The error of a use whose cancel flag is set when its turn comes, before any load.
    fn cancelled(&self) -> Self::Error;
}

/// What a holder has in memory now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held<K> {
    /// The key of the model in memory.
    pub loaded: Option<K>,
    /// A use, or the load before it, runs or waits.
    pub busy: bool,
}

impl<K> Default for Held<K> {
    fn default() -> Self {
        Self {
            loaded: None,
            busy: false,
        }
    }
}

struct Inner<K> {
    chosen: Option<K>,
    keep: Keep,
    /// `Clock::now_ms` at the end of the last use.
    used_at: u64,
    held: Held<K>,
    stopped: bool,
}

/// What the holder and its unloading thread share.
struct Shared<K> {
    inner: Mutex<Inner<K>>,
    wake: Condvar,
}

type OnChange = Arc<dyn Fn() + Send + Sync>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Owns the loaded model of `L` (see the module doc).
pub struct Holder<L: Load> {
    loader: L,
    clock: Arc<dyn Clock>,
    /// Taken for each use, load and unload, so they happen one at a time.
    turn: Mutex<Option<(L::Key, L::Loaded)>>,
    shared: Arc<Shared<L::Key>>,
    on_change: Mutex<Option<OnChange>>,
}

impl<L: Load> Holder<L> {
    /// A holder with nothing loaded or chosen, and its unloading thread `thread_name`, which
    /// ends with the holder.
    pub fn start(
        loader: L,
        clock: Arc<dyn Clock>,
        thread_name: &str,
    ) -> std::io::Result<Arc<Self>> {
        let shared = Arc::new(Shared {
            inner: Mutex::new(Inner {
                chosen: None,
                keep: Keep::default(),
                used_at: 0,
                held: Held::default(),
                stopped: false,
            }),
            wake: Condvar::new(),
        });
        let holder = Arc::new(Self {
            loader,
            clock: clock.clone(),
            turn: Mutex::new(None),
            shared: shared.clone(),
            on_change: Mutex::new(None),
        });
        let woken = Arc::downgrade(&shared);
        clock.on_jump(Box::new(move || {
            if let Some(shared) = woken.upgrade() {
                let _guard = lock(&shared.inner);
                shared.wake.notify_all();
            }
        }));
        let weak = Arc::downgrade(&holder);
        thread::Builder::new()
            .name(thread_name.into())
            .spawn(move || unloading(&shared, &weak, &*clock))?;
        Ok(holder)
    }

    pub fn loader(&self) -> &L {
        &self.loader
    }

    /// Runs `work` on the chosen model, loading it first when it is not in memory; waits for a
    /// use that runs. The load's error, `Load::no_choice` or `Load::cancelled` comes back
    /// without `work`. The idle time counts from the end of the last use, a failed one too.
    pub fn run<R>(
        &self,
        cancel: &AtomicBool,
        work: impl FnOnce(&L::Loaded) -> Result<R, L::Error>,
    ) -> Result<R, L::Error> {
        self.set_held(|held| held.busy = true);
        let mut turn = lock(&self.turn);
        let result = self.use_loaded(&mut turn, cancel, work);
        let at_once = {
            let mut inner = lock(&self.shared.inner);
            inner.used_at = self.clock.now_ms();
            inner.keep == Keep::AtOnce
        };
        if at_once {
            self.unload(&mut turn);
        }
        drop(turn);
        self.set_held(|held| held.busy = false);
        result
    }

    pub fn state(&self) -> Held<L::Key> {
        lock(&self.shared.inner).held.clone()
    }

    /// The model the next use loads, and how long it stays. A model in memory that is no
    /// longer the chosen one is unloaded once no use runs.
    pub fn configure(&self, key: L::Key, keep: Keep) {
        {
            let mut inner = lock(&self.shared.inner);
            inner.chosen = Some(key.clone());
            inner.keep = keep;
            self.shared.wake.notify_all();
        }
        let Ok(mut turn) = self.turn.try_lock() else {
            return;
        };
        let other = turn.as_ref().is_some_and(|(held, _)| *held != key);
        if other || keep == Keep::AtOnce {
            self.unload(&mut turn);
        }
    }

    /// Runs `then` with no model whose key `is` true in memory and no use running (waits for
    /// one that runs): for the removal of its files.
    pub fn without(&self, is: impl Fn(&L::Key) -> bool, then: &mut dyn FnMut()) {
        let mut turn = lock(&self.turn);
        if turn.as_ref().is_some_and(|(held, _)| is(held)) {
            self.unload(&mut turn);
        }
        then();
    }

    /// Called after each change of `state`, from the thread that made it.
    pub fn on_change(&self, call: Box<dyn Fn() + Send + Sync>) {
        *lock(&self.on_change) = Some(Arc::from(call));
    }

    /// Unloads the model when its idle time is over and no use runs.
    pub fn expire(&self) {
        let Ok(mut turn) = self.turn.try_lock() else {
            return;
        };
        let due = {
            let inner = lock(&self.shared.inner);
            deadline(&inner).is_some_and(|at| self.clock.now_ms() >= at)
        };
        if due {
            self.unload(&mut turn);
        }
    }

    fn use_loaded<R>(
        &self,
        turn: &mut Option<(L::Key, L::Loaded)>,
        cancel: &AtomicBool,
        work: impl FnOnce(&L::Loaded) -> Result<R, L::Error>,
    ) -> Result<R, L::Error> {
        if cancel.load(Ordering::Relaxed) {
            return Err(self.loader.cancelled());
        }
        let key = lock(&self.shared.inner)
            .chosen
            .clone()
            .ok_or_else(|| self.loader.no_choice())?;
        if turn
            .as_ref()
            .is_some_and(|(held, loaded)| *held != key || !self.loader.alive(loaded))
        {
            self.unload(turn);
        }
        if turn.is_none() {
            let loaded = self.loader.load(&key)?;
            *turn = Some((key.clone(), loaded));
            self.set_held(|held| held.loaded = Some(key));
        }
        let (_, loaded) = turn.as_ref().expect("loaded above");
        let result = work(loaded);
        if !self.loader.alive(loaded) {
            self.unload(turn);
        }
        result
    }

    fn unload(&self, turn: &mut Option<(L::Key, L::Loaded)>) {
        if turn.take().is_some() {
            self.set_held(|held| held.loaded = None);
        }
    }

    fn set_held(&self, change: impl FnOnce(&mut Held<L::Key>)) {
        let changed = {
            let mut inner = lock(&self.shared.inner);
            let before = inner.held.clone();
            change(&mut inner.held);
            self.shared.wake.notify_all();
            inner.held != before
        };
        if changed {
            let call = lock(&self.on_change).clone();
            if let Some(call) = call {
                call();
            }
        }
    }
}

/// Unloads the model of `holder` when its idle time is over, until the holder is gone.
fn unloading<L: Load>(shared: &Shared<L::Key>, holder: &Weak<Holder<L>>, clock: &dyn Clock) {
    let mut inner = lock(&shared.inner);
    loop {
        if inner.stopped {
            return;
        }
        let wait = deadline(&inner)
            .map_or(MAX_WAIT, |at| {
                Duration::from_millis(at.saturating_sub(clock.now_ms()))
            })
            .min(MAX_WAIT);
        if !wait.is_zero() {
            inner = shared
                .wake
                .wait_timeout(inner, wait)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        if deadline(&inner).is_some_and(|at| clock.now_ms() >= at) {
            drop(inner);
            let Some(holder) = holder.upgrade() else {
                return;
            };
            holder.expire();
            drop(holder);
            inner = lock(&shared.inner);
        }
    }
}

/// When the model in memory is to be unloaded; `None` while none is, one is busy, or it is
/// kept.
fn deadline<K>(inner: &Inner<K>) -> Option<u64> {
    if inner.held.loaded.is_none() || inner.held.busy {
        return None;
    }
    Some(inner.used_at.saturating_add(inner.keep.idle_ms()?))
}

impl<L: Load> Drop for Holder<L> {
    fn drop(&mut self) {
        lock(&self.shared.inner).stopped = true;
        self.shared.wake.notify_all();
    }
}

#[cfg(test)]
mod tests;
