use super::*;
use crate::budget::{Budget, NoRoom};

fn budget(limit: u64) -> Arc<Budget> {
    Arc::new(Budget::new(limit))
}

fn refusal(needs: u64, busy: u64) -> Result<&'static str, String> {
    Err(NoRoom { needs, busy }.to_string())
}

impl Rig {
    /// A holder in `budget` whose model "m" takes `bytes`.
    fn sharing(budget: &Arc<Budget>, bytes: u64, keep: Keep) -> Self {
        let clock = Arc::new(HandClock::default());
        let script = Arc::new(Script::default());
        lock(&script.sizes).push(("m", bytes));
        let holder = Holder::start_sharing(
            Scripted(script.clone()),
            clock.clone(),
            "test-holder",
            budget,
            |no_room| no_room.to_string(),
        )
        .unwrap();
        holder.configure("m", keep);
        Self {
            clock,
            script,
            holder,
        }
    }
}

#[test]
fn the_reason_names_both_sizes_in_megabytes_rounded_up() {
    let reason = NoRoom {
        needs: 4_300_000_000,
        busy: 2_100_000_001,
    };
    assert_eq!(
        reason.to_string(),
        "not enough memory: needs 4300 MB, 2101 MB in use by busy models"
    );
    assert_eq!(
        NoRoom { needs: 0, busy: 1 }.to_string(),
        "not enough memory: needs 0 MB, 1 MB in use by busy models"
    );
    for (bytes, mb) in [
        (0, 0),
        (1, 1),
        (999_999, 1),
        (1_000_000, 1),
        (1_000_001, 2),
        (u64::MAX, u64::MAX.div_ceil(1_000_000)),
    ] {
        let reason = NoRoom {
            needs: bytes,
            busy: bytes,
        };
        assert_eq!((reason.needs_mb(), reason.busy_mb()), (mb, mb), "{bytes}");
    }
}

#[test]
fn a_model_that_fits_exactly_at_the_limit_loads_beside_the_other() {
    let budget = budget(100);
    let first = Rig::sharing(&budget, 60, Keep::FiveMinutes);
    let second = Rig::sharing(&budget, 40, Keep::FiveMinutes);
    assert_eq!(budget.in_use(), 0, "nothing before the first use");
    first.use_it().unwrap();
    assert_eq!(second.use_it(), Ok("m"));
    assert_eq!((first.loaded(), second.loaded()), (Some("m"), Some("m")));
    assert_eq!(budget.in_use(), 100);
    assert_eq!(first.drops(), 0);
}

#[test]
fn one_byte_over_the_limit_unloads_the_idle_other() {
    let budget = budget(100);
    let first = Rig::sharing(&budget, 60, Keep::WhileRunning);
    let second = Rig::sharing(&budget, 41, Keep::WhileRunning);
    first.use_it().unwrap();
    assert_eq!(second.use_it(), Ok("m"));
    assert_eq!(first.loaded(), None, "kept forever, but idle");
    assert_eq!(first.drops(), 1);
    assert_eq!(budget.in_use(), 41);
}

#[test]
fn the_least_recently_used_idle_model_goes_first_and_comes_back_on_its_next_use() {
    let budget = budget(100);
    let [a, b, c] = [(); 3].map(|()| Rig::sharing(&budget, 40, Keep::WhileRunning));
    a.use_it().unwrap();
    b.use_it().unwrap();
    a.use_it().unwrap();
    c.use_it().unwrap();
    assert_eq!(
        (a.loaded(), b.loaded(), c.loaded()),
        (Some("m"), None, Some("m")),
        "b was used longest ago"
    );
    assert_eq!(b.use_it(), Ok("m"), "loads again after it was pushed out");
    assert_eq!(
        (a.loaded(), b.loaded(), c.loaded()),
        (None, Some("m"), Some("m"))
    );
    assert_eq!((b.loads(), b.drops()), (2, 1));
    assert_eq!(budget.in_use(), 80);
}

