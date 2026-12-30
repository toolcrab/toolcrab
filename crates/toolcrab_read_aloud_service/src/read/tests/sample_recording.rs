//! A sample plays its voice's recording shipped in the app, never the model, at normal speed and
//! with no text for a player; otherwise as any reading: stop, replacement, the arbiter.

use super::*;

fn voice(id: &str) -> &'static voices::Voice {
    voices::voice(id).unwrap()
}

/// What the player plays of the sample of `code` in `voice`: each unit as trimmed, then its
/// pause.
fn heard_of(code: &str, voice: &voices::Voice) -> u64 {
    let units = samples::decode(voice.sample).unwrap();
    let pieces = sample_pieces(crate::sample(code), voice.language, Portuguese::Brazil);
    let pauses = Pauses::default();
    units
        .iter()
        .zip(&pieces)
        .map(|(unit, piece)| {
            let pause = match piece.paragraph_end {
                true => pauses.paragraph,
                false => pauses.unit,
            };
            (played_len(unit, SAMPLE_RATE) as f64 + pause * f64::from(SAMPLE_RATE)).round() as u64
        })
        .sum()
}

impl Rig {
    fn read_sample(&self, code: &'static str, chosen: &[&str]) -> u64 {
        let language = crate::language_of(code);
        self.read_with(Source::Sample(crate::sample(code)), language, chosen)
            .unwrap()
    }

    fn heard(&self) -> u64 {
        self.sounds.heard.load(Ordering::SeqCst)
    }

    /// Nothing was loaded or voiced.
    fn untouched(&self) {
        assert_eq!(self.engine().loader().0.loads(), 0, "no load");
        assert!(!self.loaded());
        assert_eq!(self.budget.in_use(), 0, "the budget is not taken");
        assert!(self.spoken().is_empty());
        assert!(!self.dir.join(VOICES_DIR).exists(), "no voice file written");
    }
}

#[test]
fn a_sample_plays_its_voices_recording_without_the_model() {
    let rig = Rig::new("sample-recording");
    let id = rig.read_sample("en", &[]);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    rig.untouched();
    let auto = recommended_voice(Language::En).unwrap();
    assert_eq!(rig.heard(), heard_of("en", auto), "the recommended voice's");
    assert_eq!(rig.cues(), [Cue::Accepted]);
    assert!(rig.sounds.notices().is_empty());
    let shown = lock(&rig.published).iter().any(|status| status.reading);
    assert!(shown, "the reading was shown as any");
    rig.silent();
}

#[test]
fn each_unit_of_a_sample_plays_with_the_pause_after_it() {
    let rig = Rig::new("sample-recording-units");
    assert_eq!(
        sample_pieces(crate::sample("de"), Language::De, Portuguese::Brazil).len(),
        2
    );
    let id = rig.read_sample("de", &["de-m3"]);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    rig.untouched();
    assert_eq!(rig.heard(), heard_of("de", voice("de-m3")));
    rig.silent();
}

#[test]
fn the_voice_chosen_plays_its_own_recording() {
    let rig = Rig::new("sample-recording-voice");
    let id = rig.read_sample("uk", &["uk-m3"]);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    let chosen = heard_of("uk", voice("uk-m3"));
    assert_eq!(rig.heard(), chosen);
    let auto = heard_of("uk", recommended_voice(Language::Uk).unwrap());
    assert_ne!(chosen, auto, "the voices' recordings differ");
    rig.untouched();
}

#[test]
fn a_sample_plays_at_normal_speed_whatever_the_reading_asks_and_a_reading_keeps_its_own() {
    let rig = Rig::new("sample-recording-speed");
    let mut voices: Chosen = Default::default();
    voices[0] = Some(voice("en-m1"));
    let reading = |source, speed| Reading {
        source,
        speed,
        language: Language::En,
        portuguese: Portuguese::Brazil,
        voices,
    };
    let sample = Source::Sample(crate::sample("en"));
    let normal = heard_of("en", voice("en-m1"));
    for speed in [0.75, 1.0, MAX_SPEED] {
        let before = rig.heard();
        let id = Model::read(&*rig.model, reading(sample, speed)).unwrap();
        assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
        assert_eq!(rig.heard() - before, normal, "at {speed}: as at 1.0");
    }
    rig.untouched();

    rig.gates.chunk.set(Some(0));
    rig.sources.copy("First one here.");
    let id = Model::read(&*rig.model, reading(Source::Clipboard, MAX_SPEED)).unwrap();
    assert_eq!(
        speed_of(&rig),
        MAX_SPEED,
        "a reading after a sample: its own"
    );
    Model::stop_reading(&*rig.model, None);
    assert_eq!(rig.ended(id), Outcome::Stopped);
}

/// The speed the reading that runs keeps for its player.
fn speed_of(rig: &Rig) -> f32 {
    lock(&job_of(rig).progress.played).speed
}

#[test]
fn a_speed_change_during_a_sample_leaves_it_at_normal_speed() {
    let rig = Rig::new("sample-recording-speed-change");
    rig.sounds.hold.store(true, Ordering::SeqCst);
    let id = rig.read_sample("en", &["en-m1"]);
    until("the speech", || {
        rig.outcome(id) == Outcome::Speaking { cut: false }
    });
    for speed in [MIN_SPEED, MAX_SPEED] {
        assert_eq!(Model::control(&*rig.model, Control::Speed(speed)), Ok(()));
        assert_eq!(speed_of(&rig), 1.0, "{speed}");
    }
    let before = rig.heard();
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(rig.heard() - before, heard_of("en", voice("en-m1")));
}

/// The sample the service last published.
fn sampled(rig: &Rig) -> Option<Sampled> {
    lock(&rig.published).last().and_then(|status| status.sample)
}

