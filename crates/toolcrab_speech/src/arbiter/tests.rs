use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use super::*;

type Log = Arc<Mutex<Vec<String>>>;

/// A sound that logs its stop (its drop), after running `on_stop`.
struct Sound {
    name: &'static str,
    log: Log,
    on_stop: Option<Box<dyn FnOnce() + Send>>,
}

impl Drop for Sound {
    fn drop(&mut self) {
        if let Some(f) = self.on_stop.take() {
            f();
        }
        self.log.lock().unwrap().push(format!("stop {}", self.name));
    }
}

fn sound(name: &'static str, log: &Log) -> Sound {
    Sound {
        name,
        log: log.clone(),
        on_stop: None,
    }
}

/// Takes the floor for `name`, logging its start (inside `take`) or its refusal.
fn take(arbiter: &Arbiter, log: &Log, voice: Voice, name: &'static str) -> Option<Floor<Sound>> {
    let taken = arbiter.take(voice, || {
        log.lock().unwrap().push(format!("start {name}"));
        Ok::<_, ()>(sound(name, log))
    });
    match taken {
        Ok(floor) => Some(floor),
        Err(refused) => {
            assert_eq!(refused, Refused::Recording);
            log.lock().unwrap().push(format!("refused {name}"));
            None
        }
    }
}

fn drain(log: &Log) -> Vec<String> {
    std::mem::take(&mut *log.lock().unwrap())
}