#[test]
fn a_busy_model_stays_and_the_other_is_refused_with_the_reason() {
    let budget = budget(100);
    let busy = Arc::new(Rig::sharing(&budget, 60, Keep::FiveMinutes));
    let other = Rig::sharing(&budget, 50, Keep::FiveMinutes);
    let (user, starts, pass) = busy.gated_use();
    starts.recv().unwrap();
    assert_eq!(other.use_it(), refusal(50, 60));
    assert_eq!(busy.loaded(), Some("m"), "not pulled away under its use");
    assert_eq!(other.holder.state(), Held::default());
    assert_eq!((other.loads(), budget.in_use()), (0, 60));
    pass.send(()).unwrap();
    assert_eq!(user.join().unwrap(), Ok("m"));
    assert_eq!(other.use_it(), Ok("m"), "idle now: unloaded for it");
    assert_eq!((busy.loaded(), busy.drops()), (None, 1));
    assert_eq!(budget.in_use(), 50);
}

#[test]
fn a_use_cancelled_while_it_waits_leaves_the_holder_idle_after_the_running_one() {
    let budget = budget(100);
    let busy = Arc::new(Rig::sharing(&budget, 60, Keep::FiveMinutes));
    let other = Rig::sharing(&budget, 50, Keep::FiveMinutes);
    let (user, starts, pass) = busy.gated_use();
    starts.recv().unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let waiting = busy.cancellable_use(&cancel);
    wait_for("the second use to wait", || busy.uses() == 2);
    cancel.store(true, Ordering::SeqCst);
    let (ran, _) = waiting.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(ran, Err("cancelled".into()));
    assert!(busy.holder.in_use(), "the first use still runs");
    assert_eq!(other.use_it(), refusal(50, 60));
    pass.send(()).unwrap();
    assert_eq!(user.join().unwrap(), Ok("m"));
    assert!(!busy.holder.in_use(), "the cancelled use is not counted");
    assert_eq!(other.use_it(), Ok("m"), "idle now: unloaded for it");
    assert_eq!((busy.loaded(), busy.drops()), (None, 1));
    assert_eq!(budget.in_use(), 50);
}

#[test]
fn a_model_still_loading_counts_and_is_not_unloaded() {
    let budget = budget(100);
    let loading = Arc::new(Rig::sharing(&budget, 60, Keep::FiveMinutes));
    let other = Rig::sharing(&budget, 50, Keep::FiveMinutes);
    let (gate, reached, pass) = Gate::new();
    *lock(&loading.script.load_gate) = Some(gate);
    let user = {
        let loading = loading.clone();
        thread::spawn(move || loading.use_it())
    };
    reached.recv().unwrap();
    assert_eq!(budget.in_use(), 60, "booked before the load ends");
    assert_eq!(other.use_it(), refusal(50, 60));
    pass.send(()).unwrap();
    assert_eq!(user.join().unwrap(), Ok("m"));
    assert_eq!(loading.loaded(), Some("m"));
}

#[test]
fn a_lone_model_larger_than_the_limit_loads_and_only_a_busy_other_stops_it() {
    let budget = budget(100);
    let big = Rig::sharing(&budget, 500, Keep::WhileRunning);
    let small = Arc::new(Rig::sharing(&budget, 30, Keep::WhileRunning));
    assert_eq!(big.use_it(), Ok("m"), "alone");
    assert_eq!(budget.in_use(), 500);
    assert_eq!(small.use_it(), Ok("m"));
    assert_eq!(big.loaded(), None, "idle: unloaded for the small one");
    assert_eq!(big.use_it(), Ok("m"), "alone again after the idle one goes");
    assert_eq!(small.loaded(), None);
    small.use_it().unwrap();
    let (user, starts, pass) = small.gated_use();
    starts.recv().unwrap();
    assert_eq!(big.use_it(), refusal(500, 30));
    pass.send(()).unwrap();
    user.join().unwrap().unwrap();
    assert_eq!(budget.in_use(), 30);
}

