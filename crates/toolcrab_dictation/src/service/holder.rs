//! The text model in memory: a `toolcrab_engine_kit::Holder` of the chosen model file, loaded by
//! the first answer, one answer at a time, unloaded once it has been idle for its `Keep`. The idle
//! time runs on the service's `Clock`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use toolcrab_engine_kit::{self as kit, Load};
use toolcrab_llm::{Engine, Error, ModelKind, Options};

use super::Clock;
use super::text_model::Keep;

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

/// Loads a model file with `E`; a missing file is `Error::ModelMissing` without a load.
struct TextLoad<E>(E);

impl<E: Engine + 'static> Load for TextLoad<E> {
    type Key = (ModelKind, PathBuf);
    type Loaded = E::Loaded;
    type Error = Error;

    fn load(&self, key: &Self::Key) -> Result<E::Loaded, Error> {
        let (kind, path) = key;
        if !path.is_file() {
            return Err(Error::ModelMissing(path.clone()));
        }
        self.0.load(path, *kind)
    }

    /// The size of the model file: the memory it takes once loaded, near enough; 0 when it
    /// cannot be read, so the load goes on and reports the file itself.
    fn bytes(&self, (_, path): &Self::Key) -> u64 {
        std::fs::metadata(path).map_or(0, |meta| meta.len())
    }

    fn no_choice(&self) -> Error {
        Error::Engine("no text model is chosen".into())
    }

    fn cancelled(&self) -> Error {
        Error::Cancelled
    }
}

/// The service's clock as the holder's.
pub(super) struct HoldClock(pub(super) Arc<dyn Clock>);

impl kit::Clock for HoldClock {
    fn now_ms(&self) -> u64 {
        self.0.now_ms()
    }

    fn on_jump(&self, wake: Box<dyn Fn() + Send + Sync>) {
        self.0.on_jump(wake);
    }
}

const THREAD: &str = "toolcrab-text-model";

/// Owns the loaded text model of `E` (see the module doc).
pub struct Holder<E: Engine + 'static> {
    held: Arc<kit::Holder<TextLoad<E>>>,
}

impl<E: Engine + 'static> Holder<E> {
    /// A holder with nothing loaded, and its unloading thread, which ends with the holder.
    pub fn start(engine: E, clock: Arc<dyn Clock>) -> std::io::Result<Arc<Self>> {
        let held = kit::Holder::start(TextLoad(engine), Arc::new(HoldClock(clock)), THREAD)?;
        Ok(Arc::new(Self { held }))
    }

    /// `start`, with the model counted in `budget` by the size of its file; a load it refuses
    /// is `Error::NoRoom`.
    pub fn start_sharing(
        engine: E,
        clock: Arc<dyn Clock>,
        budget: &Arc<kit::Budget>,
    ) -> std::io::Result<Arc<Self>> {
        let held = kit::Holder::start_sharing(
            TextLoad(engine),
            Arc::new(HoldClock(clock)),
            THREAD,
            budget,
            Error::NoRoom,
        )?;
        Ok(Arc::new(Self { held }))
    }

    #[cfg(test)]
    pub(crate) fn engine(&self) -> &E {
        &self.held.loader().0
    }

    /// Unloads the model when its idle time is over and no answer runs.
    pub fn expire(&self) {
        self.held.expire();
    }
}

impl<E: Engine + 'static> TextHolder for Holder<E> {
    fn run(
        &self,
        system: &str,
        user: &str,
        on_token: &mut dyn FnMut(&str),
        cancel: &AtomicBool,
    ) -> Result<String, Error> {
        let engine = &self.held.loader().0;
        self.held.run(cancel, |model| {
            engine.generate(model, system, user, &Options::default(), on_token, cancel)
        })
    }

    fn state(&self) -> Held {
        let held = self.held.state();
        Held {
            loaded: held.loaded.map(|(kind, _)| kind),
            busy: held.busy,
        }
    }

    fn configure(&self, kind: ModelKind, path: PathBuf, keep: Keep) {
        self.held.configure((kind, path), keep);
    }

    fn without(&self, path: &Path, then: &mut dyn FnMut()) {
        self.held.without(|(_, held)| held == path, then);
    }

    fn on_change(&self, call: Box<dyn Fn() + Send + Sync>) {
        self.held.on_change(call);
    }
}