#[test]
fn a_sample_shows_its_language_voice_and_number_and_no_place_until_it_ends() {
    let rig = Rig::new("sample-recording-shown");
    rig.sounds.hold.store(true, Ordering::SeqCst);
    for (code, chosen, language, voice) in [
        ("en", &[][..], Language::En, None),
        ("de", &["de-m3"][..], Language::De, Some("de-m3")),
    ] {
        let id = rig.read_sample(code, chosen);
        until("the speech", || {
            rig.outcome(id) == Outcome::Speaking { cut: false }
        });
        let want = Sampled {
            reading: id,
            language,
            voice,
        };
        assert_eq!(rig.model.status().sample, Some(want));
        assert_eq!(sampled(&rig), Some(want), "published");
        assert!(rig.reading(), "the status still says a reading runs");
        assert!(Model::place(&*rig.model).is_none(), "no text for a player");
    }
    rig.sounds.hold.store(false, Ordering::SeqCst);
    let id = rig.model.status().sample.unwrap().reading;
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(rig.model.status().sample, None);
    assert_eq!(sampled(&rig), None, "the end is published");
}

#[test]
fn a_recording_that_does_not_match_its_text_fails_untouched() {
    let rig = Rig::new("sample-recording-mismatch");
    let text = "One sentence here.\n\nAnother one there.";
    assert_eq!(
        sample_pieces(text, Language::En, Portuguese::Brazil).len(),
        2
    );
    let id = rig
        .read_with(Source::Sample(text), Language::En, &[])
        .unwrap();
    assert!(
        matches!(
            rig.ended(id),
            Outcome::Failed(ReadError::Failed(Failure::Internal(_)))
        ),
        "{:?}",
        rig.outcome(id)
    );
    rig.untouched();
    assert_eq!(rig.heard(), 0);
    assert_eq!(
        rig.model.status().sample,
        None,
        "a failure leaves no sample"
    );
    assert_eq!(sampled(&rig), None);
    assert_eq!(rig.cues(), [Cue::Error], "told as today");
}

#[test]
fn a_stop_ends_a_sample_at_once() {
    let rig = Rig::new("sample-recording-stop");
    rig.sounds.hold.store(true, Ordering::SeqCst);
    let id = rig.read_sample("en", &[]);
    until("the speech", || {
        rig.outcome(id) == Outcome::Speaking { cut: false }
    });
    assert_eq!(Model::stop_reading(&*rig.model, Some(id + 1)), None);
    assert_eq!(
        rig.outcome(id),
        Outcome::Speaking { cut: false },
        "not that one"
    );
    assert_eq!(Model::stop_reading(&*rig.model, Some(id)), Some(id));
    assert_eq!(rig.ended(id), Outcome::Stopped);
    assert_eq!(sampled(&rig), None);
    rig.silent();
    rig.untouched();
}

#[test]
fn a_sample_replaces_a_sample_and_shows_the_new_one() {
    let rig = Rig::new("sample-recording-sample");
    rig.sounds.hold.store(true, Ordering::SeqCst);
    let first = rig.read_sample("en", &[]);
    let second = rig.read_sample("uk", &["uk-m3"]);
    assert_eq!(rig.outcome(first), Outcome::Replaced);
    assert_eq!(sampled(&rig).map(|sampled| sampled.reading), Some(second));
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert_eq!(rig.ended(second), Outcome::Finished { cut: false });
    assert_eq!(
        rig.heard(),
        heard_of("uk", voice("uk-m3")),
        "only the second sounded"
    );
    rig.untouched();
}

#[test]
fn a_reading_replaces_a_sample_and_a_stop_of_the_sample_leaves_it() {
    let rig = Rig::new("sample-recording-then-reading");
    rig.sounds.hold.store(true, Ordering::SeqCst);
    let sample = rig.read_sample("en", &[]);
    until("the speech", || {
        rig.outcome(sample) == Outcome::Speaking { cut: false }
    });
    let reading = rig.speaking();
    rig.sounds.hold.store(false, Ordering::SeqCst);
    assert_eq!(rig.outcome(sample), Outcome::Replaced);
    assert_eq!(sampled(&rig), None, "a reading is no sample");
    assert!(
        Model::place(&*rig.model).is_some(),
        "its player has its text"
    );
    assert_eq!(
        Model::stop_reading(&*rig.model, Some(sample)),
        None,
        "the sample's stop, late"
    );
    assert_eq!(rig.outcome(reading), Outcome::Speaking { cut: false });
    assert!(rig.reading());
    rig.open();
    assert_eq!(rig.ended(reading), Outcome::Finished { cut: false });
}

#[test]
fn a_sample_replaces_a_reading_as_any_reading() {
    let rig = Rig::new("sample-recording-replace");
    let first = rig.speaking();
    let sample = rig.read_sample("en", &[]);
    assert_eq!(rig.outcome(first), Outcome::Replaced);
    assert_eq!(sampled(&rig).map(|sampled| sampled.reading), Some(sample));
    assert!(
        Model::place(&*rig.model).is_none(),
        "the reading's text is gone"
    );
    rig.open();
    assert_eq!(rig.ended(sample), Outcome::Finished { cut: false });
    assert_eq!(rig.spoken().len(), 2, "only the first reading voiced");
    rig.silent();
}

#[test]
fn a_sample_is_refused_while_a_dictation_records() {
    let rig = Rig::new("sample-recording-dictation");
    let recording = rig.arbiter.record();
    let refusal = rig
        .read_with(Source::Sample(crate::sample("en")), Language::En, &[])
        .unwrap_err();
    assert_eq!(refusal, ReadError::Recording);
    drop(recording);
    assert_eq!(rig.heard(), 0);
    rig.untouched();
}