#[test]
fn the_bytes_leave_the_budget_on_every_unload() {
    let budget = budget(100);
    let rig = Rig::sharing(&budget, 70, Keep::FiveMinutes);
    lock(&rig.script.sizes).push(("n", 30));
    let loaded = |why: &str| assert_eq!(budget.in_use(), 70, "loaded before {why}");
    let freed = |why: &str| assert_eq!(budget.in_use(), 0, "freed by {why}");

    rig.use_it().unwrap();
    loaded("the idle time");
    rig.clock.advance(IDLE_MS);
    wait_for("the idle unload", || rig.loaded().is_none());
    freed("the idle time");

    rig.holder.configure("m", Keep::AtOnce);
    rig.use_it().unwrap();
    freed("keep at once");

    rig.holder.configure("m", Keep::WhileRunning);
    rig.use_it().unwrap();
    loaded("a removal");
    rig.holder.without(|key| *key == "m", &mut || {});
    freed("a removal");

    rig.use_it().unwrap();
    rig.holder.configure("n", Keep::WhileRunning);
    freed("another key");
    assert_eq!(rig.use_it(), Ok("n"));
    assert_eq!(budget.in_use(), 30, "the new key's size, not both");
    rig.holder.configure("m", Keep::WhileRunning);
    freed("another key back");

    rig.holder
        .run(&AtomicBool::new(false), |model| {
            model.alive.store(false, Ordering::SeqCst);
            Ok(())
        })
        .unwrap();
    freed("a model that died");

    lock(&rig.script.load_failures).push_back("bad file".into());
    assert_eq!(rig.use_it(), Err("bad file".into()));
    freed("a failed load");

    rig.use_it().unwrap();
    let panicked = catch_unwind(AssertUnwindSafe(|| {
        rig.holder
            .run(&AtomicBool::new(false), |_| -> Result<(), String> {
                panic!("the engine broke")
            })
    }));
    assert!(panicked.is_err());
    freed("a panic in the work");

    rig.script.panic_on_load.store(true, Ordering::SeqCst);
    assert!(catch_unwind(AssertUnwindSafe(|| rig.use_it())).is_err());
    freed("a panic in the load");

    let cancel = Arc::new(AtomicBool::new(false));
    *lock(&rig.script.cancel_on_load) = Some(cancel.clone());
    assert_eq!(rig.holder.run(&cancel, |_| Ok(())), Err("cancelled".into()));
    assert_eq!(
        budget.in_use(),
        70,
        "a cancelled use keeps the model it loaded"
    );
    assert_eq!(rig.loads(), rig.drops() + 1);
}

#[test]
fn a_dropped_holder_leaves_the_budget_and_frees_its_model() {
    let budget = budget(100);
    let gone = Rig::sharing(&budget, 70, Keep::WhileRunning);
    let stays = Rig::sharing(&budget, 70, Keep::WhileRunning);
    gone.use_it().unwrap();
    let script = gone.script.clone();
    drop(gone);
    wait_for("the model to drop", || {
        script.drops.load(Ordering::SeqCst) == 1
    });
    assert_eq!(budget.in_use(), 0);
    assert_eq!(stays.use_it(), Ok("m"));
    assert_eq!(budget.in_use(), 70);
}

#[test]
fn a_model_of_zero_bytes_always_fits_and_unloads_nothing() {
    let budget = budget(100);
    let full = Rig::sharing(&budget, 100, Keep::WhileRunning);
    let empty = Rig::sharing(&budget, 0, Keep::WhileRunning);
    full.use_it().unwrap();
    assert_eq!(empty.use_it(), Ok("m"));
    assert_eq!((full.loaded(), full.drops()), (Some("m"), 0));
    assert_eq!(budget.in_use(), 100);
}

#[test]
fn a_limit_of_zero_keeps_one_model_at_a_time_and_zero_byte_ones_beside_it() {
    let budget = budget(0);
    let [a, b] = [(); 2].map(|()| Rig::sharing(&budget, 10, Keep::WhileRunning));
    let empty = Rig::sharing(&budget, 0, Keep::WhileRunning);
    assert_eq!(a.use_it(), Ok("m"));
    assert_eq!(b.use_it(), Ok("m"));
    assert_eq!(a.loaded(), None);
    assert_eq!(empty.use_it(), Ok("m"));
    assert_eq!(b.loaded(), Some("m"), "zero bytes push nothing out");
    assert_eq!(a.use_it(), Ok("m"));
    assert_eq!(
        (b.loaded(), empty.loaded()),
        (None, Some("m")),
        "the zero-byte model is never in the way"
    );
    assert_eq!(budget.in_use(), 10);
}

