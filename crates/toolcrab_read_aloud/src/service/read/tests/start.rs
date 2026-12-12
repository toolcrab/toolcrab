//! The player's start: held for the next unit while the speech ready would end before it is
//! voiced.

use toolcrab_speech::speech_player::played_len;
use toolcrab_tts::fake::{CHUNKS, HALF_PERIOD, LEVEL};

use super::controls::{LONG, control, controlled, paused, player_paused};
use super::*;

/// A short unit, then two longer ones.
const SHORT_FIRST: &str = "Hello to you all.\n\nThis second part is a good deal longer than the \
                           first one.\n\nA third part ends the text here for good.";

#[test]
fn the_start_waits_while_the_speech_ready_would_end_before_the_next_unit() {
    // The measured sample: 1.12 s of speech voiced in 2.3 s, the next unit 3.9 s.
    assert!(waits_for_next(1, 1.12, 2.3, 1.12, Some(3.9)));
    // A long first unit, a shorter next one.
    assert!(!waits_for_next(1, 7.96, 5.0, 7.96, Some(1.0)));
    // No unit left.
    assert!(!waits_for_next(1, 0.5, 10.0, 0.5, None));
    // A shorter next unit is judged as long as the last one took, never shorter.
    assert!(waits_for_next(1, 1.99, 2.0, 2.0, Some(0.5)));
    assert!(!waits_for_next(1, 2.0, 2.0, 2.0, Some(0.5)));
    // A longer one by its share, the fixed part of a voicing added to both: (6 + 4) / (6 + 1).
    assert!(waits_for_next(1, 1.42, 1.0, 1.0, Some(4.0)));
    assert!(!waits_for_next(1, 1.43, 1.0, 1.0, Some(4.0)));
    // Speech ready of several units counts whole.
    assert!(!waits_for_next(1, 6.0, 2.0, 1.0, Some(3.0)));
    // An engine that took no time never holds; a unit of no sound waits for the next one.
    assert!(!waits_for_next(1, 0.5, 0.0, 0.5, Some(30.0)));
    assert!(!waits_for_next(1, 0.0, 0.0, 0.0, Some(1.0)));
    assert!(waits_for_next(1, 0.0, 1.0, 0.0, Some(1.0)));
}

#[test]
fn a_short_first_clause_starts_without_the_rest_of_its_sentence() {
    // Measured, 16 steps: a 1.68 s clause voiced in 0.58 s, 1.4 s of it heard; the rest of
    // its sentence, 4.52 s, took 0.78 s. Judged by its share alone it would wait (1.56 s).
    assert!(!waits_for_next(1, 1.4, 0.58, 1.68, Some(4.52)));
    // A longer rest of up to 12.5 s still starts it; a slower voicing does not.
    assert!(!waits_for_next(1, 1.4, 0.58, 1.68, Some(12.5)));
    assert!(waits_for_next(1, 1.4, 0.58, 1.68, Some(13.0)));
    assert!(waits_for_next(1, 1.4, 1.2, 1.68, Some(4.52)));
}

#[test]
fn the_start_waits_for_one_more_unit_at_most() {
    // Voicing three times slower than the speech: one unit held waits, two never do.
    assert!(waits_for_next(1, 3.0, 9.0, 3.0, Some(6.0)));
    assert!(!waits_for_next(2, 9.0, 18.0, 6.0, Some(6.0)));
    assert!(!waits_for_next(3, 9.0, 18.0, 6.0, Some(6.0)));
    // A unit of no sound held twice: the start no longer waits.
    assert!(!waits_for_next(2, 0.0, 1.0, 0.0, Some(1.0)));
    // Fast voicing starts with one unit; no unit left starts at any count.
    assert!(!waits_for_next(1, 3.0, 0.5, 3.0, Some(6.0)));
    assert!(!waits_for_next(1, 3.0, 9.0, 3.0, None));
    assert!(!waits_for_next(2, 9.0, 18.0, 6.0, None));
}

/// `silent_s` of silence, `speech_s` of the fake's square wave, `silent_s` of silence.
fn padded(silent_s: f64, speech_s: f64) -> Vec<i16> {
    let n = |s: f64| (s * f64::from(SAMPLE_RATE)).round() as usize;
    let wave = (0..n(speech_s)).map(|i| {
        if (i / HALF_PERIOD).is_multiple_of(2) {
            LEVEL
        } else {
            -LEVEL
        }
    });
    let quiet = || std::iter::repeat_n(0, n(silent_s));
    quiet().chain(wave).chain(quiet()).collect()
}

