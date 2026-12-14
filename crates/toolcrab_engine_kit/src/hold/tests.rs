use super::*;
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, AtomicUsize};
use std::sync::mpsc;
use std::time::Instant;

/// Wall time moved by hand, waking the waiting threads; counts the times it is read.
#[derive(Default)]
struct HandClock {
    now: AtomicU64,
    reads: AtomicUsize,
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
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.now.load(Ordering::SeqCst)
    }
    fn on_jump(&self, wake: Box<dyn Fn() + Send + Sync>) {
        lock(&self.wakers).push(wake);
    }
}

/// Tells `started` each time it is reached, then waits for `pass`.
struct Gate {
    started: Mutex<mpsc::Sender<()>>,
    pass: Mutex<mpsc::Receiver<()>>,
}

impl Gate {
    /// The gate, the end that hears it reached and the end that lets it pass.
    fn new() -> (Arc<Self>, mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (started, starts) = mpsc::channel();
        let (pass, passes) = mpsc::channel();
        let gate = Self {
            started: Mutex::new(started),
            pass: Mutex::new(passes),
        };
        (Arc::new(gate), starts, pass)
    }

    fn reach(&self) {
        let _ = lock(&self.started).send(());
        let _ = lock(&self.pass).recv();
    }
}

#[derive(Default)]
struct Script {
    loads: AtomicUsize,
    drops: AtomicUsize,
    load_failures: Mutex<VecDeque<String>>,
    /// Each drop of a model waits here.
    drop_gate: Mutex<Option<Arc<Gate>>>,
    /// Each load waits here.
    load_gate: Mutex<Option<Arc<Gate>>>,
    /// Set by the next load.
    cancel_on_load: Mutex<Option<Arc<AtomicBool>>>,
    /// The next load panics.
    panic_on_load: AtomicBool,
    /// The next drop of a model panics, after its gate.
    panic_on_drop: AtomicBool,
    /// `Load::bytes` of each key; 0 for one not here.
    sizes: Mutex<Vec<(&'static str, u64)>>,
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
            gate.reach();
        }
        self.script.drops.fetch_add(1, Ordering::SeqCst);
        if self.script.panic_on_drop.swap(false, Ordering::SeqCst) {
            panic!("the drop broke");
        }
    }
}

struct Scripted(Arc<Script>);

impl Load for Scripted {
    type Key = &'static str;
    type Loaded = Model;
    type Error = String;

