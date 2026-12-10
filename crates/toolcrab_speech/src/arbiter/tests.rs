use std::collections::HashMap;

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
                        assert_eq!(floor.voice(), voice);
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
    for stop_by in ["take", "record"] {
        let mut a = sound("a", &log);
        a.on_stop = Some(Box::new(|| panic!("a stop that panics")));
        let a = arbiter.take(Replay, || Ok::<_, ()>(a)).unwrap();
        if stop_by == "take" {
            let b = take(&arbiter, &log, ReadAloud, "b").unwrap();
            assert_eq!(arbiter.sounding(), Some(ReadAloud), "{stop_by}");
            drop(b);
        } else {
            let on = arbiter.record();
            assert_eq!((arbiter.sounding(), arbiter.recording()), (None, true));
            drop(on);
        }
        assert!(!a.is_on(), "{stop_by}");
        drop(a);
        assert_eq!(arbiter.sounding(), None, "{stop_by}");
        assert!(take(&arbiter, &log, Replay, "c").is_some(), "{stop_by}");
        assert_eq!(arbiter.sounding(), None, "{stop_by}: c's floor was dropped");
        drain(&log);
    }
}