#[test]
fn one_model_counts_once_however_many_uses_share_it() {
    let budget = budget(100);
    let rig = Arc::new(Rig::sharing(&budget, 60, Keep::FiveMinutes));
    let (first, first_starts, first_pass) = rig.gated_use();
    first_starts.recv().unwrap();
    let (second, second_starts, second_pass) = rig.gated_use();
    wait_for("the second use to wait", || rig.uses() == 2);
    assert_eq!(budget.in_use(), 60);
    first_pass.send(()).unwrap();
    second_starts.recv().unwrap();
    assert_eq!(budget.in_use(), 60);
    second_pass.send(()).unwrap();
    assert_eq!(first.join().unwrap(), Ok("m"));
    assert_eq!(second.join().unwrap(), Ok("m"));
    assert_eq!((rig.loads(), budget.in_use()), (1, 60));
}

#[test]
fn two_holders_loading_against_each_other_from_threads_never_deadlock() {
    let budget = budget(100);
    let rigs = [
        Arc::new(Rig::sharing(&budget, 60, Keep::FiveMinutes)),
        Arc::new(Rig::sharing(&budget, 60, Keep::AtOnce)),
    ];
    let over = Arc::new(AtomicBool::new(false));
    let (done, finished) = mpsc::channel();
    let threads = 8;
    for thread in 0..threads {
        let (rigs, budget, over, done) = (rigs.clone(), budget.clone(), over.clone(), done.clone());
        thread::spawn(move || {
            let mut served = 0;
            for round in 0..200 {
                let rig = &rigs[(thread + round) % 2];
                if round % 25 == 0 {
                    rig.clock.advance(IDLE_MS);
                }
                let result = rig.holder.run(&AtomicBool::new(false), |model| {
                    if budget.in_use() > 100 {
                        over.store(true, Ordering::SeqCst);
                    }
                    Ok(model.key)
                });
                match result {
                    Ok(_) => served += 1,
                    Err(reason) => assert_eq!(Err(reason), refusal(60, 60)),
                }
            }
            done.send(served).unwrap();
        });
    }
    let mut served = 0;
    for _ in 0..threads {
        served += finished
            .recv_timeout(Duration::from_secs(30))
            .expect("a holder thread is stuck: deadlock");
    }
    assert!(served > 0);
    assert!(!over.load(Ordering::SeqCst), "the limit was passed");
    wait_for("an idle unload still running to end", || {
        let held: u64 = rigs.iter().map(|rig| rig.loaded().map_or(0, |_| 60)).sum();
        budget.in_use() == held
            && rigs
                .iter()
                .all(|rig| rig.loads() - rig.drops() == usize::from(rig.loaded().is_some()))
    });
    assert!(budget.in_use() <= 100);
}

#[test]
fn a_holder_without_a_budget_ignores_the_sizes() {
    let rigs = [(); 2].map(|()| Rig::new(Keep::WhileRunning));
    for rig in &rigs {
        lock(&rig.script.sizes).push(("m", u64::MAX));
        assert_eq!(rig.use_it(), Ok("m"));
    }
    for rig in &rigs {
        assert_eq!((rig.loaded(), rig.drops()), (Some("m"), 0));
    }
}

#[test]
fn a_removal_holding_the_turn_is_waited_for_and_the_load_goes_on_after_it() {
    let budget = budget(100);
    let held = Arc::new(Rig::sharing(&budget, 90, Keep::WhileRunning));
    let loader = Arc::new(Rig::sharing(&budget, 50, Keep::WhileRunning));
    held.use_it().unwrap();
    let (gate, inside, pass) = Gate::new();
    let removal = {
        let held = held.clone();
        thread::spawn(move || held.holder.without(|_| false, &mut || gate.reach()))
    };
    inside.recv().unwrap();
    let user = {
        let loader = loader.clone();
        thread::spawn(move || loader.use_it())
    };
    wait_for("the load to wait", || budget.waits() >= 1);
    assert!(!user.is_finished(), "waits for the removal, not refused");
    assert_eq!(held.loaded(), Some("m"));
    pass.send(()).unwrap();
    removal.join().unwrap();
    assert_eq!(user.join().unwrap(), Ok("m"));
    assert_eq!((held.loaded(), budget.in_use()), (None, 50));
}

