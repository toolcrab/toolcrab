//! The user's controls of a running reading: pause, resume, previous, repeat, speed, the pause
//! limit and the place.

use std::sync::OnceLock;
use std::sync::atomic::AtomicU64;

use super::*;

/// The pause limit of these tests, whose clock moves by hand.
const LIMIT: Duration = Duration::from_millis(1_000);

/// Three units, each long enough to play more than a second at 1x.
const LONG: &str = "Alpha runs on through the first part of this text, far longer than one second \
                    of speech.\n\nBeta runs on through the second part of this text, far longer \
                    than one second of speech.\n\nGamma ends it.";

/// A clock moved by hand that counts its reads.
#[derive(Default)]
struct Hand {
    ms: AtomicU64,
    looks: AtomicUsize,
}

impl Clock for Hand {
    fn now_ms(&self) -> u64 {
        self.looks.fetch_add(1, Ordering::SeqCst);
        self.ms.load(Ordering::SeqCst)
    }
}

impl Hand {
    /// Sets the time, then waits until the paused reading's wait looked at it and went on.
    fn set(&self, ms: u64) {
        self.ms.store(ms, Ordering::SeqCst);
        let seen = self.looks.load(Ordering::SeqCst);
        until("two looks at the time", || {
            self.looks.load(Ordering::SeqCst) >= seen + 2
        });
    }
}

/// Counts the moves of the place and holds the output at the one asked for.
#[derive(Default)]
struct Moves {
    count: AtomicUsize,
    hold_at: AtomicUsize,
    hold: OnceLock<Arc<AtomicBool>>,
}

impl Moves {
    fn moved(&self) {
        let n = self.count.fetch_add(1, Ordering::SeqCst) + 1;
        if n == self.hold_at.load(Ordering::SeqCst)
            && let Some(hold) = self.hold.get()
        {
            hold.store(true, Ordering::SeqCst);
        }
    }

    fn count(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }

    /// Holds the output at the `ahead`-th move from now.
    fn hold_after(&self, ahead: usize) {
        self.hold_at.store(self.count() + ahead, Ordering::SeqCst);
    }
}

/// A ready rig reading up to `max` characters, its model unloaded at once after use, pausing on
/// `Hand`'s time up to `LIMIT`.
fn controlled(name: &str, max: usize) -> (Rig, Arc<Hand>, Arc<Moves>) {
    let (hand, moves) = (Arc::new(Hand::default()), Arc::new(Moves::default()));
    let (clock, seen) = (hand.clone(), moves.clone());
    let rig = Rig::with(name, true, |deps| {
        deps.max_chars = max;
        deps.clock = clock;
        deps.pause_limit = LIMIT;
        deps.moved = Arc::new(move || seen.moved());
    });
    until("the start", || rig.model.status().state == State::Ready);
    moves.hold.set(rig.sounds.hold.clone()).unwrap();
    Model::set_keep(&*rig.model, Keep::AtOnce);
    (rig, hand, moves)
}

fn control(rig: &Rig, control: Control) -> Result<(), ControlError> {
    Model::control(&*rig.model, control)
}

fn paused(rig: &Rig) -> bool {
    rig.model.status().paused
}

/// The unit playing, from the place.
fn unit(rig: &Rig) -> Option<usize> {
    Model::place(&*rig.model).map(|place| place.unit)
}

/// The speed the reading that runs keeps for its player.
fn speed(rig: &Rig) -> f32 {
    let job = lock(&rig.model.inner).job.clone().unwrap();
    lock(&job.progress.played).speed
}

#[test]
fn a_pause_at_the_first_unit_keeps_the_model_and_a_resume_plays_to_the_end() {
    let (rig, _, _) = controlled("pause-first", SIX.len());
    let id = waiting(&rig);
    assert_eq!(control(&rig, Control::Pause), Ok(()));
    assert!(paused(&rig) && rig.reading());
    assert!(
        lock(&rig.published).iter().any(|status| status.paused),
        "the pause is published"
    );
    let place = Model::place(&*rig.model).unwrap();
    assert_eq!(
        (place.unit, place.units, place.text.as_str()),
        (0, 6, "One.")
    );
    rig.sounds.hold.store(false, Ordering::SeqCst);
    until("the output's stop", || {
        rig.sounds.running.load(Ordering::SeqCst) == 0
    });
    assert_eq!(control(&rig, Control::Pause), Ok(()), "a second pause");
    assert!(
        rig.loaded(),
        "units are still to be spoken: the model stays"
    );
    assert_eq!(rig.spoken().len(), 3, "no more than two ahead while paused");
    assert_eq!(rig.outcome(id), Outcome::Speaking { cut: false });

    assert_eq!(control(&rig, Control::Resume), Ok(()));
    assert!(!paused(&rig));
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(rig.spoken().len(), 6);
    assert_eq!(rig.engine().loader().0.loads(), 1);
    assert_eq!(rig.cues(), [Cue::Accepted]);
    assert!(
        Model::place(&*rig.model).is_none(),
        "the texts go with the end"
    );
    assert_eq!(
        control(&rig, Control::Resume),
        Err(ControlError::NothingRead)
    );
}