#[cfg(test)]
mod tests {
    use super::super::lock;
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;
    use toolcrab_engine_kit::IDLE_MS;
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
            Self::sharing(name, engine, keep, None)
        }

        /// `new`, in `budget` when there is one.
        fn sharing(
            name: &str,
            engine: FakeEngine,
            keep: Keep,
            budget: Option<&Arc<kit::Budget>>,
        ) -> Self {
            let dir =
                std::env::temp_dir().join(format!("toolcrab-holder-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let clock = Arc::new(HandClock::default());
            let holder = match budget {
                Some(budget) => Holder::start_sharing(engine, clock.clone(), budget),
                None => Holder::start(engine, clock.clone()),
            }
            .unwrap();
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
    fn an_answer_runs_on_the_chosen_file_and_the_service_clock_unloads_it() {
        let rig = Rig::new("wiring", engine(), Keep::FiveMinutes);
        assert_eq!(rig.holder.state(), Held::default(), "nothing before a call");
        assert_eq!(rig.ask("one"), Ok("one".into()));
        assert_eq!(
            rig.holder.state(),
            Held {
                loaded: Some(E4B),
                busy: false
            }
        );
        assert_eq!(rig.engine().calls()[0].kind, E4B);
        rig.clock.advance(IDLE_MS - 1);
        rig.holder.expire();
        assert_eq!(rig.ask("two"), Ok("two".into()));
        assert_eq!(rig.engine().loads(), 1, "inside the window");
        rig.clock.advance(IDLE_MS);
        wait_for("the unloading thread", || rig.loaded().is_none());
        let e2b = ModelKind::Gemma4E2b;
        rig.put(e2b);
        rig.holder.configure(e2b, rig.path(e2b), Keep::FiveMinutes);
        assert_eq!(rig.ask("three"), Ok("three".into()));
        assert_eq!(rig.loaded(), Some(e2b));
        assert_eq!(
            rig.engine().calls()[2].kind,
            e2b,
            "the new choice is loaded"
        );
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
        gated_in(name, keep, None)
    }

    /// `gated`, in `budget` when there is one.
    fn gated_in(
        name: &str,
        keep: Keep,
        budget: Option<&Arc<kit::Budget>>,
    ) -> (Rig, mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (started, starts) = mpsc::channel();
        let (pass, passes) = mpsc::channel();
        let gate = Arc::new(Gate {
            started: Mutex::new(started),
            pass: Mutex::new(passes),
        });
        let engine = FakeEngine::new(gate).with_load_delay(Duration::from_millis(1));
        (Rig::sharing(name, engine, keep, budget), starts, pass)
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

    #[test]
    fn a_model_takes_the_size_of_its_file_and_none_without_one() {
        let rig = Rig::new("bytes", engine(), Keep::FiveMinutes);
        let load = rig.holder.held.loader();
        let bytes = |path: PathBuf| load.bytes(&(E4B, path));
        assert_eq!(bytes(rig.path(E4B)), 4, "the file written by `put`");
        let large = rig.dir.join("large.gguf");
        std::fs::File::create(&large)
            .unwrap()
            .set_len(5_000_000_001)
            .unwrap();
        assert_eq!(bytes(large), 5_000_000_001);
        let empty = rig.dir.join("empty.gguf");
        std::fs::write(&empty, b"").unwrap();
        assert_eq!(bytes(empty), 0);
        assert_eq!(bytes(rig.dir.join("absent.gguf")), 0, "no file, no failure");
        assert_eq!(bytes(PathBuf::new()), 0, "no path at all");
        std::fs::remove_file(rig.path(E4B)).unwrap();
        assert_eq!(rig.ask("x"), Err(Error::ModelMissing(rig.path(E4B))));
    }

    #[test]
    fn a_shared_budget_refuses_a_load_beside_a_busy_model_and_takes_an_idle_one() {
        // Two files of 4 bytes and a limit of 6: one fits, two do not.
        let budget = Arc::new(kit::Budget::new(6));
        let (busy, starts, pass) = gated_in("budget-busy", Keep::WhileRunning, Some(&budget));
        let busy = Arc::new(busy);
        let other = Rig::sharing("budget-other", engine(), Keep::WhileRunning, Some(&budget));
        busy.engine().reply(Reply::text("a"));
        let answer = {
            let busy = busy.clone();
            thread::spawn(move || {
                busy.holder
                    .run("s", "u", &mut |_| {}, &AtomicBool::new(false))
            })
        };
        starts.recv().unwrap();
        let refused = Error::NoRoom(kit::NoRoom { needs: 4, busy: 4 });
        assert_eq!(
            other
                .holder
                .run("s", "u", &mut |_| {}, &AtomicBool::new(false)),
            Err(refused),
            "no room beside the model in use"
        );
        std::fs::remove_file(other.path(E4B)).unwrap();
        assert_eq!(
            other
                .holder
                .run("s", "u", &mut |_| {}, &AtomicBool::new(false)),
            Err(Error::ModelMissing(other.path(E4B))),
            "a missing file takes no room, so it is reported as missing"
        );
        other.put(E4B);
        assert_eq!(other.engine().loads(), 0);
        pass.send(()).unwrap();
        assert_eq!(answer.join().unwrap(), Ok("a".into()));
        assert_eq!(busy.loaded(), Some(E4B), "kept while it runs");
        assert_eq!(other.ask("b"), Ok("b".into()), "the idle one makes room");
        assert_eq!(busy.loaded(), None, "while_running yields when idle");
        assert_eq!(other.loaded(), Some(E4B));
        assert_eq!(budget.in_use(), 4);
    }

    #[test]
    fn two_models_that_fill_the_limit_exactly_both_stay() {
        let budget = Arc::new(kit::Budget::new(8));
        let one = Rig::sharing(
            "budget-exact-one",
            engine(),
            Keep::WhileRunning,
            Some(&budget),
        );
        let two = Rig::sharing(
            "budget-exact-two",
            engine(),
            Keep::WhileRunning,
            Some(&budget),
        );
        assert_eq!(one.ask("a"), Ok("a".into()));
        assert_eq!(two.ask("b"), Ok("b".into()));
        assert_eq!(one.loaded(), Some(E4B), "4 + 4 is the limit, not over it");
        assert_eq!(two.loaded(), Some(E4B));
        assert_eq!(budget.in_use(), 8);
        assert_eq!(one.ask("c"), Ok("c".into()));
        assert_eq!(one.engine().loads(), 1, "no reload in between");
    }

    #[test]
    fn a_holder_alone_in_a_budget_loads_any_size() {
        let budget = Arc::new(kit::Budget::new(1));
        let rig = Rig::sharing("budget-alone", engine(), Keep::FiveMinutes, Some(&budget));
        assert_eq!(
            rig.ask("a"),
            Ok("a".into()),
            "larger than the limit, but alone"
        );
        assert_eq!(budget.in_use(), 4);
    }
}