/// Seconds of `samples` as the start judges them: raw, and as the player plays them.
fn raw_and_played(samples: &[i16]) -> (f64, f64) {
    let rate = f64::from(SAMPLE_RATE);
    let played = played_len(samples, SAMPLE_RATE) as f64 / rate;
    (samples.len() as f64 / rate, played)
}

#[test]
fn the_start_judges_the_speech_ready_by_what_will_play() {
    // A 3 s unit, 2 s of it padding, voiced in 2 s; the next unit as long.
    let (raw, played) = raw_and_played(&padded(1.0, 1.0));
    assert!(played < 1.2, "padding trimmed: {played}");
    assert!(
        !waits_for_next(1, raw, 2.0, raw, Some(raw)),
        "raw would start"
    );
    assert!(waits_for_next(1, played, 2.0, raw, Some(raw)), "it waits");
    // The cap still ends the wait.
    assert!(!waits_for_next(MAX_HELD, played, 2.0, raw, Some(raw)));
    // A unit with no padding plays all of it: the same numbers as raw.
    let (raw, played) = raw_and_played(&padded(0.0, 2.0));
    assert_eq!(played, raw);
    assert!(!waits_for_next(1, played, 2.0, raw, Some(raw)));
    assert!(waits_for_next(1, played, 2.5, raw, Some(raw)));
}

#[test]
fn played_speech_exactly_as_long_as_the_next_voicing_starts_at_once() {
    let (raw, played) = raw_and_played(&padded(1.0, 1.0));
    // The next unit, as long, is judged to take `played` seconds to voice: ready meets it.
    assert!(!waits_for_next(1, played, played, raw, Some(raw)));
    assert!(waits_for_next(1, played, played + 0.001, raw, Some(raw)));
}

#[test]
fn a_unit_without_a_time_budget_is_judged_by_its_characters() {
    let piece = |text: &str, duration| toolcrab_tts::Piece {
        text: text.into(),
        language: toolcrab_tts::Language::Other,
        duration,
        paragraph_end: true,
        source: 0..text.len(),
    };
    assert_eq!(seconds_of(&piece(&"a".repeat(28), None)), 2.0);
    assert_eq!(
        seconds_of(&piece("ж", None)),
        1.0 / 14.0,
        "by characters, not bytes"
    );
    assert_eq!(seconds_of(&piece(&"a".repeat(28), Some(0.5))), 0.5);
}

/// Reads `text` with unit 0 voiced in `took_ms` of the hand clock, then waits while unit 1 is
/// being voiced.
fn at_unit_one(rig: &Rig, hand: &controls::Hand, text: &str, took_ms: u64) -> u64 {
    rig.gates.chunk.set(Some(0));
    let id = rig.read_text(text);
    until("unit 0 voicing", || {
        rig.gates.chunk.waits() && rig.spoken().len() == 1
    });
    hand.ms.fetch_add(took_ms, Ordering::SeqCst);
    rig.gates.chunk.set(Some(CHUNKS));
    until("unit 1 voicing", || {
        rig.gates.chunk.waits() && rig.spoken().len() == 2
    });
    id
}

/// Nothing sounds yet and the user's player shows the speech as being prepared.
fn holds(rig: &Rig, id: u64) {
    assert_eq!(rig.outcome(id), Outcome::Preparing);
    assert_eq!(rig.arbiter.sounding(), None);
    assert!(lock(&job_of(rig).floor).is_none(), "no player");
    assert!(!Model::place(&*rig.model).unwrap().heard);
    assert_eq!(rig.sounds.heard.load(Ordering::SeqCst), 0);
}

#[test]
fn a_short_first_unit_waits_for_the_next_and_both_play() {
    let (rig, hand, _) = controlled("hold-short", SHORT_FIRST.len());
    let id = at_unit_one(&rig, &hand, SHORT_FIRST, 10_000);
    holds(&rig, id);
    let progress = job_of(&rig).progress.clone();
    rig.open();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(told(&progress), [0, 1, 2]);
    assert_eq!(rig.spoken().len(), 3);
}