#[test]
fn a_pause_at_the_last_unit_never_takes_the_model_again() {
    let (rig, _, moves) = controlled("pause-last", SIX.len());
    moves.hold_after(6);
    let id = rig.read_text(SIX);
    until("the last unit, the model free", || {
        unit(&rig) == Some(5) && rig.spoken().len() == 6 && !rig.loaded()
    });
    assert_eq!(control(&rig, Control::Pause), Ok(()));
    assert!(paused(&rig));
    assert_eq!(
        Model::place(&*rig.model).map(|place| place.text),
        Some("Six.".into())
    );
    assert_eq!(control(&rig, Control::Resume), Ok(()));
    assert_eq!(control(&rig, Control::Pause), Ok(()));
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert!(!rig.loaded() && !rig.engine().state().busy);
    assert_eq!(control(&rig, Control::Resume), Ok(()));
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(rig.engine().loader().0.loads(), 1, "loaded once");
}

#[test]
fn a_pause_as_long_as_the_limit_ends_the_reading_as_a_stop_and_frees_the_model() {
    let (rig, hand, _) = controlled("pause-limit", SIX.len());
    let id = waiting(&rig);
    assert_eq!(control(&rig, Control::Pause), Ok(()));
    hand.set(500);
    assert_eq!(control(&rig, Control::Pause), Ok(()), "keeps its start");
    hand.set(999);
    assert!(rig.reading() && paused(&rig), "a moment short of the limit");
    assert!(rig.loaded());
    hand.ms.store(1_000, Ordering::SeqCst);
    assert_eq!(rig.ended(id), Outcome::Stopped);
    assert!(!paused(&rig));
    assert_eq!(rig.cues(), [Cue::Accepted], "no error cue");
    assert!(rig.sounds.notices().is_empty(), "no notice");
    rig.silent();
    until("the unload", || !rig.loaded());
    assert_eq!(rig.spoken().len(), 3, "nothing spoken after it");
    assert!(Model::place(&*rig.model).is_none());
}

#[test]
fn a_resume_before_the_limit_starts_the_stretch_again() {
    let (rig, hand, _) = controlled("pause-again", SIX.len());
    let id = waiting(&rig);
    assert_eq!(control(&rig, Control::Pause), Ok(()));
    hand.set(999);
    assert_eq!(control(&rig, Control::Resume), Ok(()));
    assert_eq!(control(&rig, Control::Pause), Ok(()));
    hand.set(1_500);
    assert!(rig.reading(), "past the first stretch's limit");
    hand.set(1_998);
    assert!(rig.reading() && paused(&rig));
    hand.ms.store(1_999, Ordering::SeqCst);
    assert_eq!(rig.ended(id), Outcome::Stopped);
    assert_eq!(rig.cues(), [Cue::Accepted]);
}

#[test]
fn previous_and_repeat_go_by_units_and_previous_keeps_a_grace() {
    let (rig, _, moves) = controlled("previous", LONG.len());
    let start = moves.count();
    moves.hold_after(2);
    let id = rig.read_text(LONG);
    until("unit 1, just begun", || unit(&rig) == Some(1));
    assert_eq!(control(&rig, Control::Repeat), Ok(()));
    assert_eq!(unit(&rig), Some(1), "a repeat has no grace");
    assert_eq!(control(&rig, Control::Previous), Ok(()));
    until("unit 0", || unit(&rig) == Some(0));
    assert_eq!(control(&rig, Control::Previous), Ok(()));
    assert_eq!(unit(&rig), Some(0), "nothing before the first unit");
    until("the move back", || moves.count() == start + 3);

    moves.hold_after(1);
    rig.sounds.hold.store(false, Ordering::SeqCst);
    until("unit 1 again", || unit(&rig) == Some(1));
    assert_eq!(control(&rig, Control::Pause), Ok(()));
    assert_eq!(control(&rig, Control::Previous), Ok(()));
    until("unit 0, inside the grace, paused too", || {
        unit(&rig) == Some(0)
    });
    assert!(paused(&rig), "a jump keeps the pause");
    until("the move back", || moves.count() == start + 5);
    moves.hold_after(1);
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert_eq!(control(&rig, Control::Resume), Ok(()));
    until("unit 1 a third time", || unit(&rig) == Some(1));
    let heard = rig.sounds.heard.load(Ordering::SeqCst);
    *lock(&rig.sounds.budget) = Some(toolcrab_tts::SAMPLE_RATE.into());
    rig.sounds.hold.store(false, Ordering::SeqCst);
    until("a second more of unit 1", || {
        rig.sounds.heard.load(Ordering::SeqCst) == heard + u64::from(toolcrab_tts::SAMPLE_RATE)
    });
    assert_eq!(control(&rig, Control::Previous), Ok(()));
    assert_eq!(unit(&rig), Some(1), "past the grace: its own start");
    *lock(&rig.sounds.budget) = None;
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
}

