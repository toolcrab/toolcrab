use super::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, AtomicUsize};
use std::sync::mpsc;
use std::time::Instant;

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
    fn on_jump(&self, wake: Box<dyn Fn() + Send + Sync>) {
        lock(&self.wakers).push(wake);
    }
}

/// Each drop of a model tells `started`, then waits for `pass`.
struct DropGate {
    started: Mutex<mpsc::Sender<()>>,
    pass: Mutex<mpsc::Receiver<()>>,
}

#[derive(Default)]
struct Script {
    loads: AtomicUsize,
    drops: AtomicUsize,
    load_failures: Mutex<VecDeque<String>>,
    drop_gate: Mutex<Option<Arc<DropGate>>>,
}

struct Model {
    key: &'static str,
    alive: Arc<AtomicBool>,
    script: Arc<Script>,
}

impl Drop for Model {
    fn drop(&mut self) {
        let gate = lock(&self.script.drop_gate).clone();
        if let Some(gate) = gate {
            let _ = lock(&gate.started).send(());
            let _ = lock(&gate.pass).recv();
        }
        self.script.drops.fetch_add(1, Ordering::SeqCst);
    }
}

struct Scripted(Arc<Script>);

impl Load for Scripted {
    type Key = &'static str;
    type Loaded = Model;
    type Error = String;

    fn load(&self, key: &&'static str) -> Result<Model, String> {
        if let Some(error) = lock(&self.0.load_failures).pop_front() {
            return Err(error);
        }
        self.0.loads.fetch_add(1, Ordering::SeqCst);
        Ok(Model {
            key,
            alive: Arc::new(AtomicBool::new(true)),
            script: self.0.clone(),
        })
    }

    fn alive(&self, loaded: &Model) -> bool {
        loaded.alive.load(Ordering::SeqCst)
    }

    fn no_choice(&self) -> String {
        "no choice".into()
    }

    fn cancelled(&self) -> String {
        "cancelled".into()
    }
}

struct Rig {
    clock: Arc<HandClock>,
    script: Arc<Script>,
    holder: Arc<Holder<Scripted>>,
}

impl Rig {
    fn new(keep: Keep) -> Self {
        let clock = Arc::new(HandClock::default());
        let script = Arc::new(Script::default());
        let holder = Holder::start(Scripted(script.clone()), clock.clone(), "test-holder").unwrap();
        holder.configure("m", keep);
        Self {
            clock,
            script,
            holder,
        }
    }

    /// A use that answers the key of the model it ran on.
    fn use_it(&self) -> Result<&'static str, String> {
        self.holder
            .run(&AtomicBool::new(false), |model| Ok(model.key))
    }

    fn loads(&self) -> usize {
        self.script.loads.load(Ordering::SeqCst)
    }

    fn drops(&self) -> usize {
        self.script.drops.load(Ordering::SeqCst)
    }

    fn loaded(&self) -> Option<&'static str> {
        self.holder.state().loaded
    }
}

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn keep_words_round_trip_and_unknown_words_are_none() {
    for keep in Keep::ALL {
        assert_eq!(Keep::from_config(keep.as_config()), Some(keep));
    }
    assert_eq!(Keep::from_config(""), None);
    assert_eq!(Keep::from_config("Five_Minutes"), None);
    assert_eq!(Keep::default(), Keep::FiveMinutes);
    assert_eq!(Keep::AtOnce.idle_ms(), Some(0));
    assert_eq!(Keep::FiveMinutes.idle_ms(), Some(300_000));
    assert_eq!(Keep::WhileRunning.idle_ms(), None);
}

#[test]
fn nothing_loads_before_the_first_use_and_the_first_use_loads_once() {
    let rig = Rig::new(Keep::FiveMinutes);
    assert_eq!(rig.holder.state(), Held::default());
    assert_eq!(rig.loads(), 0);
    assert_eq!(rig.use_it(), Ok("m"));
    assert_eq!(rig.use_it(), Ok("m"));
    assert_eq!(rig.loads(), 1);
    assert_eq!(
        rig.holder.state(),
        Held {
            loaded: Some("m"),
            busy: false
        }
    );
}

#[test]
fn the_idle_unload_comes_exactly_at_the_limit_not_a_millisecond_before() {
    let rig = Rig::new(Keep::FiveMinutes);
    rig.use_it().unwrap();
    rig.clock.advance(IDLE_MS - 1);
    rig.holder.expire();
    assert_eq!(rig.loaded(), Some("m"), "just before the limit");
    assert_eq!(rig.drops(), 0);
    rig.clock.advance(1);
    wait_for("the unloading thread", || rig.loaded().is_none());
    assert_eq!(rig.drops(), 1, "exactly at the limit");
}