    fn load(&self, key: &&'static str) -> Result<Model, String> {
        let gate = lock(&self.0.load_gate).clone();
        if let Some(gate) = gate {
            gate.reach();
        }
        if self.0.panic_on_load.swap(false, Ordering::SeqCst) {
            panic!("the load broke");
        }
        if let Some(cancel) = lock(&self.0.cancel_on_load).take() {
            cancel.store(true, Ordering::SeqCst);
        }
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

    fn bytes(&self, key: &&'static str) -> u64 {
        lock(&self.0.sizes)
            .iter()
            .find(|(sized, _)| sized == key)
            .map_or(0, |(_, bytes)| *bytes)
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

    /// The uses that run or wait now.
    fn uses(&self) -> usize {
        lock(&self.holder.shared.inner).uses
    }

    /// A use on its own thread whose work waits at a gate; answers the key it ran on.
    fn gated_use(
        self: &Arc<Self>,
    ) -> (
        thread::JoinHandle<Result<&'static str, String>>,
        mpsc::Receiver<()>,
        mpsc::Sender<()>,
    ) {
        let (gate, starts, pass) = Gate::new();
        let rig = self.clone();
        let user = thread::spawn(move || {
            rig.holder.run(&AtomicBool::new(false), |model| {
                gate.reach();
                Ok(model.key)
            })
        });
        (user, starts, pass)
    }

    /// A use on its own thread with `cancel`; sends its result and whether its work ran.
    fn cancellable_use(
        self: &Arc<Self>,
        cancel: &Arc<AtomicBool>,
    ) -> mpsc::Receiver<(Result<&'static str, String>, bool)> {
        let (done, result) = mpsc::channel();
        let (rig, cancel) = (self.clone(), cancel.clone());
        thread::spawn(move || {
            let mut worked = false;
            let ran = rig.holder.run(&cancel, |model| {
                worked = true;
                Ok(model.key)
            });
            let _ = done.send((ran, worked));
        });
        result
    }
}

/// Lets a thread that reads the clock in a loop do so many times; the proof is the count read
/// after it.
fn let_a_spin_show() {
    thread::sleep(Duration::from_millis(30));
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
    let (gate, dropping, pass) = Gate::new();
    *lock(&rig.script.drop_gate) = Some(gate);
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

#[test]
fn at_once_unloads_after_each_use_a_failed_one_too() {
    let rig = Rig::new(Keep::AtOnce);
    assert_eq!(rig.use_it(), Ok("m"));
    assert_eq!(rig.loaded(), None);
    assert_eq!(rig.use_it(), Ok("m"));
    assert_eq!((rig.loads(), rig.drops()), (2, 2));
    let failed = rig.holder.run(&AtomicBool::new(false), |_| {
        Err::<(), _>("broke".to_string())
    });
    assert_eq!(failed, Err("broke".into()));
    assert_eq!(rig.loaded(), None);
    assert_eq!((rig.loads(), rig.drops()), (3, 3));
}

#[test]
fn while_running_never_unloads() {
    let rig = Rig::new(Keep::WhileRunning);
    rig.use_it().unwrap();
    rig.clock.advance(u64::MAX / 2);
    rig.holder.expire();
    assert_eq!(rig.loaded(), Some("m"));
    assert_eq!(rig.use_it(), Ok("m"));
    assert_eq!((rig.loads(), rig.drops()), (1, 0));
}

#[test]
fn a_shorter_keep_applies_to_the_model_in_memory_and_at_once_unloads_it_now() {
    let rig = Rig::new(Keep::WhileRunning);
    rig.use_it().unwrap();
    rig.holder.configure("m", Keep::FiveMinutes);
    assert_eq!(rig.loaded(), Some("m"), "the same key stays");
    rig.clock.advance(IDLE_MS);
    wait_for("the unload", || rig.loaded().is_none());
    rig.use_it().unwrap();
    rig.holder.configure("m", Keep::AtOnce);
    assert_eq!(rig.loaded(), None, "at once: now, while idle");
    assert_eq!((rig.loads(), rig.drops()), (2, 2));
}

#[test]
fn the_idle_time_never_unloads_under_a_running_use() {
    let rig = Arc::new(Rig::new(Keep::FiveMinutes));
    rig.use_it().unwrap();
    let (user, starts, pass) = rig.gated_use();
    starts.recv().unwrap();
    rig.clock.advance(IDLE_MS * 2);
    rig.holder.expire();
    assert_eq!(rig.loaded(), Some("m"), "busy: kept");
    pass.send(()).unwrap();
    assert_eq!(user.join().unwrap(), Ok("m"));
    rig.clock.advance(IDLE_MS - 1);
    rig.holder.expire();
    assert_eq!(
        rig.loaded(),
        Some("m"),
        "the idle time starts at the end of the use"
    );
    assert_eq!((rig.loads(), rig.drops()), (1, 0));
}

#[test]
fn a_use_that_comes_during_a_load_waits_and_runs_on_the_same_model() {
    let rig = Arc::new(Rig::new(Keep::FiveMinutes));
    let (gate, loading, pass) = Gate::new();
    *lock(&rig.script.load_gate) = Some(gate);
    let spawn = || {
        let rig = rig.clone();
        thread::spawn(move || rig.use_it())
    };
    let first = spawn();
    loading.recv().unwrap();
    assert_eq!(
        rig.holder.state(),
        Held {
            loaded: None,
            busy: true
        },
        "loading"
    );
    let second = spawn();
    wait_for("the second use to wait", || rig.uses() == 2);
    *lock(&rig.script.load_gate) = None;
    pass.send(()).unwrap();
    assert_eq!(first.join().unwrap(), Ok("m"));
    assert_eq!(second.join().unwrap(), Ok("m"));
    assert_eq!(rig.loads(), 1, "one load for both");
    assert_eq!(
        rig.holder.state(),
        Held {
            loaded: Some("m"),
            busy: false
        }
    );
}

#[test]
fn a_queued_use_keeps_the_holder_busy_and_the_clock_is_not_read_in_a_loop() {
    let rig = Arc::new(Rig::new(Keep::AtOnce));
    let (first, first_starts, first_pass) = rig.gated_use();
    first_starts.recv().unwrap();
    let (second, second_starts, second_pass) = rig.gated_use();
    wait_for("the second use to wait", || rig.uses() == 2);
    first_pass.send(()).unwrap();
    assert_eq!(first.join().unwrap(), Ok("m"));
    second_starts.recv().unwrap();
    assert_eq!(
        rig.holder.state(),
        Held {
            loaded: Some("m"),
            busy: true
        },
        "the second use runs"
    );
    let reads = rig.clock.reads.load(Ordering::SeqCst);
    let_a_spin_show();
    assert_eq!(
        rig.clock.reads.load(Ordering::SeqCst),
        reads,
        "nothing reads the clock while a use runs"
    );
    second_pass.send(()).unwrap();
    assert_eq!(second.join().unwrap(), Ok("m"));
    assert_eq!(rig.holder.state(), Held::default(), "unloaded after it");
    assert_eq!((rig.loads(), rig.drops()), (2, 2));
}

#[test]
fn the_unloading_thread_waits_while_the_turn_is_taken_and_unloads_once_it_is_free() {
    let rig = Arc::new(Rig::new(Keep::FiveMinutes));
    rig.use_it().unwrap();
    let (gate, inside, pass) = Gate::new();
    let removal = {
        let rig = rig.clone();
        thread::spawn(move || rig.holder.without(|_| false, &mut || gate.reach()))
    };
    inside.recv().unwrap();
    rig.clock.advance(IDLE_MS);
    let reads = rig.clock.reads.load(Ordering::SeqCst);
    let_a_spin_show();
    let spun = rig.clock.reads.load(Ordering::SeqCst) - reads;
    assert!(
        spun <= 4,
        "the clock was read {spun} times while the turn was taken"
    );
    assert_eq!(rig.loaded(), Some("m"), "not under the removal");
    pass.send(()).unwrap();
    removal.join().unwrap();
    wait_for("the unload after the removal", || rig.loaded().is_none());
    assert_eq!((rig.loads(), rig.drops()), (1, 1));
}

#[test]
fn a_cancel_set_during_the_load_skips_the_work_and_keeps_the_model_for_the_next_use() {
    let rig = Rig::new(Keep::FiveMinutes);
    let cancel = Arc::new(AtomicBool::new(false));
    *lock(&rig.script.cancel_on_load) = Some(cancel.clone());
    let mut worked = false;
    let cancelled = rig.holder.run(&cancel, |_| {
        worked = true;
        Ok(())
    });
    assert_eq!(cancelled, Err("cancelled".into()));
    assert!(!worked, "no work after a cancel during the load");
    assert_eq!(rig.loaded(), Some("m"), "the model just loaded stays");
    assert_eq!(rig.use_it(), Ok("m"));
    assert_eq!((rig.loads(), rig.drops()), (1, 0), "no second load");
}

#[test]
fn a_cancel_set_while_a_use_waits_for_the_turn_ends_it_at_once() {
    let rig = Arc::new(Rig::new(Keep::FiveMinutes));
    let (first, first_starts, first_pass) = rig.gated_use();
    first_starts.recv().unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let waiting = rig.cancellable_use(&cancel);
    wait_for("the second use to wait", || rig.uses() == 2);
    cancel.store(true, Ordering::SeqCst);
    let (ran, worked) = waiting
        .recv_timeout(Duration::from_secs(5))
        .expect("ends while the first use runs");
    assert_eq!(ran, Err("cancelled".into()));
    assert!(!worked, "no work after a cancel in the wait");
    assert_eq!(rig.loads(), 1, "no load for it");
    assert_eq!(rig.uses(), 1, "no longer counted");
    assert_eq!(
        rig.holder.state(),
        Held {
            loaded: Some("m"),
            busy: true
        },
        "the first use still runs"
    );
    first_pass.send(()).unwrap();
    assert_eq!(first.join().unwrap(), Ok("m"));
    assert!(!rig.holder.state().busy);
    assert_eq!(rig.use_it(), Ok("m"));
    assert_eq!((rig.loads(), rig.drops()), (1, 0));
}

#[test]
fn a_waiting_use_gets_the_turn_as_soon_as_it_is_given_back() {
    let rig = Arc::new(Rig::new(Keep::FiveMinutes));
    let mut waited = Duration::ZERO;
    for _ in 0..10 {
        let (first, first_starts, first_pass) = rig.gated_use();
        first_starts.recv().unwrap();
        let (second, second_starts, second_pass) = rig.gated_use();
        wait_for("the second use to wait", || rig.uses() == 2);
        let given = Instant::now();
        first_pass.send(()).unwrap();
        second_starts.recv().unwrap();
        waited += given.elapsed();
        second_pass.send(()).unwrap();
        assert_eq!(first.join().unwrap(), Ok("m"));
        assert_eq!(second.join().unwrap(), Ok("m"));
    }
    // Woken by the give-back, not by the cancel look: ten looks would take about 250 ms.
    assert!(waited < CANCEL_LOOK * 4, "ten hand-overs took {waited:?}");
}

#[test]
fn a_model_no_longer_chosen_is_unloaded_after_the_use_it_runs_in() {
    let rig = Arc::new(Rig::new(Keep::WhileRunning));
    let (user, starts, pass) = rig.gated_use();
    starts.recv().unwrap();
    rig.holder.configure("n", Keep::WhileRunning);
    assert_eq!(rig.loaded(), Some("m"), "not under the use");
    pass.send(()).unwrap();
    assert_eq!(user.join().unwrap(), Ok("m"));
    assert_eq!(rig.holder.state(), Held::default(), "unloaded after it");
    assert_eq!(rig.use_it(), Ok("n"));
    assert_eq!(rig.use_it(), Ok("n"));
    assert_eq!((rig.loads(), rig.drops()), (2, 1), "model n loaded once");
}

#[test]
fn a_choice_made_while_a_removal_holds_the_turn_unloads_the_old_model_after_it() {
    let rig = Arc::new(Rig::new(Keep::WhileRunning));
    rig.use_it().unwrap();
    let (gate, inside, pass) = Gate::new();
    let removal = {
        let rig = rig.clone();
        thread::spawn(move || rig.holder.without(|_| false, &mut || gate.reach()))
    };
    inside.recv().unwrap();
    rig.holder.configure("n", Keep::WhileRunning);
    assert_eq!(rig.loaded(), Some("m"), "not under the removal");
    pass.send(()).unwrap();
    removal.join().unwrap();
    assert_eq!(
        rig.loaded(),
        None,
        "unloaded when the removal gave the turn back"
    );
    assert_eq!(rig.use_it(), Ok("n"));
    assert_eq!(rig.use_it(), Ok("n"));
    assert_eq!((rig.loads(), rig.drops()), (2, 1), "model n loaded once");
}

#[test]
fn a_panic_in_the_work_drops_the_model_and_the_holder_keeps_working() {
    let rig = Rig::new(Keep::FiveMinutes);
    rig.use_it().unwrap();
    let panicked = catch_unwind(AssertUnwindSafe(|| {
        rig.holder
            .run(&AtomicBool::new(false), |_| -> Result<(), String> {
                panic!("the engine broke")
            })
    }));
    assert!(panicked.is_err());
    assert_eq!(rig.uses(), 0);
    assert_eq!(
        rig.holder.state(),
        Held::default(),
        "not busy, model dropped"
    );
    assert_eq!((rig.loads(), rig.drops()), (1, 1));
    assert_eq!(rig.use_it(), Ok("m"));
    assert_eq!(rig.loads(), 2);
    rig.clock.advance(IDLE_MS);
    wait_for("the idle unload", || rig.loaded().is_none());
    rig.use_it().unwrap();
    rig.holder.configure("n", Keep::FiveMinutes);
    assert_eq!(rig.loaded(), None, "another choice still unloads at once");
    assert_eq!(rig.use_it(), Ok("n"));
    assert_eq!((rig.loads(), rig.drops()), (4, 3));
}

#[test]
fn a_panic_in_the_load_leaves_the_holder_idle_and_the_next_use_loads() {
    let rig = Rig::new(Keep::FiveMinutes);
    rig.script.panic_on_load.store(true, Ordering::SeqCst);
    assert!(catch_unwind(AssertUnwindSafe(|| rig.use_it())).is_err());
    assert_eq!(rig.holder.state(), Held::default());
    assert_eq!(rig.use_it(), Ok("m"));
    rig.clock.advance(IDLE_MS);
    wait_for("the idle unload", || rig.loaded().is_none());
    assert_eq!((rig.loads(), rig.drops()), (1, 1));
}

#[test]
fn a_panic_in_the_removal_leaves_the_model_and_the_holder_working() {
    let rig = Rig::new(Keep::FiveMinutes);
    rig.use_it().unwrap();
    let panicked = catch_unwind(AssertUnwindSafe(|| {
        rig.holder
            .without(|_| false, &mut || panic!("the removal broke"))
    }));
    assert!(panicked.is_err());
    assert_eq!(
        rig.loaded(),
        Some("m"),
        "the removal does not touch the engine"
    );
    assert_eq!(rig.use_it(), Ok("m"));
    rig.clock.advance(IDLE_MS);
    wait_for("the idle unload", || rig.loaded().is_none());
    rig.use_it().unwrap();
    rig.holder.configure("n", Keep::FiveMinutes);
    assert_eq!(rig.loaded(), None, "another choice still unloads at once");
    assert_eq!((rig.loads(), rig.drops()), (2, 2));
}

#[test]
fn dropping_the_holder_unloads_the_model_and_ends_its_thread() {
    let rig = Rig::new(Keep::WhileRunning);
    rig.use_it().unwrap();
    let shared = rig.holder.shared.clone();
    let script = rig.script.clone();
    assert_eq!(
        Arc::strong_count(&shared),
        3,
        "the holder, its thread and this test"
    );
    drop(rig);
    wait_for("the model to drop", || {
        script.drops.load(Ordering::SeqCst) == 1
    });
    wait_for("the unloading thread to end", || {
        Arc::strong_count(&shared) == 1
    });
    assert_eq!(script.loads.load(Ordering::SeqCst), 1);
}

#[test]
fn dropping_a_holder_that_never_loaded_ends_its_thread() {
    let rig = Rig::new(Keep::FiveMinutes);
    let shared = rig.holder.shared.clone();
    drop(rig);
    wait_for("the unloading thread to end", || {
        Arc::strong_count(&shared) == 1
    });
}

#[test]
fn a_hold_keeps_an_at_once_model_across_its_uses_and_unloads_it_at_its_end() {
    let rig = Rig::new(Keep::AtOnce);
    let hold = rig.holder.hold();
    assert_eq!(rig.loads(), 0, "a hold loads nothing by itself");
    for _ in 0..3 {
        assert_eq!(rig.use_it(), Ok("m"));
        assert_eq!(rig.loaded(), Some("m"), "kept between the uses");
    }
    assert_eq!((rig.loads(), rig.drops()), (1, 0));
    drop(hold);
    assert_eq!(rig.loaded(), None, "unloaded at the end of the hold");
    assert_eq!((rig.loads(), rig.drops()), (1, 1));
    drop(rig.holder.hold());
    assert_eq!(
        (rig.loads(), rig.drops()),
        (1, 1),
        "an empty hold changes nothing"
    );
    assert_eq!(rig.use_it(), Ok("m"));
    assert_eq!((rig.loads(), rig.drops()), (2, 2), "at once again after it");
}

#[test]
fn the_idle_time_stands_still_under_a_hold_and_counts_from_its_end() {
    let rig = Rig::new(Keep::FiveMinutes);
    let hold = rig.holder.hold();
    rig.use_it().unwrap();
    rig.clock.advance(IDLE_MS * 2);
    rig.holder.expire();
    assert_eq!(rig.loaded(), Some("m"), "held past the idle time");
    drop(hold);
    rig.clock.advance(IDLE_MS - 1);
    rig.holder.expire();
    assert_eq!(
        rig.loaded(),
        Some("m"),
        "just before the limit after the hold"
    );
    rig.clock.advance(1);
    wait_for("the unloading thread", || rig.loaded().is_none());
    assert_eq!(rig.drops(), 1);
}

#[test]
fn two_holds_end_at_the_last_one() {
    let rig = Rig::new(Keep::AtOnce);
    let (first, second) = (rig.holder.hold(), rig.holder.hold());
    rig.use_it().unwrap();
    drop(first);
    assert_eq!(rig.loaded(), Some("m"));
    drop(second);
    assert_eq!(rig.loaded(), None);
}

#[test]
fn a_hold_ending_during_a_use_unloads_at_the_uses_end() {
    let rig = Arc::new(Rig::new(Keep::AtOnce));
    let hold = rig.holder.hold();
    let (user, starts, pass) = rig.gated_use();
    starts.recv().unwrap();
    drop(hold);
    assert_eq!(rig.loaded(), Some("m"), "not under the use");
    pass.send(()).unwrap();
    assert_eq!(user.join().unwrap(), Ok("m"));
    assert_eq!(rig.loaded(), None);
    assert_eq!((rig.loads(), rig.drops()), (1, 1));
}

#[test]
fn a_removal_under_a_hold_unloads_and_the_next_use_loads_again() {
    let rig = Rig::new(Keep::AtOnce);
    let hold = rig.holder.hold();
    rig.use_it().unwrap();
    rig.holder.without(|_| true, &mut || {});
    assert_eq!(
        (rig.loaded(), rig.drops()),
        (None, 1),
        "the hold does not block it"
    );
    rig.use_it().unwrap();
    assert_eq!(rig.loads(), 2);
    drop(hold);
    assert_eq!((rig.loaded(), rig.drops()), (None, 2));
}

#[test]
fn a_hold_ends_on_an_unwind_too() {
    let rig = Rig::new(Keep::AtOnce);
    let panicked = catch_unwind(AssertUnwindSafe(|| {
        let _hold = rig.holder.hold();
        rig.use_it().unwrap();
        panic!("the user broke");
    }));
    assert!(panicked.is_err());
    assert_eq!((rig.loaded(), rig.drops()), (None, 1));
}

mod budget;