#[derive(Debug, Clone, Copy)]
enum Step {
    Take(Voice, &'static str),
    /// The holder drops its floor: its sound ended by itself or it stops it.
    Release(&'static str),
    RecordOn(&'static str),
    RecordOff(&'static str),
}

use Step::*;
use Voice::{ReadAloud, Replay};

/// Each step, what it logs, and then who sounds and whether a recording is on.
type Script = &'static [(Step, &'static [&'static str], Option<Voice>, bool)];

const SCRIPTS: &[(&str, Script)] = &[
    (
        "voice A then voice B: A stops once, before B starts; A's late end frees nothing",
        &[
            (Take(Replay, "a"), &["start a"], Some(Replay), false),
            (
                Take(ReadAloud, "b"),
                &["stop a", "start b"],
                Some(ReadAloud),
                false,
            ),
            (Release("a"), &[], Some(ReadAloud), false),
            (Release("b"), &["stop b"], None, false),
        ],
    ),
    (
        "the same kind twice: the first stops",
        &[
            (Take(Replay, "a"), &["start a"], Some(Replay), false),
            (
                Take(Replay, "b"),
                &["stop a", "start b"],
                Some(Replay),
                false,
            ),
            (Release("b"), &["stop b"], None, false),
            (Release("a"), &[], None, false),
        ],
    ),
    (
        "a recording with no voice refuses a voice until it ends",
        &[
            (RecordOn("r"), &[], None, true),
            (Take(ReadAloud, "a"), &["refused a"], None, true),
            (Take(Replay, "b"), &["refused b"], None, true),
            (RecordOff("r"), &[], None, false),
            (Take(ReadAloud, "c"), &["start c"], Some(ReadAloud), false),
        ],
    ),
    (
        "a recording stops the voice; its later drop changes nothing",
        &[
            (Take(ReadAloud, "a"), &["start a"], Some(ReadAloud), false),
            (RecordOn("r"), &["stop a"], None, true),
            (Release("a"), &[], None, true),
            (RecordOff("r"), &[], None, false),
            (Take(Replay, "b"), &["start b"], Some(Replay), false),
        ],
    ),
    (
        "two recordings, the first ends first: voices wait for both",
        &[
            (RecordOn("r1"), &[], None, true),
            (RecordOn("r2"), &[], None, true),
            (RecordOff("r1"), &[], None, true),
            (Take(Replay, "a"), &["refused a"], None, true),
            (RecordOff("r2"), &[], None, false),
            (Take(Replay, "b"), &["start b"], Some(Replay), false),
        ],
    ),
    (
        "two recordings, the second ends first",
        &[
            (RecordOn("r1"), &[], None, true),
            (RecordOn("r2"), &[], None, true),
            (RecordOff("r2"), &[], None, true),
            (Take(ReadAloud, "a"), &["refused a"], None, true),
            (RecordOff("r1"), &[], None, false),
            (Take(ReadAloud, "b"), &["start b"], Some(ReadAloud), false),
        ],
    ),
    (
        "a voice that ended is not stopped again by a recording or a new voice",
        &[
            (Take(Replay, "a"), &["start a"], Some(Replay), false),
            (Release("a"), &["stop a"], None, false),
            (RecordOn("r"), &[], None, true),
            (RecordOff("r"), &[], None, false),
            (Take(ReadAloud, "b"), &["start b"], Some(ReadAloud), false),
            (Release("b"), &["stop b"], None, false),
        ],
    ),
    (
        "a voice stopped by a newer one and then by its holder stops once",
        &[
            (Take(ReadAloud, "a"), &["start a"], Some(ReadAloud), false),
            (
                Take(Replay, "b"),
                &["stop a", "start b"],
                Some(Replay),
                false,
            ),
            (Release("a"), &[], Some(Replay), false),
            (RecordOn("r"), &["stop b"], None, true),
            (Release("b"), &[], None, true),
            (RecordOff("r"), &[], None, false),
        ],
    ),
];

#[test]
fn the_rules_step_by_step() {
    for (name, script) in SCRIPTS {
        let (arbiter, log) = (Arbiter::default(), Log::default());
        let mut floors = HashMap::new();
        let mut recordings = HashMap::new();
        for (i, &(step, logged, sounding, recording)) in script.iter().enumerate() {
            match step {
                Take(voice, who) => {
                    if let Some(floor) = take(&arbiter, &log, voice, who) {
                        assert_eq!(arbiter.sounding(), Some(voice));
                        floors.insert(who, floor);
                    }
                }
                Release(who) => drop(floors.remove(who).expect("a floor taken")),
                RecordOn(who) => {
                    recordings.insert(who, arbiter.record());
                }
                RecordOff(who) => drop(recordings.remove(who).expect("a recording on")),
            }
            assert_eq!(drain(&log), *logged, "{name}, step {i}: {step:?}");
            assert_eq!(
                (arbiter.sounding(), arbiter.recording()),
                (sounding, recording),
                "{name}, step {i}: {step:?}"
            );
        }
    }
}

#[test]
fn the_sound_is_reachable_while_on_and_gone_once_another_voice_has_the_floor() {
    let (arbiter, log) = (Arbiter::default(), Log::default());
    let a = take(&arbiter, &log, Replay, "a").unwrap();
    assert!(a.is_on());
    assert_eq!(a.with(|s| s.name), Some("a"));
    let b = take(&arbiter, &log, ReadAloud, "b").unwrap();
    assert!(!a.is_on());
    assert_eq!(a.with(|s| s.name), None);
    assert_eq!(b.with(|s| s.name), Some("b"));
    b.stop();
    assert_eq!(drain(&log), ["start a", "stop a", "start b", "stop b"]);
    assert_eq!(arbiter.sounding(), None);
}

#[test]
fn a_failed_start_stops_the_old_voice_and_leaves_the_floor_free() {
    let (arbiter, log) = (Arbiter::default(), Log::default());
    let a = take(&arbiter, &log, Replay, "a").unwrap();
    let failed = arbiter.take(ReadAloud, || Err::<Sound, _>("no device"));
    assert_eq!(failed.err(), Some(Refused::Failed("no device")));
    assert_eq!(drain(&log), ["start a", "stop a"]);
    assert_eq!(arbiter.sounding(), None);
    drop(a);
    assert_eq!(drain(&log), Vec::<String>::new(), "stopped once");
    assert!(take(&arbiter, &log, Replay, "b").is_some());
}

#[test]
fn a_stop_may_call_back_into_the_arbiter_and_drop_its_own_floor() {
    let (arbiter, log) = (Arbiter::default(), Log::default());
    let own: Arc<Mutex<Option<Floor<Sound>>>> = Arc::default();
    let (seen, mine, back) = (log.clone(), own.clone(), arbiter.clone());
    let mut a = sound("a", &log);
    a.on_stop = Some(Box::new(move || {
        let state = format!("a sees {:?} {}", back.sounding(), back.recording());
        seen.lock().unwrap().push(state);
        // A player whose stop reports its end: the holder drops the old floor.
        drop(mine.lock().unwrap().take());
    }));
    *own.lock().unwrap() = Some(arbiter.take(Replay, || Ok::<_, ()>(a)).unwrap());
    let b = take(&arbiter, &log, ReadAloud, "b").unwrap();
    assert_eq!(drain(&log), ["a sees None false", "stop a", "start b"]);
    assert!(own.lock().unwrap().is_none());
    assert_eq!(
        arbiter.sounding(),
        Some(ReadAloud),
        "the old floor frees nothing"
    );

    let (seen, back) = (log.clone(), arbiter.clone());
    let mut c = sound("c", &log);
    c.on_stop = Some(Box::new(move || {
        let state = format!("c sees {:?} {}", back.sounding(), back.recording());
        seen.lock().unwrap().push(state);
    }));
    drop(b);
    let c = arbiter.take(Replay, || Ok::<_, ()>(c)).unwrap();
    let on = arbiter.record();
    assert_eq!(drain(&log), ["stop b", "c sees None true", "stop c"]);
    drop((c, on));
    assert_eq!((arbiter.sounding(), arbiter.recording()), (None, false));
}

#[test]
fn a_panicking_stop_does_not_leave_the_arbiter_stuck() {
    let (arbiter, log) = (Arbiter::default(), Log::default());
    for by_take in [true, false] {
        let mut a = sound("a", &log);
        a.on_stop = Some(Box::new(|| panic!("a stop that panics")));
        let a = arbiter.take(Replay, || Ok::<_, ()>(a)).unwrap();
        if by_take {
            let b = take(&arbiter, &log, ReadAloud, "b").unwrap();
            assert_eq!(arbiter.sounding(), Some(ReadAloud));
            drop(b);
        } else {
            let on = arbiter.record();
            assert_eq!((arbiter.sounding(), arbiter.recording()), (None, true));
            drop(on);
        }
        assert!(!a.is_on(), "by take: {by_take}");
        drop(a);
        assert_eq!(arbiter.sounding(), None, "by take: {by_take}");
        assert!(
            take(&arbiter, &log, Replay, "c").is_some(),
            "by take: {by_take}"
        );
        assert_eq!(
            arbiter.sounding(),
            None,
            "by take: {by_take}: c's floor was dropped"
        );
        drain(&log);
    }
}

#[test]
fn hush_stops_the_voice_once_and_refuses_no_voice_after() {
    let (arbiter, log) = (Arbiter::default(), Log::default());
    let (seen, back) = (log.clone(), arbiter.clone());
    let mut a = sound("a", &log);
    a.on_stop = Some(Box::new(move || {
        let state = format!("a sees {:?} {}", back.sounding(), back.recording());
        seen.lock().unwrap().push(state);
    }));
    let a = arbiter.take(Replay, || Ok::<_, ()>(a)).unwrap();
    arbiter.hush();
    assert_eq!(drain(&log), ["a sees None false", "stop a"]);
    assert!(!a.is_on());
    assert_eq!((arbiter.sounding(), arbiter.recording()), (None, false));
    drop(a);
    assert_eq!(drain(&log), Vec::<String>::new(), "stopped exactly once");

    let b = take(&arbiter, &log, ReadAloud, "b").expect("a take right after is granted");
    assert_eq!(drain(&log), ["start b"]);
    assert_eq!(arbiter.sounding(), Some(ReadAloud));
    drop(b);
}

#[test]
fn hush_with_no_voice_does_nothing_and_keeps_a_recording_on() {
    let (arbiter, log) = (Arbiter::default(), Log::default());
    arbiter.hush();
    assert_eq!((arbiter.sounding(), arbiter.recording()), (None, false));
    assert!(take(&arbiter, &log, Replay, "a").is_some());

    let on = arbiter.record();
    arbiter.hush();
    assert!(arbiter.recording(), "hush keeps the recording count");
    assert!(take(&arbiter, &log, Replay, "b").is_none());
    drop(on);
    assert!(!arbiter.recording(), "one RecordingOn, one count");
    assert_eq!(drain(&log), ["start a", "stop a", "refused b"]);
}

#[test]
fn a_sound_whose_drop_takes_the_floor_on_its_own_thread_does_not_hang() {
    let (arbiter, log) = (Arbiter::default(), Log::default());
    let (done_tx, done) = mpsc::channel();
    let (by, seen) = (arbiter.clone(), log.clone());
    thread::spawn(move || {
        let (back, inner) = (by.clone(), seen.clone());
        let next: Arc<Mutex<Option<Floor<Sound>>>> = Arc::default();
        let kept = next.clone();
        let mut a = sound("a", &seen);
        a.on_stop = Some(Box::new(move || {
            *kept.lock().unwrap() = take(&back, &inner, ReadAloud, "b");
        }));
        let a = by.take(Replay, || Ok::<_, ()>(a)).unwrap();
        drop(a);
        done_tx.send(next.lock().unwrap().take()).unwrap();
    });
    let b = done
        .recv_timeout(Duration::from_secs(5))
        .expect("the drop hung on itself")
        .expect("the drop's take was granted");
    assert_eq!(drain(&log), ["start b", "stop a"]);
    assert_eq!(
        (arbiter.sounding(), arbiter.recording()),
        (Some(ReadAloud), false),
        "the drop's voice has the floor; the old floor's release frees nothing"
    );
    assert!(b.is_on());
    drop(b);
    assert_eq!(arbiter.sounding(), None);
}

/// A floor whose sound's drop blocks on another thread until the gate is opened; the floor is
/// dropped there, and this returns once the drop has begun.
fn drop_blocked(arbiter: &Arbiter, log: &Log) -> (mpsc::Sender<()>, thread::JoinHandle<()>) {
    let (entered_tx, entered) = mpsc::channel();
    let (gate, gate_rx) = mpsc::channel::<()>();
    let mut a = sound("a", log);
    a.on_stop = Some(Box::new(move || {
        entered_tx.send(()).unwrap();
        gate_rx.recv().unwrap();
    }));
    let a = arbiter.take(Replay, || Ok::<_, ()>(a)).unwrap();
    let owner = thread::spawn(move || drop(a));
    entered.recv().unwrap();
    (gate, owner)
}

/// Waits until the other thread's call took the old voice off the floor (its stop runs).
fn until_stop_runs(arbiter: &Arbiter) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while arbiter.sounding() == Some(Replay) {
        assert!(std::time::Instant::now() < deadline, "the stop never ran");
        thread::yield_now();
    }
    // Room for a call that wrongly took the old drop as done to run ahead and log first.
    thread::sleep(Duration::from_millis(20));
}

#[test]
fn a_record_waits_for_the_drop_the_holder_has_under_way_on_another_thread() {
    let (arbiter, log) = (Arbiter::default(), Log::default());
    let (gate, owner) = drop_blocked(&arbiter, &log);
    let (by, seen) = (arbiter.clone(), log.clone());
    let recorder = thread::spawn(move || {
        let on = by.record();
        seen.lock().unwrap().push("recording on".into());
        on
    });
    until_stop_runs(&arbiter);
    gate.send(()).unwrap();
    owner.join().unwrap();
    let on = recorder.join().unwrap();
    assert_eq!(drain(&log), ["stop a", "recording on"]);
    assert_eq!((arbiter.sounding(), arbiter.recording()), (None, true));
    drop(on);
}

#[test]
fn a_take_starts_the_new_voice_only_after_the_drop_the_holder_has_under_way() {
    let (arbiter, log) = (Arbiter::default(), Log::default());
    let (gate, owner) = drop_blocked(&arbiter, &log);
    let (by, seen) = (arbiter.clone(), log.clone());
    let taker = thread::spawn(move || take(&by, &seen, ReadAloud, "b").unwrap());
    until_stop_runs(&arbiter);
    gate.send(()).unwrap();
    owner.join().unwrap();
    let b = taker.join().unwrap();
    assert_eq!(drain(&log), ["stop a", "start b"]);
    assert_eq!(
        arbiter.sounding(),
        Some(ReadAloud),
        "a's late release frees nothing"
    );
    drop(b);
}

#[test]
fn many_threads_taking_and_dropping_never_sound_two_at_once() {
    let arbiter = Arbiter::default();
    let (on, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let workers: Vec<_> = (0..4)
        .map(|n| {
            let (arbiter, on, most) = (arbiter.clone(), on.clone(), most.clone());
            thread::spawn(move || {
                let log = Log::default();
                for i in 0..300 {
                    let ended = on.clone();
                    let floor = arbiter.take(if n % 2 == 0 { Replay } else { ReadAloud }, || {
                        most.fetch_max(on.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                        let mut s = sound("s", &log);
                        s.on_stop = Some(Box::new(move || {
                            thread::yield_now();
                            ended.fetch_sub(1, Ordering::SeqCst);
                        }));
                        Ok::<_, ()>(s)
                    });
                    if i % 3 == 0 {
                        drop(arbiter.record());
                    }
                    drop(floor);
                    drain(&log);
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap();
    }
    assert_eq!(most.load(Ordering::SeqCst), 1);
    assert_eq!(on.load(Ordering::SeqCst), 0);
    assert_eq!((arbiter.sounding(), arbiter.recording()), (None, false));
}

/// `take_since` of a sound "late": whether it was granted; its floor is kept in `floors`.
fn take_since(
    arbiter: &Arbiter,
    log: &Log,
    voice: Voice,
    since: Era,
    floors: &mut Vec<Floor<Sound>>,
) -> bool {
    let taken = arbiter
        .take_since(voice, since, || true, || Ok::<_, ()>(sound("late", log)))
        .unwrap();
    taken.map(|floor| floors.push(floor)).is_some()
}

#[test]
fn a_late_voice_is_dropped_once_a_recording_began_or_another_voice_took_the_floor() {
    let arbiter = Arbiter::default();
    let log = Log::default();
    let mut floors = Vec::new();
    let quiet = arbiter.era();
    assert!(
        take_since(&arbiter, &log, ReadAloud, quiet, &mut floors),
        "nothing since"
    );

    let since = arbiter.era();
    assert!(!arbiter.overtaken(ReadAloud, since));
    drop(arbiter.record());
    assert!(!arbiter.recording());
    assert!(arbiter.overtaken(ReadAloud, since));
    assert!(
        !take_since(&arbiter, &log, ReadAloud, since, &mut floors),
        "a recording that began and ended"
    );
    assert_eq!(arbiter.sounding(), None, "the recording stopped the voice");

    let since = arbiter.era();
    let replay = take(&arbiter, &log, Replay, "replay").unwrap();
    drain(&log);
    assert!(
        !take_since(&arbiter, &log, ReadAloud, since, &mut floors),
        "another voice took the floor"
    );
    assert!(replay.is_on(), "the newer voice keeps sounding");
    assert_eq!(arbiter.sounding(), Some(Replay));
    assert!(drain(&log).is_empty(), "the late voice never started");
    drop(replay);
    assert!(
        !take_since(&arbiter, &log, ReadAloud, since, &mut floors),
        "and ended since"
    );
    assert!(
        !take_since(&arbiter, &log, Replay, quiet, &mut floors),
        "the other way round too"
    );

    let since = arbiter.era();
    drop(take(&arbiter, &log, ReadAloud, "older"));
    assert!(!arbiter.overtaken(ReadAloud, since));
    assert!(arbiter.overtaken(Replay, since));
    assert!(
        take_since(&arbiter, &log, ReadAloud, since, &mut floors),
        "a grant to the same voice is no rival"
    );
    let since = arbiter.era();
    arbiter.hush();
    assert!(
        take_since(&arbiter, &log, ReadAloud, since, &mut floors),
        "a hush begins no recording"
    );
}

#[test]
fn a_recording_on_now_refuses_a_late_voice_noted_while_it_was_on() {
    let arbiter = Arbiter::default();
    let log = Log::default();
    let recording = arbiter.record();
    let since = arbiter.era();
    let refused = arbiter.take_since(
        ReadAloud,
        since,
        || true,
        || Ok::<_, ()>(sound("late", &log)),
    );
    assert!(matches!(refused, Err(Refused::Recording)));
    drop(recording);
    let mut floors = Vec::new();
    assert!(take_since(&arbiter, &log, ReadAloud, since, &mut floors));
}

#[test]
fn a_late_voice_no_longer_wanted_inside_the_turn_never_silences_the_one_that_sounds() {
    let arbiter = Arbiter::default();
    let log = Log::default();
    for voice in [ReadAloud, Replay] {
        let since = arbiter.era();
        let newer = take(&arbiter, &log, voice, "newer").unwrap();
        drain(&log);
        let asked = AtomicUsize::new(0);
        let taken = arbiter
            .take_since(
                ReadAloud,
                since,
                || {
                    asked.fetch_add(1, Ordering::SeqCst);
                    false
                },
                || Ok::<_, ()>(sound("late", &log)),
            )
            .unwrap();
        assert!(taken.is_none(), "{voice:?}");
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        assert!(newer.is_on(), "the newer grant keeps sounding");
        assert!(drain(&log).is_empty(), "the late voice never started");
        drop(newer);
    }
    let mut floors = Vec::new();
    assert!(
        take_since(&arbiter, &log, ReadAloud, arbiter.era(), &mut floors),
        "still wanted: granted"
    );
}