#[test]
fn the_speed_stays_in_the_players_range_and_reaches_a_player_started_later() {
    let (rig, _, _) = controlled("speed", SIX.len());
    rig.sounds.hold.store(true, Ordering::SeqCst);
    let id = loading(&rig);
    assert_eq!(
        control(&rig, Control::Speed(1.5)),
        Ok(()),
        "before any sound"
    );
    assert_eq!(speed(&rig), 1.5);
    rig.gates.load.set(None);
    until("the speech", || {
        rig.outcome(id) == Outcome::Speaking { cut: false }
    });
    assert_eq!(speed(&rig), 1.5);
    for (asked, kept) in [
        (MIN_SPEED, MIN_SPEED),
        (MAX_SPEED, MAX_SPEED),
        (0.1, MIN_SPEED),
        (9.0, MAX_SPEED),
        (1.0, 1.0),
        (f32::NAN, 1.0),
        (f32::INFINITY, 1.0),
    ] {
        assert_eq!(control(&rig, Control::Speed(asked)), Ok(()), "{asked}");
        assert_eq!(speed(&rig), kept, "{asked}");
    }
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
}

#[test]
fn every_control_without_a_reading_is_refused() {
    let (rig, _, _) = controlled("no-reading", SIX.len());
    let controls = [
        Control::Pause,
        Control::Resume,
        Control::Previous,
        Control::Repeat,
        Control::Speed(1.0),
    ];
    for c in controls {
        assert_eq!(control(&rig, c), Err(ControlError::NothingRead), "{c:?}");
    }
    let id = rig.read_text("Short.");
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    for c in controls {
        assert_eq!(control(&rig, c), Err(ControlError::NothingRead), "{c:?}");
    }
    assert!(!paused(&rig) && Model::place(&*rig.model).is_none());
}

#[test]
fn a_stop_while_paused_ends_the_reading_at_once_and_frees_the_model() {
    let (rig, _, _) = controlled("stop-paused", SIX.len());
    let id = waiting(&rig);
    assert_eq!(control(&rig, Control::Pause), Ok(()));
    Model::stop_reading(&*rig.model);
    assert!(!rig.reading() && !paused(&rig), "at once");
    assert_eq!(rig.outcome(id), Outcome::Stopped);
    rig.silent();
    until("the unload", || !rig.loaded());
    assert_eq!(rig.cues(), [Cue::Accepted]);
}

#[test]
fn a_new_reading_while_paused_replaces_it_and_plays() {
    let (rig, _, _) = controlled("read-paused", SIX.len());
    let first = waiting(&rig);
    assert_eq!(control(&rig, Control::Pause), Ok(()));
    rig.sounds.hold.store(false, Ordering::SeqCst);
    let second = rig.read_text("The next text.");
    assert_eq!(rig.outcome(first), Outcome::Replaced);
    assert!(!paused(&rig), "the new one is not paused");
    assert_eq!(rig.ended(second), Outcome::Finished { cut: false });
    assert_eq!(rig.spoken().last().unwrap(), "The next text.");
    assert_eq!(rig.cues(), [Cue::Accepted, Cue::Accepted]);
}

#[test]
fn a_recording_while_paused_ends_the_reading_as_an_overtaking_does() {
    let (rig, _, _) = controlled("record-paused", SIX.len());
    let id = waiting(&rig);
    assert_eq!(control(&rig, Control::Pause), Ok(()));
    let recording = rig.arbiter.record();
    rig.silent();
    assert_eq!(rig.ended(id), Outcome::Stopped);
    assert_eq!(rig.cues(), [Cue::Accepted]);
    until("the unload", || !rig.loaded());
    drop(recording);
}
