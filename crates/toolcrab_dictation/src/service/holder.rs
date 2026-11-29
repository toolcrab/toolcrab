//! The text model in memory: loaded by the first answer, one answer at a time, unloaded once it
//! has been idle for its `Keep`. The idle time runs on the service's `Clock`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread;
use std::time::Duration;

use toolcrab_llm::{Engine, Error, ModelKind, Options};

use super::text_model::Keep;
use super::{Clock, lock};

/// The longest the unloading thread waits without looking at the clock (`super::MAX_WAIT`).
const MAX_WAIT: Duration = Duration::from_secs(60);

/// What the holder has in memory now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Held {
    /// The model in memory.
    pub loaded: Option<ModelKind>,
    /// An answer, or the load before it, runs or waits.
    pub busy: bool,
}

/// The holder as the service and the text actions use it.
pub trait TextHolder: Send + Sync {
    /// The answer to `user` under the instruction `system` from the chosen model, loading it
    /// first when it is not in memory; waits for an answer that runs. Each piece of the answer
    /// goes to `on_token` as it grows. `Error::Cancelled` soon after `cancel` is set, also
    /// before the load.
    fn run(
        &self,
        system: &str,
        user: &str,
        on_token: &mut dyn FnMut(&str),
        cancel: &AtomicBool,
    ) -> Result<String, Error>;

    fn state(&self) -> Held;

    /// The model the next answer uses, at `path`, and how long it stays. A model in memory that
    /// is no longer the chosen one is unloaded once no answer runs.
    fn configure(&self, kind: ModelKind, path: PathBuf, keep: Keep);

    /// Runs `then` with the model of `path` out of memory and no answer running (waits for one
    /// that runs): for the removal of its file.
    fn without(&self, path: &Path, then: &mut dyn FnMut());

    /// Called after each change of `state`, from the thread that made it.
    fn on_change(&self, call: Box<dyn Fn() + Send + Sync>);
}

struct Loaded<L> {
    kind: ModelKind,
    path: PathBuf,
    model: L,
}

#[derive(Default)]
struct Inner {
    chosen: Option<(ModelKind, PathBuf)>,
    keep: Keep,
    /// `Clock::now_ms` at the end of the last answer.
    used_at: u64,
    held: Held,
    stopped: bool,
}

/// What the holder and its unloading thread share.
struct Shared {
    inner: Mutex<Inner>,
    wake: Condvar,
}

type OnChange = Arc<dyn Fn() + Send + Sync>;

/// Owns the loaded model of `E` (see the module doc).
pub struct Holder<E: Engine> {
    engine: E,
    clock: Arc<dyn Clock>,
    /// Taken for each answer, load and unload, so they happen one at a time.
    turn: Mutex<Option<Loaded<E::Loaded>>>,
    shared: Arc<Shared>,
    on_change: Mutex<Option<OnChange>>,
}

