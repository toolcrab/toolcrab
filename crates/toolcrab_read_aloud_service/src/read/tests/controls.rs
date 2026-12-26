//! The user's controls of a running reading: pause, resume, previous, repeat, speed, the pause
//! limit and the place.

use std::sync::OnceLock;
use std::sync::atomic::AtomicU64;

use super::*;

/// The pause limit of these tests, whose clock moves by hand.
const LIMIT: Duration = Duration::from_millis(1_000);

/// Three units, each long enough to play more than a second at 1x.
pub(super) const LONG: &str = "Alpha runs on through the first part of this text and is far longer than one second \
                    of speech.\n\nBeta runs on through the second part of this text, far longer \
                    than one second of speech.\n\nGamma ends it.";

/// Three units, the first one sentence (as prepare makes it), the others two; each plays more
/// than a second at 1x.
const PAIRS: &str = "Alpha opens the text and is far longer than one second of speech.\n\nBeta opens \
                     the second part here. Beta closes it.\n\nGamma opens the last one. Gamma \
                     ends it.";

/// A clock moved by hand that counts the reading thread's reads.
#[derive(Default)]
pub(super) struct Hand {
    pub(super) ms: AtomicU64,
    looks: AtomicUsize,
}

impl Clock for Hand {
    fn now_ms(&self) -> u64 {
        // The model holder reads the same clock; only the reading's wait is counted.
        if std::thread::current().name() == Some("toolcrab-read-aloud") {
            self.looks.fetch_add(1, Ordering::SeqCst);
        }
        self.ms.load(Ordering::SeqCst)
    }
}

impl Hand {
    /// Sets the time, then waits until the paused reading's wait looked at it and went on.
    pub(super) fn set(&self, ms: u64) {
        self.ms.store(ms, Ordering::SeqCst);
        let seen = self.looks.load(Ordering::SeqCst);
        until("two looks at the time", || {
            self.looks.load(Ordering::SeqCst) >= seen + 2
        });
    }
}

/// Counts the moves of the place and holds the output at the one asked for.
#[derive(Default)]
pub(super) struct Moves {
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

    pub(super) fn count(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }

    /// Holds the output at the `ahead`-th move from now.
    fn hold_after(&self, ahead: usize) {
        self.hold_at.store(self.count() + ahead, Ordering::SeqCst);
    }
}