#[test]
fn slow_voicing_starts_the_player_with_the_second_unit_voiced() {
    let (rig, hand, _) = controlled("hold-slow", SHORT_FIRST.len());
    let id = at_unit_one(&rig, &hand, SHORT_FIRST, 10_000);
    holds(&rig, id);
    // Unit 1 voiced far slower than it speaks; unit 2 stays held at its first piece of sound.
    hand.ms.fetch_add(60_000, Ordering::SeqCst);
    rig.gates.chunk.set(Some(CHUNKS));
    until("the start before unit 2 is voiced", || {
        rig.outcome(id) == Outcome::Speaking { cut: false }
    });
    assert_eq!(rig.arbiter.sounding(), Some(Voice::ReadAloud));
    let progress = job_of(&rig).progress.clone();
    rig.open();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(told(&progress), [0, 1, 2]);
}

#[test]
fn a_long_first_unit_plays_at_once() {
    let (rig, hand, _) = controlled("hold-long", LONG.len());
    let id = at_unit_one(&rig, &hand, LONG, 1_000);
    until("the start", || {
        rig.outcome(id) == Outcome::Speaking { cut: false }
    });
    assert_eq!(rig.arbiter.sounding(), Some(Voice::ReadAloud));
    rig.open();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
}

#[test]
fn the_load_does_not_count_as_voicing_time() {
    let (rig, hand, _) = controlled("hold-load", LONG.len());
    rig.gates.load.set(Some(0));
    rig.gates.chunk.set(Some(0));
    let id = rig.read_text(LONG);
    until("the load", || rig.gates.load.waits());
    hand.ms.fetch_add(60_000, Ordering::SeqCst);
    rig.gates.load.set(None);
    until("unit 0 voicing", || {
        rig.gates.chunk.waits() && rig.spoken().len() == 1
    });
    hand.ms.fetch_add(1_000, Ordering::SeqCst);
    rig.gates.chunk.set(Some(CHUNKS));
    until("unit 1 voicing", || {
        rig.gates.chunk.waits() && rig.spoken().len() == 2
    });
    until("the start before unit 1 is voiced", || {
        rig.outcome(id) == Outcome::Speaking { cut: false }
    });
    rig.open();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
}

#[test]
fn a_single_unit_plays_however_long_it_took() {
    let (rig, hand, _) = controlled("hold-single", 40);
    rig.gates.chunk.set(Some(0));
    let id = rig.read_text("Hi.");
    until("unit 0 voicing", || rig.gates.chunk.waits());
    hand.ms.fetch_add(60_000, Ordering::SeqCst);
    rig.open();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert!(rig.sounds.heard.load(Ordering::SeqCst) > 0, "it was played");
}

#[test]
fn a_stop_during_the_hold_ends_the_reading_unheard() {
    let (rig, hand, _) = controlled("hold-stop", SHORT_FIRST.len());
    let id = at_unit_one(&rig, &hand, SHORT_FIRST, 10_000);
    Model::stop_reading(&*rig.model, None);
    assert_eq!(rig.outcome(id), Outcome::Stopped);
    rig.open();
    until("the voicing's end", || !rig.engine().state().busy);
    assert_eq!(rig.spoken().len(), 2, "no unit after the stop");
    rig.silent();
    assert_eq!(rig.sounds.heard.load(Ordering::SeqCst), 0, "nothing heard");
    assert_eq!(rig.cues(), [Cue::Accepted]);
}

#[test]
fn a_pause_during_the_hold_starts_the_player_paused() {
    let (rig, hand, _) = controlled("hold-pause", SHORT_FIRST.len());
    let id = at_unit_one(&rig, &hand, SHORT_FIRST, 10_000);
    assert_eq!(control(&rig, Control::Pause), Ok(()));
    assert!(paused(&rig));
    holds(&rig, id);
    rig.open();
    until("the start, paused", || {
        rig.outcome(id) == Outcome::Speaking { cut: false } && !rig.engine().state().busy
    });
    assert!(player_paused(&rig));
    assert_eq!(rig.sounds.heard.load(Ordering::SeqCst), 0, "nothing heard");
    assert_eq!(control(&rig, Control::Resume), Ok(()));
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(rig.spoken().len(), 3);
}

#[test]
fn a_seek_during_the_hold_drops_the_units_held_and_plays_from_its_unit() {
    let (rig, hand, _) = controlled("hold-seek", SHORT_FIRST.len());
    let id = at_unit_one(&rig, &hand, SHORT_FIRST, 10_000);
    let progress = job_of(&rig).progress.clone();
    assert_eq!(control(&rig, Control::Seek(2)), Ok(()));
    holds(&rig, id);
    rig.open();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(told(&progress), [2], "only the seek's unit played");
    assert_eq!(
        rig.spoken().len(),
        3,
        "unit 1 voiced, unit 2 after the seek"
    );
}
