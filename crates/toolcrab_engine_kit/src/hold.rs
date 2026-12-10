//! A loaded model in memory: loaded by the first use, one use at a time, unloaded once it has
//! been idle for its [`Keep`]. The idle time runs on a [`Clock`]; a thread of the holder unloads.

use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, TryLockError, Weak};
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

    /// The error of a use whose cancel flag is set when its turn comes or during its load; the
    /// work does not run, and a model just loaded stays as its `Keep` says.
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
    /// The uses that run or wait for their turn; `held.busy` while above 0.
    uses: usize,
    /// Counts the releases of `Holder::turn`, so the unloading thread that could not take it
    /// waits for the next one.
    released: u64,
    held: Held<K>,
    stopped: bool,
}

/// What the holder and its unloading thread share.
struct Shared<K> {
    inner: Mutex<Inner<K>>,
    wake: Condvar,
}

type OnChange = Arc<dyn Fn() + Send + Sync>;

/// What `Holder::turn` guards: the model in memory and its key.
type Slot<L> = Option<(<L as Load>::Key, <L as Load>::Loaded)>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Owns the loaded model of `L` (see the module doc).
pub struct Holder<L: Load> {
    loader: L,
    clock: Arc<dyn Clock>,
    /// Taken for each use, load and unload, so they happen one at a time.
    turn: Mutex<Slot<L>>,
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
                uses: 0,
                released: 0,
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

    /// The loader the holder was started with.
    pub fn loader(&self) -> &L {
        &self.loader
    }

    /// Runs `work` on the chosen model, loading it first when it is not in memory; waits for a
    /// use that runs. The load's error, `Load::no_choice` or `Load::cancelled` comes back
    /// without `work`. The idle time counts from the end of the last use, a failed one too. At
    /// its end the model is unloaded when it is no longer the chosen one or keep is
    /// `Keep::AtOnce`. A panic in `load` or `work` goes on to the caller and drops the model, as
    /// an engine in an unknown state; the holder works on.
    pub fn run<R>(
        &self,
        cancel: &AtomicBool,
        work: impl FnOnce(&L::Loaded) -> Result<R, L::Error>,
    ) -> Result<R, L::Error> {
        self.set_uses(|uses| uses + 1);
        let _counted = Counted(self);
        let mut turn = self.take_turn(true);
        let result = self.use_loaded(&mut turn, cancel, work);
        lock(&self.shared.inner).used_at = self.clock.now_ms();
        result
    }

    /// What is in memory now, and whether a use runs or waits.
    pub fn state(&self) -> Held<L::Key> {
        lock(&self.shared.inner).held.clone()
    }

    /// The model the next use loads, and how long it stays. A model in memory that is no
    /// longer the chosen one, or any with `Keep::AtOnce` and no use waiting, is unloaded now
    /// when the turn is free, else when its holder (a use, a removal, an unload) gives it back.
    pub fn configure(&self, key: L::Key, keep: Keep) {
        {
            let mut inner = lock(&self.shared.inner);
            inner.chosen = Some(key);
            inner.keep = keep;
            self.shared.wake.notify_all();
        }
        drop(self.try_take_turn());
    }

    /// Runs `then` with no model whose key `is` true in memory and no use running (waits for
    /// one that runs): for the removal of its files. A panic in `then` goes on to the caller.
    pub fn without(&self, is: impl Fn(&L::Key) -> bool, then: &mut dyn FnMut()) {
        let mut turn = self.take_turn(false);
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
        self.try_expire();
    }

    /// `expire`; false when `turn` was taken, so nothing was looked at.
    fn try_expire(&self) -> bool {
        let Some(mut turn) = self.try_take_turn() else {
            return false;
        };
        let due = {
            let inner = lock(&self.shared.inner);
            deadline(&inner).is_some_and(|at| self.clock.now_ms() >= at)
        };
        if due {
            self.unload(&mut turn);
        }
        true
    }