#[test]
fn an_unload_under_way_is_waited_for_and_the_load_goes_on_after_it() {
    let budget = budget(100);
    let held = Arc::new(Rig::sharing(&budget, 90, Keep::WhileRunning));
    let loader = Arc::new(Rig::sharing(&budget, 50, Keep::WhileRunning));
    held.use_it().unwrap();
    let (gate, dropping, pass) = Gate::new();
    *lock(&held.script.drop_gate) = Some(gate);
    let choice = {
        let held = held.clone();
        thread::spawn(move || held.holder.configure("n", Keep::WhileRunning))
    };
    dropping.recv().unwrap();
    let user = {
        let loader = loader.clone();
        thread::spawn(move || loader.use_it())
    };
    wait_for("the load to wait", || budget.waits() >= 1);
    assert!(!user.is_finished(), "waits for the unload, not refused");
    assert_eq!(budget.in_use(), 90, "the model is not freed yet");
    *lock(&held.script.drop_gate) = None;
    pass.send(()).unwrap();
    choice.join().unwrap();
    assert_eq!(user.join().unwrap(), Ok("m"));
    assert_eq!(budget.in_use(), 50);
}

#[test]
fn two_loads_at_once_that_fit_once_the_idle_model_goes_both_load() {
    for _ in 0..20 {
        let budget = budget(100);
        let idle = Rig::sharing(&budget, 90, Keep::WhileRunning);
        idle.use_it().unwrap();
        let start = Arc::new(std::sync::Barrier::new(2));
        let (rigs, users): (Vec<_>, Vec<_>) = (0..2)
            .map(|_| {
                let rig = Arc::new(Rig::sharing(&budget, 50, Keep::WhileRunning));
                let start = start.clone();
                let user = {
                    let rig = rig.clone();
                    thread::spawn(move || {
                        start.wait();
                        rig.use_it()
                    })
                };
                (rig, user)
            })
            .unzip();
        for user in users {
            assert_eq!(user.join().unwrap(), Ok("m"));
        }
        for rig in &rigs {
            assert_eq!(rig.loaded(), Some("m"));
        }
        assert_eq!((idle.loaded(), budget.in_use()), (None, 100));
    }
}

#[test]
fn a_load_that_cannot_fit_even_without_the_idle_models_unloads_nothing() {
    let budget = budget(100);
    let idle = Rig::sharing(&budget, 50, Keep::WhileRunning);
    let busy = Arc::new(Rig::sharing(&budget, 50, Keep::WhileRunning));
    let other = Rig::sharing(&budget, 60, Keep::WhileRunning);
    idle.use_it().unwrap();
    let (user, starts, pass) = busy.gated_use();
    starts.recv().unwrap();
    assert_eq!(other.use_it(), refusal(60, 50));
    assert_eq!((idle.loaded(), idle.drops()), (Some("m"), 0), "kept");
    pass.send(()).unwrap();
    user.join().unwrap().unwrap();
    assert_eq!(budget.in_use(), 100);
}

#[test]
fn a_hold_longer_than_the_wait_ends_in_a_refusal() {
    let wait = Duration::from_millis(50);
    let budget = Arc::new(Budget::with_wait(100, wait));
    let held = Arc::new(Rig::sharing(&budget, 90, Keep::WhileRunning));
    let loader = Rig::sharing(&budget, 50, Keep::WhileRunning);
    held.use_it().unwrap();
    let (gate, inside, pass) = Gate::new();
    let removal = {
        let held = held.clone();
        thread::spawn(move || held.holder.without(|_| false, &mut || gate.reach()))
    };
    inside.recv().unwrap();
    let asked = Instant::now();
    assert_eq!(
        loader.use_it(),
        refusal(50, 90),
        "the held model counts at the end"
    );
    assert!(asked.elapsed() >= wait, "refused before the wait was over");
    assert!(budget.waits() >= 1);
    assert_eq!(held.loaded(), Some("m"));
    pass.send(()).unwrap();
    removal.join().unwrap();
    assert_eq!(loader.use_it(), Ok("m"), "loads once the hold ends");
}