#[test]
fn each_use_starts_the_idle_time_again() {
    let rig = Rig::new(Keep::FiveMinutes);
    rig.use_it().unwrap();
    for _ in 0..3 {
        rig.clock.advance(IDLE_MS - 1);
        rig.holder.expire();
        rig.use_it().unwrap();
    }
    rig.clock.advance(IDLE_MS - 1);
    rig.holder.expire();
    assert_eq!(rig.loaded(), Some("m"), "counted from the last use");
    assert_eq!(rig.loads(), 1);
    rig.clock.advance(1);
    wait_for("the unload", || rig.loaded().is_none());
}

#[test]
fn a_use_after_the_unload_loads_again() {
    let rig = Rig::new(Keep::FiveMinutes);
    rig.use_it().unwrap();
    rig.clock.advance(IDLE_MS);
    wait_for("the unload", || rig.loaded().is_none());
    assert_eq!(rig.use_it(), Ok("m"));
    assert_eq!((rig.loads(), rig.drops()), (2, 1));
    assert_eq!(rig.loaded(), Some("m"));
}

#[test]
fn a_use_that_comes_while_the_model_unloads_waits_and_loads_a_new_one() {
    let rig = Arc::new(Rig::new(Keep::FiveMinutes));
    rig.use_it().unwrap();
    let (started, dropping) = mpsc::channel();
    let (pass, passes) = mpsc::channel();
    *lock(&rig.script.drop_gate) = Some(Arc::new(DropGate {
        started: Mutex::new(started),
        pass: Mutex::new(passes),
    }));
    rig.clock.advance(IDLE_MS);
    dropping.recv().unwrap();
    let user = {
        let rig = rig.clone();
        thread::spawn(move || rig.use_it())
    };
    wait_for("the use to wait", || rig.holder.state().busy);
    assert_eq!(rig.loads(), 1, "no load under the unload");
    *lock(&rig.script.drop_gate) = None;
    pass.send(()).unwrap();
    assert_eq!(user.join().unwrap(), Ok("m"));
    assert_eq!((rig.loads(), rig.drops()), (2, 1));
    assert_eq!(rig.loaded(), Some("m"));
}

#[test]
fn a_failed_load_skips_the_work_and_the_next_use_tries_again() {
    let rig = Rig::new(Keep::FiveMinutes);
    lock(&rig.script.load_failures).push_back("bad file".into());
    let mut worked = false;
    let failed = rig.holder.run(&AtomicBool::new(false), |_| {
        worked = true;
        Ok(())
    });
    assert_eq!(failed, Err("bad file".into()));
    assert!(!worked);
    assert_eq!(rig.holder.state(), Held::default());
    assert_eq!(rig.use_it(), Ok("m"));
    assert_eq!(rig.loads(), 1);
}

#[test]
fn no_choice_or_a_set_cancel_fails_before_any_load() {
    let clock = Arc::new(HandClock::default());
    let script = Arc::new(Script::default());
    let bare = Holder::start(Scripted(script.clone()), clock, "test-holder").unwrap();
    assert_eq!(
        bare.run(&AtomicBool::new(false), |_| Ok(())),
        Err("no choice".into())
    );
    bare.configure("m", Keep::FiveMinutes);
    assert_eq!(
        bare.run(&AtomicBool::new(true), |_| Ok(())),
        Err("cancelled".into())
    );
    assert_eq!(script.loads.load(Ordering::SeqCst), 0);
}

#[test]
fn a_model_that_died_is_dropped_and_the_next_use_loads_again() {
    let rig = Rig::new(Keep::WhileRunning);
    let died = rig.holder.run(&AtomicBool::new(false), |model| {
        model.alive.store(false, Ordering::SeqCst);
        Err::<(), _>("died".to_string())
    });
    assert_eq!(died, Err("died".into()));
    assert_eq!(rig.loaded(), None, "dropped after the use it died in");
    assert_eq!(rig.drops(), 1);
    rig.use_it().unwrap();
    rig.holder
        .run(&AtomicBool::new(false), |model| {
            model.alive.store(false, Ordering::SeqCst);
            Ok(())
        })
        .unwrap();
    assert_eq!(rig.loaded(), None);
    assert_eq!(rig.use_it(), Ok("m"));
    assert_eq!((rig.loads(), rig.drops()), (3, 2));
}

#[test]
fn another_chosen_key_replaces_the_model_and_without_unloads_only_its_own() {
    let rig = Rig::new(Keep::WhileRunning);
    rig.use_it().unwrap();
    rig.holder.configure("n", Keep::WhileRunning);
    assert_eq!(rig.loaded(), None, "unloaded at once while idle");
    assert_eq!(rig.use_it(), Ok("n"));
    let mut ran = 0;
    rig.holder.without(|key| *key == "m", &mut || ran += 1);
    assert_eq!(rig.loaded(), Some("n"));
    rig.holder.without(|key| *key == "n", &mut || ran += 1);
    assert_eq!(rig.loaded(), None);
    assert_eq!(ran, 2);
}