    /// Waits for `turn`; one a panic left poisoned is taken as it is.
    fn take_turn(&self, of_use: bool) -> Turn<'_, L> {
        Turn {
            holder: self,
            guard: Some(lock(&self.turn)),
            of_use,
        }
    }

    /// `turn` when it is free now.
    fn try_take_turn(&self) -> Option<Turn<'_, L>> {
        let guard = match self.turn.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        Some(Turn {
            holder: self,
            guard: Some(guard),
            of_use: false,
        })
    }

    /// Unloads a model that is no longer the chosen one, or one with `Keep::AtOnce` after a use
    /// (`of_use`) or with no use waiting; then gives `turn` back and wakes the unloading thread
    /// that may wait for it.
    fn give_back(&self, mut turn: MutexGuard<'_, Slot<L>>, of_use: bool) {
        loop {
            let mut inner = lock(&self.shared.inner);
            let unload = turn.as_ref().is_some_and(|(held, _)| {
                inner.chosen.as_ref() != Some(held)
                    || inner.keep == Keep::AtOnce && (of_use || inner.uses == 0)
            });
            if !unload {
                // Given back under `inner`: a `configure` that found the turn taken is seen above.
                drop(turn);
                inner.released = inner.released.wrapping_add(1);
                self.shared.wake.notify_all();
                return;
            }
            drop(inner);
            self.unload(&mut turn);
        }
    }

    fn set_uses(&self, change: impl FnOnce(usize) -> usize) {
        self.set_held(|inner| {
            inner.uses = change(inner.uses);
            inner.held.busy = inner.uses > 0;
        });
    }

    fn use_loaded<R>(
        &self,
        turn: &mut Slot<L>,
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
            self.set_held(|inner| inner.held.loaded = Some(key));
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(self.loader.cancelled());
        }
        let (_, loaded) = turn.as_ref().expect("loaded above");
        let result = work(loaded);
        if !self.loader.alive(loaded) {
            self.unload(turn);
        }
        result
    }

    fn unload(&self, turn: &mut Slot<L>) {
        if turn.take().is_some() {
            self.set_held(|inner| inner.held.loaded = None);
        }
    }

    fn set_held(&self, change: impl FnOnce(&mut Inner<L::Key>)) {
        let changed = {
            let mut inner = lock(&self.shared.inner);
            let before = inner.held.clone();
            change(&mut inner);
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

/// `Holder::turn` taken; given back through `Holder::give_back` when dropped.
struct Turn<'a, L: Load> {
    holder: &'a Holder<L>,
    guard: Option<MutexGuard<'a, Slot<L>>>,
    /// The turn of a use: a panic during it drops the model.
    of_use: bool,
}

impl<L: Load> Deref for Turn<'_, L> {
    type Target = Slot<L>;
    fn deref(&self) -> &Slot<L> {
        self.guard.as_ref().expect("held until dropped")
    }
}

impl<L: Load> DerefMut for Turn<'_, L> {
    fn deref_mut(&mut self) -> &mut Slot<L> {
        self.guard.as_mut().expect("held until dropped")
    }
}

impl<L: Load> Drop for Turn<'_, L> {
    fn drop(&mut self) {
        let Some(mut guard) = self.guard.take() else {
            return;
        };
        if self.of_use && thread::panicking() {
            self.holder.unload(&mut guard);
        }
        self.holder.give_back(guard, self.of_use);
    }
}

/// A use counted in `Inner::uses` until dropped, an unwind too.
struct Counted<'a, L: Load>(&'a Holder<L>);

impl<L: Load> Drop for Counted<'_, L> {
    fn drop(&mut self) {
        self.0.set_uses(|uses| uses - 1);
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
            let released = inner.released;
            drop(inner);
            let Some(holder) = holder.upgrade() else {
                return;
            };
            let looked = holder.try_expire();
            drop(holder);
            inner = lock(&shared.inner);
            if !looked && inner.released == released && !inner.stopped {
                inner = shared
                    .wake
                    .wait_timeout(inner, MAX_WAIT)
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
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