#[test]
fn the_holder_unloaded_for_another_tells_its_change_once() {
    let budget = budget(100);
    let pushed = Rig::sharing(&budget, 90, Keep::WhileRunning);
    let loader = Rig::sharing(&budget, 50, Keep::WhileRunning);
    pushed.use_it().unwrap();
    let changes = Arc::new(AtomicUsize::new(0));
    let counted = changes.clone();
    pushed.holder.on_change(Box::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    }));
    assert_eq!(loader.use_it(), Ok("m"));
    assert_eq!(pushed.loaded(), None);
    assert_eq!(changes.load(Ordering::SeqCst), 1);
}

#[test]
fn a_holder_being_dropped_is_waited_for_not_counted_busy() {
    let budget = budget(100);
    let dropped = Rig::sharing(&budget, 90, Keep::WhileRunning);
    let loader = Arc::new(Rig::sharing(&budget, 50, Keep::WhileRunning));
    dropped.use_it().unwrap();
    let (gate, dropping, pass) = Gate::new();
    *lock(&dropped.script.drop_gate) = Some(gate);
    let script = dropped.script.clone();
    let dropper = thread::spawn(move || drop(dropped));
    dropping.recv().unwrap();
    let user = {
        let loader = loader.clone();
        thread::spawn(move || loader.use_it())
    };
    wait_for("the load to wait", || budget.waits() >= 1);
    assert!(!user.is_finished(), "waits for the drop, not refused");
    *lock(&script.drop_gate) = None;
    pass.send(()).unwrap();
    dropper.join().unwrap();
    assert_eq!(user.join().unwrap(), Ok("m"));
    assert_eq!(budget.in_use(), 50);
}

#[test]
fn a_use_past_its_work_is_waited_for_not_counted_busy() {
    let budget = budget(100);
    let ending = Arc::new(Rig::sharing(&budget, 90, Keep::AtOnce));
    let loader = Arc::new(Rig::sharing(&budget, 50, Keep::WhileRunning));
    let (gate, dropping, pass) = Gate::new();
    *lock(&ending.script.drop_gate) = Some(gate);
    let first = {
        let ending = ending.clone();
        thread::spawn(move || ending.use_it())
    };
    dropping.recv().unwrap();
    assert_eq!(ending.uses(), 1, "the use has not ended yet");
    let user = {
        let loader = loader.clone();
        thread::spawn(move || loader.use_it())
    };
    wait_for("the load to wait", || budget.waits() >= 1);
    assert!(!user.is_finished(), "waits for the unload after the use");
    *lock(&ending.script.drop_gate) = None;
    pass.send(()).unwrap();
    assert_eq!(first.join().unwrap(), Ok("m"));
    assert_eq!(user.join().unwrap(), Ok("m"));
    assert_eq!(budget.in_use(), 50);
}