impl<E: Engine + 'static> Holder<E> {
    /// A holder with nothing loaded, and its unloading thread, which ends with the holder.
    pub fn start(engine: E, clock: Arc<dyn Clock>) -> std::io::Result<Arc<Self>> {
        let shared = Arc::new(Shared {
            inner: Mutex::default(),
            wake: Condvar::new(),
        });
        let holder = Arc::new(Self {
            engine,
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
            .name("toolcrab-text-model".into())
            .spawn(move || unloading(&shared, &weak, &*clock))?;
        Ok(holder)
    }
}

/// Unloads the model of `holder` when its idle time is over, until the holder is gone.
fn unloading<E: Engine + 'static>(shared: &Shared, holder: &Weak<Holder<E>>, clock: &dyn Clock) {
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
fn deadline(inner: &Inner) -> Option<u64> {
    if inner.held.loaded.is_none() || inner.held.busy {
        return None;
    }
    Some(inner.used_at.saturating_add(inner.keep.idle_ms()?))
}

impl<E: Engine> Holder<E> {
    #[cfg(test)]
    pub(crate) fn engine(&self) -> &E {
        &self.engine
    }

    fn set_held(&self, change: impl FnOnce(&mut Held)) {
        let changed = {
            let mut inner = lock(&self.shared.inner);
            let before = inner.held;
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

    /// Unloads the model when its idle time is over and no answer runs.
    pub fn expire(&self) {
        let Ok(mut turn) = self.turn.try_lock() else {
            return;
        };
        let due = {
            let inner = lock(&self.shared.inner);
            deadline(&inner).is_some_and(|at| self.clock.now_ms() >= at)
        };
        if due {
            *turn = None;
            self.set_held(|held| held.loaded = None);
        }
    }

    fn answer(
        &self,
        turn: &mut Option<Loaded<E::Loaded>>,
        system: &str,
        user: &str,
        on_token: &mut dyn FnMut(&str),
        cancel: &AtomicBool,
    ) -> Result<String, Error> {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        let (kind, path) = lock(&self.shared.inner)
            .chosen
            .clone()
            .ok_or_else(|| Error::Engine("no text model is chosen".into()))?;
        if turn
            .as_ref()
            .is_some_and(|held| held.kind != kind || held.path != path)
        {
            *turn = None;
            self.set_held(|held| held.loaded = None);
        }
        if turn.is_none() {
            if !path.is_file() {
                return Err(Error::ModelMissing(path));
            }
            let model = self.engine.load(&path, kind)?;
            *turn = Some(Loaded { kind, path, model });
            self.set_held(|held| held.loaded = Some(kind));
        }
        let held = turn.as_ref().expect("loaded above");
        self.engine.generate(
            &held.model,
            system,
            user,
            &Options::default(),
            on_token,
            cancel,
        )
    }
}

impl<E: Engine> TextHolder for Holder<E> {
    fn run(
        &self,
        system: &str,
        user: &str,
        on_token: &mut dyn FnMut(&str),
        cancel: &AtomicBool,
    ) -> Result<String, Error> {
        self.set_held(|held| held.busy = true);
        let mut turn = lock(&self.turn);
        let answer = self.answer(&mut turn, system, user, on_token, cancel);
        let at_once = {
            let mut inner = lock(&self.shared.inner);
            inner.used_at = self.clock.now_ms();
            inner.keep == Keep::AtOnce
        };
        if at_once && turn.is_some() {
            *turn = None;
            self.set_held(|held| held.loaded = None);
        }
        drop(turn);
        self.set_held(|held| held.busy = false);
        answer
    }

    fn state(&self) -> Held {
        lock(&self.shared.inner).held
    }

    fn configure(&self, kind: ModelKind, path: PathBuf, keep: Keep) {
        {
            let mut inner = lock(&self.shared.inner);
            inner.chosen = Some((kind, path.clone()));
            inner.keep = keep;
            self.shared.wake.notify_all();
        }
        let Ok(mut turn) = self.turn.try_lock() else {
            return;
        };
        let other = turn
            .as_ref()
            .is_some_and(|held| held.kind != kind || held.path != path);
        if other || (keep == Keep::AtOnce && turn.is_some()) {
            *turn = None;
            self.set_held(|held| held.loaded = None);
        }
    }

    fn without(&self, path: &Path, then: &mut dyn FnMut()) {
        let mut turn = lock(&self.turn);
        if turn.as_ref().is_some_and(|held| held.path == path) {
            *turn = None;
            self.set_held(|held| held.loaded = None);
        }
        then();
    }

    fn on_change(&self, call: Box<dyn Fn() + Send + Sync>) {
        *lock(&self.on_change) = Some(Arc::from(call));
    }
}

impl<E: Engine> Drop for Holder<E> {
    fn drop(&mut self) {
        lock(&self.shared.inner).stopped = true;
        self.shared.wake.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;
    use std::sync::mpsc;
    use toolcrab_llm::fake::{self, FakeEngine, Reply};

    const E4B: ModelKind = ModelKind::Gemma4E4b;

    /// Wall time moved by hand, waking the waiting threads.
    #[derive(Default)]
    struct HandClock {
        now: AtomicU64,
        wakers: Mutex<Vec<Box<dyn Fn() + Send + Sync>>>,
    }

    impl HandClock {
        fn advance(&self, ms: u64) {
            self.now.fetch_add(ms, Ordering::SeqCst);
            for wake in lock(&self.wakers).iter() {
                wake();
            }
        }
    }

    impl Clock for HandClock {
        fn now_ms(&self) -> u64 {
            self.now.load(Ordering::SeqCst)
        }
        fn steady_ms(&self) -> u64 {
            0
        }
        fn on_jump(&self, wake: Box<dyn Fn() + Send + Sync>) {
            lock(&self.wakers).push(wake);
        }
    }

    /// An engine clock whose sleeps block until the test lets one pass, telling it each start.
    struct Gate {
        started: Mutex<mpsc::Sender<()>>,
        pass: Mutex<mpsc::Receiver<()>>,
    }

    impl fake::Clock for Gate {
        fn sleep(&self, duration: Duration) {
            if duration.is_zero() {
                return;
            }
            let _ = lock(&self.started).send(());
            let _ = lock(&self.pass).recv();
        }
    }

    /// No sleep ever waits.
    struct NoSleep;

    impl fake::Clock for NoSleep {
        fn sleep(&self, _: Duration) {}
    }

    struct Rig {
        clock: Arc<HandClock>,
        holder: Arc<Holder<FakeEngine>>,
        dir: PathBuf,
    }

    impl Rig {
        fn new(name: &str, engine: FakeEngine, keep: Keep) -> Self {
            let dir =
                std::env::temp_dir().join(format!("toolcrab-holder-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let clock = Arc::new(HandClock::default());
            let holder = Holder::start(engine, clock.clone()).unwrap();
            let rig = Self { clock, holder, dir };
            rig.put(E4B);
            rig.holder.configure(E4B, rig.path(E4B), keep);
            rig
        }

        fn path(&self, kind: ModelKind) -> PathBuf {
            self.dir.join(format!("{}.gguf", kind.id()))
        }

        fn put(&self, kind: ModelKind) {
            std::fs::write(self.path(kind), b"gguf").unwrap();
        }

        fn engine(&self) -> &FakeEngine {
            self.holder.engine()
        }

        fn ask(&self, text: &str) -> Result<String, Error> {
            self.engine().reply(Reply::text(text));
            self.holder
                .run("sys", "user", &mut |_| {}, &AtomicBool::new(false))
        }

        fn loaded(&self) -> Option<ModelKind> {
            self.holder.state().loaded
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn engine() -> FakeEngine {
        FakeEngine::new(Arc::new(NoSleep))
    }

    fn wait_for(what: &str, done: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn the_first_answer_loads_once_and_the_next_inside_the_window_reuses_it() {
        let rig = Rig::new("reuse", engine(), Keep::FiveMinutes);
        assert_eq!(rig.holder.state(), Held::default(), "nothing before a call");
        assert_eq!(rig.engine().loads(), 0);
        assert_eq!(rig.ask("one"), Ok("one".into()));
        assert_eq!(rig.engine().loads(), 1);
        assert_eq!(
            rig.holder.state(),
            Held {
                loaded: Some(E4B),
                busy: false
            }
        );
        rig.clock.advance(super::super::text_model::IDLE_MS - 1);
        rig.holder.expire();
        assert_eq!(rig.ask("two"), Ok("two".into()));
        assert_eq!(rig.engine().loads(), 1, "inside the window");
        assert_eq!(rig.engine().calls().len(), 2);
    }

    #[test]
    fn five_minutes_idle_unloads_from_the_last_answer_on() {
        let rig = Rig::new("idle", engine(), Keep::FiveMinutes);
        rig.ask("a").unwrap();
        rig.clock.advance(60_000);
        rig.ask("b").unwrap();
        rig.clock.advance(super::super::text_model::IDLE_MS - 1);
        rig.holder.expire();
        assert_eq!(rig.loaded(), Some(E4B), "counted from the second answer");
        rig.clock.advance(1);
        wait_for("the unloading thread", || rig.loaded().is_none());
        assert_eq!(rig.ask("c"), Ok("c".into()));
        assert_eq!(rig.engine().loads(), 2, "loaded again");
    }

    #[test]
    fn at_once_unloads_after_each_answer_also_a_failed_one() {
        let rig = Rig::new("at-once", engine(), Keep::AtOnce);
        rig.ask("a").unwrap();
        assert_eq!(rig.loaded(), None);
        rig.ask("b").unwrap();
        assert_eq!(rig.engine().loads(), 2);
        rig.engine().reply(Reply::Fail(Error::OutOfMemory));
        let failed = rig
            .holder
            .run("s", "u", &mut |_| {}, &AtomicBool::new(false));
        assert_eq!(failed, Err(Error::OutOfMemory));
        assert_eq!(rig.loaded(), None);
    }

    #[test]
    fn while_running_never_unloads() {
        let rig = Rig::new("keep", engine(), Keep::WhileRunning);
        rig.ask("a").unwrap();
        rig.clock.advance(u64::MAX / 2);
        rig.holder.expire();
        assert_eq!(rig.loaded(), Some(E4B));
        rig.ask("b").unwrap();
        assert_eq!(rig.engine().loads(), 1);
    }

    #[test]
    fn a_shorter_keep_applies_to_the_model_in_memory() {
        let rig = Rig::new("rekeep", engine(), Keep::WhileRunning);
        rig.ask("a").unwrap();
        rig.holder.configure(E4B, rig.path(E4B), Keep::FiveMinutes);
        rig.clock.advance(super::super::text_model::IDLE_MS);
        wait_for("the unload", || rig.loaded().is_none());
        rig.ask("b").unwrap();
        rig.holder.configure(E4B, rig.path(E4B), Keep::AtOnce);
        assert_eq!(rig.loaded(), None, "at once: now");
    }

    #[test]
    fn another_chosen_model_replaces_the_one_in_memory() {
        let rig = Rig::new("switch", engine(), Keep::WhileRunning);
        rig.ask("a").unwrap();
        let e2b = ModelKind::Gemma4E2b;
        rig.put(e2b);
        rig.holder.configure(e2b, rig.path(e2b), Keep::WhileRunning);
        assert_eq!(rig.loaded(), None, "unloaded at once while idle");
        rig.ask("b").unwrap();
        assert_eq!(rig.loaded(), Some(e2b));
        assert_eq!(rig.engine().calls()[1].kind, e2b);
    }

    #[test]
    fn a_load_failure_is_returned_and_the_next_answer_tries_again() {
        let rig = Rig::new("load-fail", engine(), Keep::FiveMinutes);
        let unreadable = Error::ModelUnreadable {
            path: rig.path(E4B),
            reason: "bad magic".into(),
        };
        rig.engine().fail_next_load(unreadable.clone());
        let failed = rig
            .holder
            .run("s", "u", &mut |_| {}, &AtomicBool::new(false));
        assert_eq!(failed, Err(unreadable));
        assert_eq!(rig.holder.state(), Held::default());
        assert!(rig.engine().calls().is_empty(), "no answer without a model");
        assert_eq!(rig.ask("ok"), Ok("ok".into()));
        assert_eq!(rig.engine().loads(), 1);
    }

    #[test]
    fn a_missing_file_or_no_choice_is_an_error_without_a_load() {
        let rig = Rig::new("missing", engine(), Keep::FiveMinutes);
        std::fs::remove_file(rig.path(E4B)).unwrap();
        assert_eq!(rig.ask("x"), Err(Error::ModelMissing(rig.path(E4B))));
        let clock = Arc::new(HandClock::default());
        let bare = Holder::start(engine(), clock).unwrap();
        assert!(matches!(
            bare.run("s", "u", &mut |_| {}, &AtomicBool::new(false)),
            Err(Error::Engine(_))
        ));
        assert_eq!(rig.engine().loads(), 0);
    }

    #[test]
    fn a_cancel_passes_through_and_one_set_before_skips_the_load() {
        let rig = Rig::new("cancel", engine(), Keep::FiveMinutes);
        let set = AtomicBool::new(true);
        assert_eq!(
            rig.holder.run("s", "u", &mut |_| {}, &set),
            Err(Error::Cancelled)
        );
        assert_eq!(rig.engine().loads(), 0);
        assert!(rig.engine().calls().is_empty());
        rig.engine().reply(Reply::Fail(Error::Cancelled));
        assert_eq!(
            rig.holder
                .run("s", "u", &mut |_| {}, &AtomicBool::new(false)),
            Err(Error::Cancelled),
            "the engine's cancel comes back as it is"
        );
        assert_eq!(rig.loaded(), Some(E4B));
    }

    #[test]
    fn tokens_stream_to_the_caller() {
        let rig = Rig::new("tokens", engine(), Keep::FiveMinutes);
        rig.engine().reply(Reply::text("one two"));
        let mut seen = Vec::new();
        let answer = rig.holder.run(
            "s",
            "u",
            &mut |piece| seen.push(piece.to_owned()),
            &AtomicBool::new(false),
        );
        assert_eq!(answer, Ok("one two".into()));
        assert_eq!(seen, ["one", " two"]);
    }

    /// A holder whose engine's load and each token wait at a gate.
    fn gated(name: &str, keep: Keep) -> (Rig, mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (started, starts) = mpsc::channel();
        let (pass, passes) = mpsc::channel();
        let gate = Arc::new(Gate {
            started: Mutex::new(started),
            pass: Mutex::new(passes),
        });
        let engine = FakeEngine::new(gate).with_load_delay(Duration::from_millis(1));
        (Rig::new(name, engine, keep), starts, pass)
    }

    #[test]
    fn a_request_during_a_load_waits_and_uses_the_same_model() {
        let (rig, starts, pass) = gated("during-load", Keep::FiveMinutes);
        let rig = Arc::new(rig);
        rig.engine().reply(Reply::text("first"));
        rig.engine().reply(Reply::text("second"));
        let ask = |rig: &Arc<Rig>| {
            let rig = rig.clone();
            thread::spawn(move || {
                rig.holder
                    .run("s", "u", &mut |_| {}, &AtomicBool::new(false))
            })
        };
        let first = ask(&rig);
        starts.recv().unwrap();
        assert_eq!(
            rig.holder.state(),
            Held {
                loaded: None,
                busy: true
            },
            "loading"
        );
        let second = ask(&rig);
        wait_for("the second to wait", || {
            Arc::strong_count(&rig) == 3 && rig.holder.state().busy
        });
        pass.send(()).unwrap();
        assert_eq!(first.join().unwrap(), Ok("first".into()));
        assert_eq!(second.join().unwrap(), Ok("second".into()));
        assert_eq!(rig.engine().loads(), 1, "one load for both");
        assert_eq!(
            rig.holder.state(),
            Held {
                loaded: Some(E4B),
                busy: false
            }
        );
    }

    #[test]
    fn the_idle_time_never_unloads_under_a_running_answer() {
        let (started, starts) = mpsc::channel();
        let (pass, passes) = mpsc::channel();
        let gate = Arc::new(Gate {
            started: Mutex::new(started),
            pass: Mutex::new(passes),
        });
        let engine = FakeEngine::new(gate).with_token_delay(Duration::from_millis(1));
        let rig = Arc::new(Rig::new("under-answer", engine, Keep::FiveMinutes));
        rig.engine().reply(Reply::text("a"));
        rig.engine().reply(Reply::text("slow"));
        let first = {
            let rig = rig.clone();
            thread::spawn(move || {
                rig.holder
                    .run("s", "u", &mut |_| {}, &AtomicBool::new(false))
            })
        };
        starts.recv().unwrap();
        pass.send(()).unwrap();
        first.join().unwrap().unwrap();
        let second = {
            let rig = rig.clone();
            thread::spawn(move || {
                rig.holder
                    .run("s", "u", &mut |_| {}, &AtomicBool::new(false))
            })
        };
        starts.recv().unwrap();
        rig.clock.advance(super::super::text_model::IDLE_MS * 2);
        rig.holder.expire();
        assert_eq!(rig.loaded(), Some(E4B), "busy: kept");
        pass.send(()).unwrap();
        assert_eq!(second.join().unwrap(), Ok("slow".into()));
        rig.holder.expire();
        assert_eq!(
            rig.loaded(),
            Some(E4B),
            "the window starts at the end of the answer"
        );
        assert_eq!(rig.engine().loads(), 1);
    }

    #[test]
    fn a_delete_waits_for_the_answer_and_unloads_before_the_file_goes() {
        let (rig, starts, pass) = gated("delete", Keep::WhileRunning);
        let rig = Arc::new(rig);
        rig.engine().reply(Reply::text("a"));
        let answer = {
            let rig = rig.clone();
            thread::spawn(move || {
                rig.holder
                    .run("s", "u", &mut |_| {}, &AtomicBool::new(false))
            })
        };
        starts.recv().unwrap();
        let (deleted, done) = mpsc::channel();
        let delete = {
            let rig = rig.clone();
            thread::spawn(move || {
                let path = rig.path(E4B);
                rig.holder.without(&path, &mut || {
                    assert_eq!(rig.holder.state().loaded, None, "unloaded first");
                    std::fs::remove_file(&path).unwrap();
                    deleted.send(()).unwrap();
                });
            })
        };
        assert!(
            done.recv_timeout(Duration::from_millis(50)).is_err(),
            "not under the answer"
        );
        pass.send(()).unwrap();
        assert_eq!(answer.join().unwrap(), Ok("a".into()));
        delete.join().unwrap();
        done.recv().unwrap();
        assert_eq!(rig.ask("b"), Err(Error::ModelMissing(rig.path(E4B))));
        let other = rig.dir.join("other.gguf");
        rig.put(E4B);
        pass.send(()).unwrap();
        rig.ask("c").unwrap();
        rig.holder.without(&other, &mut || {});
        assert_eq!(rig.loaded(), Some(E4B), "another file keeps the model");
    }

    #[test]
    fn changes_of_the_state_are_reported() {
        let rig = Rig::new("changes", engine(), Keep::AtOnce);
        let count = Arc::new(AtomicU64::new(0));
        let seen = count.clone();
        rig.holder.on_change(Box::new(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        }));
        rig.ask("a").unwrap();
        assert_eq!(
            count.load(Ordering::SeqCst),
            4,
            "busy, loaded, unloaded, idle"
        );
        rig.holder.configure(E4B, rig.path(E4B), Keep::AtOnce);
        assert_eq!(count.load(Ordering::SeqCst), 4, "nothing changed");
    }
}