/// A ready rig reading up to `max` characters, its model unloaded at once after use, pausing on
/// `Hand`'s time up to `LIMIT`.
pub(super) fn controlled(name: &str, max: usize) -> (Rig, Arc<Hand>, Arc<Moves>) {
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

pub(super) fn control(rig: &Rig, control: Control) -> Result<(), ControlError> {
    Model::control(&*rig.model, control)
}

pub(super) fn paused(rig: &Rig) -> bool {
    rig.model.status().paused
}

/// The unit playing, from the place.
pub(super) fn unit(rig: &Rig) -> Option<usize> {
    Model::place(&*rig.model).map(|place| place.unit)
}

/// Where the player is: its unit and the sample in it.
pub(super) fn at(rig: &Rig) -> Option<(usize, u32)> {
    let job = lock(&rig.model.inner).job.clone()?;
    let floor = lock(&job.floor);
    let place = floor.as_ref()?.with(SpeechPlayer::place)??;
    Some((place.sentence.unit, place.sample))
}

/// Lets the output take `ms` more of the sound, then holds it.
pub(super) fn play(rig: &Rig, ms: u64) {
    let n = u64::from(toolcrab_tts::SAMPLE_RATE) * ms / 1_000;
    let heard = {
        let mut budget = lock(&rig.sounds.budget);
        *budget = Some(n);
        rig.sounds.heard.load(Ordering::SeqCst)
    };
    rig.sounds.hold.store(false, Ordering::SeqCst);
    until("the sound", || {
        rig.sounds.heard.load(Ordering::SeqCst) == heard + n
    });
}

/// The output is held.
fn held(rig: &Rig) -> bool {
    rig.sounds.hold.load(Ordering::SeqCst)
}

/// Holds the output by its budget from now on.
fn hold_by_budget(rig: &Rig) {
    *lock(&rig.sounds.budget) = Some(0);
    rig.sounds.hold.store(false, Ordering::SeqCst);
}

/// Reads `text` up to its second unit, its output held there by its budget.
pub(super) fn at_second_unit(rig: &Rig, moves: &Moves, text: &str) -> u64 {
    moves.hold_after(2);
    let id = rig.read_text(text);
    // `moved` sets the hold after the place changes, so a wait on the unit alone lifts it too early.
    until("unit 1, held", || unit(rig) == Some(1) && held(rig));
    hold_by_budget(rig);
    id
}

/// Plays on with no limit until the unit after the first is reached again, held there.
fn back_at_second_unit(rig: &Rig, moves: &Moves) {
    moves.hold_after(1);
    *lock(&rig.sounds.budget) = None;
    until("unit 1 again, held", || unit(rig) == Some(1) && held(rig));
    hold_by_budget(rig);
}

/// Every control asked for was done on the player; whether the player is paused.
pub(super) fn player_paused(rig: &Rig) -> bool {
    let job = job_of(rig);
    until("the controls done", || {
        let controls = lock(&job.controls);
        controls.0.is_empty() && !controls.1
    });
    let floor = lock(&job.floor);
    floor
        .as_ref()
        .unwrap()
        .with(SpeechPlayer::is_paused)
        .unwrap()
}

/// The speed the reading that runs keeps for its player.
fn speed(rig: &Rig) -> f32 {
    lock(&job_of(rig).progress.played).speed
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
        (place.unit, place.units, place.text(), place.texts.len()),
        (0, 6, "One.", 6)
    );
    until("the player's pause", || player_paused(&rig));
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
    until("the last unit, the model free, held", || {
        unit(&rig) == Some(5) && rig.spoken().len() == 6 && !rig.loaded() && held(&rig)
    });
    assert_eq!(control(&rig, Control::Pause), Ok(()));
    assert!(paused(&rig));
    assert_eq!(
        Model::place(&*rig.model).map(|place| place.text().to_owned()),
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
fn a_clock_set_back_restarts_the_stretch_and_never_stretches_the_limit_further() {
    let (rig, hand, _) = controlled("pause-clock-back", SIX.len());
    let id = waiting(&rig);
    hand.ms.store(1_000, Ordering::SeqCst);
    assert_eq!(control(&rig, Control::Pause), Ok(()));
    hand.set(500);
    hand.set(1_499);
    assert!(
        rig.reading() && paused(&rig),
        "a full limit from the step back"
    );
    hand.ms.store(1_500, Ordering::SeqCst);
    assert_eq!(rig.ended(id), Outcome::Stopped);
    assert_eq!(rig.cues(), [Cue::Accepted]);
}

#[test]
fn a_pause_while_the_model_loads_keeps_the_first_unit_silent_until_the_resume() {
    let (rig, _, _) = controlled("pause-load", SIX.len());
    rig.gates.load.set(Some(0));
    let id = rig.read_text(SIX);
    until("the load", || rig.gates.load.waits());
    assert_eq!(control(&rig, Control::Pause), Ok(()));
    assert!(paused(&rig));
    rig.gates.load.set(None);
    until("the window, paused", || {
        rig.spoken().len() == 1 + AHEAD
            && !rig.engine().state().busy
            && rig.outcome(id) == Outcome::Speaking { cut: false }
    });
    assert!(player_paused(&rig));
    assert_eq!(rig.sounds.heard.load(Ordering::SeqCst), 0, "nothing heard");
    assert_eq!(control(&rig, Control::Resume), Ok(()));
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(rig.spoken().len(), 6);
    assert!(rig.sounds.heard.load(Ordering::SeqCst) > 0);
}

#[test]
fn quick_controls_reach_the_player_in_their_order() {
    let (rig, _, _) = controlled("in-order", SIX.len());
    let id = waiting(&rig);
    for c in [Control::Pause, Control::Resume, Control::Pause] {
        assert_eq!(control(&rig, c), Ok(()));
    }
    assert!(paused(&rig) && player_paused(&rig));
    for c in [Control::Resume, Control::Pause, Control::Resume] {
        assert_eq!(control(&rig, c), Ok(()));
    }
    assert!(!paused(&rig) && !player_paused(&rig));
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
}

#[test]
fn a_resume_whose_output_cannot_start_ends_the_reading_as_failed_and_tells() {
    let (rig, _, _) = controlled("resume-fails", SIX.len());
    let id = waiting(&rig);
    assert_eq!(control(&rig, Control::Pause), Ok(()));
    assert!(player_paused(&rig));
    rig.sounds.fail_start.store(true, Ordering::SeqCst);
    assert_eq!(control(&rig, Control::Resume), Ok(()));
    assert!(!paused(&rig), "the answer is the state asked for");
    let failed = ReadError::Failed("the device is gone".into());
    assert_eq!(rig.ended(id), Outcome::Failed(failed.clone()));
    assert_eq!(rig.cues(), [Cue::Accepted, Cue::Error]);
    assert_eq!(rig.sounds.notices(), [failed]);
    until("the unload", || !rig.loaded());
}

#[test]
fn previous_and_repeat_go_by_units_and_previous_keeps_a_grace() {
    let (rig, _, moves) = controlled("previous", LONG.len());
    let id = at_second_unit(&rig, &moves, LONG);
    play(&rig, 300);
    assert!(matches!(at(&rig), Some((1, sample)) if sample > 0));
    assert_eq!(control(&rig, Control::Repeat), Ok(()));
    until("unit 1's start", || at(&rig) == Some((1, 0)));
    play(&rig, 300);
    let moved = moves.count();
    assert_eq!(control(&rig, Control::Previous), Ok(()));
    until("unit 0's start, inside the grace", || {
        at(&rig) == Some((0, 0)) && unit(&rig) == Some(0) && moves.count() == moved + 1
    });
    play(&rig, 300);
    assert_eq!(control(&rig, Control::Previous), Ok(()));
    until("unit 0's start: none before it", || {
        at(&rig) == Some((0, 0))
    });

    back_at_second_unit(&rig, &moves);
    assert_eq!(control(&rig, Control::Pause), Ok(()));
    assert_eq!(control(&rig, Control::Previous), Ok(()));
    until("unit 0's start, paused too", || {
        at(&rig) == Some((0, 0)) && unit(&rig) == Some(0)
    });
    assert!(
        paused(&rig) && player_paused(&rig),
        "a jump keeps the pause"
    );
    assert_eq!(control(&rig, Control::Resume), Ok(()));
    *lock(&rig.sounds.budget) = None;
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
}

#[test]
fn the_players_sentence_is_a_unit_of_two_sentences() {
    let (rig, _, moves) = controlled("pairs", PAIRS.len());
    let id = at_second_unit(&rig, &moves, PAIRS);
    let place = Model::place(&*rig.model).unwrap();
    assert_eq!(
        (place.units, place.text()),
        (3, "Beta opens the second part here. Beta closes it.")
    );
    assert_eq!(
        place
            .texts
            .iter()
            .map(|unit| (unit.text.split(' ').next(), unit.paragraph_end))
            .collect::<Vec<_>>(),
        [
            (Some("Alpha"), true),
            (Some("Beta"), true),
            (Some("Gamma"), true)
        ],
        "every unit, each closing its paragraph"
    );
    play(&rig, 2_000);
    assert_eq!(control(&rig, Control::Repeat), Ok(()));
    until("unit 1's start, its second sentence passed", || {
        at(&rig) == Some((1, 0))
    });
    play(&rig, 300);
    let moved = moves.count();
    assert_eq!(control(&rig, Control::Previous), Ok(()));
    // `back_at_second_unit` holds from the count after the move to unit 0.
    until("unit 0's start, inside the grace", || {
        at(&rig) == Some((0, 0)) && unit(&rig) == Some(0) && moves.count() == moved + 1
    });
    back_at_second_unit(&rig, &moves);
    assert!(
        Arc::ptr_eq(&Model::place(&*rig.model).unwrap().texts, &place.texts),
        "the units are made once per reading, not per move"
    );
    play(&rig, 2_000);
    assert_eq!(control(&rig, Control::Previous), Ok(()));
    until("unit 1's start, past the grace", || {
        at(&rig) == Some((1, 0))
    });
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
    Model::stop_reading(&*rig.model, None);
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