#[test]
fn uses_one_after_another_are_never_refused_while_short_holds_come_and_go() {
    let budget = budget(100);
    let rigs = [(); 2].map(|()| Arc::new(Rig::sharing(&budget, 60, Keep::FiveMinutes)));
    let stop = Arc::new(AtomicBool::new(false));
    let pokers: Vec<_> = (0..3)
        .map(|poker| {
            let (rigs, stop) = (rigs.clone(), stop.clone());
            thread::spawn(move || {
                let mut round = 0usize;
                while !stop.load(Ordering::SeqCst) {
                    let rig = &rigs[(poker + round) % 2];
                    match round % 4 {
                        0 => rig.holder.without(|_| false, &mut || {}),
                        1 => rig.holder.configure("m", Keep::FiveMinutes),
                        2 => rig.holder.expire(),
                        _ => rig.clock.advance(IDLE_MS),
                    }
                    round += 1;
                    thread::sleep(Duration::from_micros(200));
                }
            })
        })
        .collect();
    let (done, finished) = mpsc::channel();
    {
        let (rigs, budget) = (rigs.clone(), budget.clone());
        thread::spawn(move || {
            for round in 0..300 {
                let result = rigs[round % 2]
                    .holder
                    .run(&AtomicBool::new(false), |model| {
                        assert!(budget.in_use() <= 100, "the limit was passed");
                        Ok(model.key)
                    });
                assert_eq!(result, Ok("m"), "round {round}");
            }
            done.send(()).unwrap();
        });
    }
    let ended = finished.recv_timeout(Duration::from_secs(30));
    stop.store(true, Ordering::SeqCst);
    for poker in pokers {
        poker.join().unwrap();
    }
    ended.expect("the uses did not all end well in time");
}

#[test]
fn an_idle_model_held_for_a_moment_is_passed_over_for_another_idle_one() {
    let budget = budget(100);
    let older = Arc::new(Rig::sharing(&budget, 50, Keep::WhileRunning));
    let newer = Rig::sharing(&budget, 50, Keep::WhileRunning);
    let loader = Rig::sharing(&budget, 50, Keep::WhileRunning);
    older.use_it().unwrap();
    newer.use_it().unwrap();
    let (gate, inside, pass) = Gate::new();
    let removal = {
        let older = older.clone();
        thread::spawn(move || older.holder.without(|_| false, &mut || gate.reach()))
    };
    inside.recv().unwrap();
    assert_eq!(loader.use_it(), Ok("m"));
    assert_eq!((older.loaded(), newer.loaded()), (Some("m"), None));
    assert_eq!(budget.waits(), 0, "no wait for the held one");
    pass.send(()).unwrap();
    removal.join().unwrap();
    assert_eq!(budget.in_use(), 100);
}

#[test]
fn a_slow_unload_does_not_use_up_the_wait_and_every_idle_model_is_tried() {
    let wait = Duration::from_millis(20);
    let budget = Arc::new(Budget::with_wait(100, wait));
    let slow = Rig::sharing(&budget, 50, Keep::WhileRunning);
    let next = Rig::sharing(&budget, 50, Keep::WhileRunning);
    let loader = Arc::new(Rig::sharing(&budget, 100, Keep::WhileRunning));
    slow.use_it().unwrap();
    next.use_it().unwrap();
    let (gate, dropping, pass) = Gate::new();
    *lock(&slow.script.drop_gate) = Some(gate);
    let user = {
        let loader = loader.clone();
        thread::spawn(move || loader.use_it())
    };
    dropping.recv().unwrap();
    thread::sleep(wait * 3);
    *lock(&slow.script.drop_gate) = None;
    pass.send(()).unwrap();
    assert_eq!(user.join().unwrap(), Ok("m"));
    assert_eq!((slow.loaded(), slow.drops()), (None, 1));
    assert_eq!((next.loaded(), next.drops()), (None, 1));
    assert_eq!((budget.in_use(), budget.waits()), (100, 0));
}

#[test]
fn a_use_whose_model_died_is_waited_for_not_counted_busy() {
    let budget = budget(100);
    let dying = Arc::new(Rig::sharing(&budget, 90, Keep::WhileRunning));
    let loader = Arc::new(Rig::sharing(&budget, 50, Keep::WhileRunning));
    dying.use_it().unwrap();
    let (gate, dropping, pass) = Gate::new();
    *lock(&dying.script.drop_gate) = Some(gate);
    let first = {
        let dying = dying.clone();
        thread::spawn(move || {
            dying.holder.run(&AtomicBool::new(false), |model| {
                model.alive.store(false, Ordering::SeqCst);
                Ok(())
            })
        })
    };
    dropping.recv().unwrap();
    assert_eq!(dying.uses(), 1, "the use has not ended yet");
    let user = {
        let loader = loader.clone();
        thread::spawn(move || loader.use_it())
    };
    wait_for("the load to wait", || budget.waits() >= 1);
    assert!(!user.is_finished(), "waits for the dead model's unload");
    *lock(&dying.script.drop_gate) = None;
    pass.send(()).unwrap();
    assert_eq!(first.join().unwrap(), Ok(()));
    assert_eq!(user.join().unwrap(), Ok("m"));
    assert_eq!(budget.in_use(), 50);
}

#[test]
fn a_model_whose_drop_panics_in_the_holder_drop_still_leaves_the_budget() {
    let budget = budget(100);
    let broken = Rig::sharing(&budget, 90, Keep::WhileRunning);
    let loader = Rig::sharing(&budget, 50, Keep::WhileRunning);
    broken.use_it().unwrap();
    broken.script.panic_on_drop.store(true, Ordering::SeqCst);
    assert!(catch_unwind(AssertUnwindSafe(|| drop(broken))).is_err());
    assert_eq!(budget.in_use(), 0);
    assert_eq!(loader.use_it(), Ok("m"));
    assert_eq!(budget.waits(), 0, "not delayed");
}

#[test]
fn a_model_whose_drop_panics_in_the_idle_unload_still_leaves_the_budget() {
    let budget = budget(100);
    let broken = Rig::sharing(&budget, 90, Keep::FiveMinutes);
    let loader = Rig::sharing(&budget, 50, Keep::WhileRunning);
    broken.use_it().unwrap();
    broken.script.panic_on_drop.store(true, Ordering::SeqCst);
    broken.clock.advance(IDLE_MS);
    wait_for("the idle unload", || budget.in_use() == 0);
    assert_eq!(broken.drops(), 1);
    assert_eq!(loader.use_it(), Ok("m"));
    assert_eq!(budget.waits(), 0, "not delayed");
}

#[test]
fn a_model_whose_drop_panics_in_a_hand_back_wakes_the_waiting_load() {
    let budget = budget(100);
    let broken = Arc::new(Rig::sharing(&budget, 90, Keep::WhileRunning));
    let loader = Arc::new(Rig::sharing(&budget, 50, Keep::WhileRunning));
    broken.use_it().unwrap();
    let (gate, dropping, pass) = Gate::new();
    *lock(&broken.script.drop_gate) = Some(gate);
    broken.script.panic_on_drop.store(true, Ordering::SeqCst);
    let choice = {
        let broken = broken.clone();
        thread::spawn(move || {
            catch_unwind(AssertUnwindSafe(|| {
                broken.holder.configure("n", Keep::WhileRunning)
            }))
            .is_err()
        })
    };
    dropping.recv().unwrap();
    let user = {
        let loader = loader.clone();
        thread::spawn(move || loader.use_it())
    };
    wait_for("the load to wait", || budget.waits() >= 1);
    *lock(&broken.script.drop_gate) = None;
    pass.send(()).unwrap();
    assert!(choice.join().unwrap(), "the panic goes on to the caller");
    let woken = Instant::now();
    assert_eq!(user.join().unwrap(), Ok("m"));
    assert!(
        woken.elapsed() < Duration::from_secs(5),
        "woken, not timed out"
    );
    assert_eq!(budget.in_use(), 50);
}

#[test]
fn a_held_model_counts_as_in_use_between_its_uses_and_is_free_after_the_hold() {
    let budget = budget(100);
    let held = Rig::sharing(&budget, 60, Keep::WhileRunning);
    let other = Rig::sharing(&budget, 50, Keep::FiveMinutes);
    let hold = held.holder.hold();
    held.use_it().unwrap();
    assert_eq!(
        other.use_it(),
        refusal(50, 60),
        "no use runs, but a hold is on"
    );
    assert_eq!((held.loaded(), held.drops()), (Some("m"), 0));
    drop(hold);
    assert_eq!(held.loaded(), Some("m"), "kept while running");
    assert_eq!(other.use_it(), Ok("m"), "idle now: unloaded for it");
    assert_eq!((held.loaded(), held.drops()), (None, 1));
    assert_eq!(budget.in_use(), 50);
}
