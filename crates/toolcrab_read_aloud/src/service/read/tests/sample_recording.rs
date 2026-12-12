//! A sample plays its voice's recording shipped in the app, never the model, and otherwise as
//! any reading: the player, the speed, stop, the arbiter.

use super::*;

/// The voice of `id`.
fn voice(id: &str) -> &'static voices::Voice {
    voices::voice(id).unwrap()
}

/// What the player plays of the sample of `code` in `voice`: each unit as trimmed, then its
/// pause.
fn heard_of(code: &str, voice: &voices::Voice) -> u64 {
    let units = samples::decode(voice.sample).unwrap();
    let pieces = sample_pieces(crate::sample(code), voice.language);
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
    assert_eq!(sample_pieces(crate::sample("de"), Language::De).len(), 2);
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
fn a_sample_plays_at_the_users_speed() {
    let rig = Rig::new("sample-recording-speed");
    let mut voices: Chosen = Default::default();
    voices[0] = Some(voice("en-m1"));
    let reading = |speed| Reading {
        source: Source::Sample(crate::sample("en")),
        speed,
        language: Language::En,
        voices,
    };
    let id = Model::read(&*rig.model, reading(1.0)).unwrap();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    let normal = rig.heard();
    let id = Model::read(&*rig.model, reading(MAX_SPEED)).unwrap();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    let fast = rig.heard() - normal;
    let expected = normal as f64 / f64::from(MAX_SPEED);
    assert!(
        (fast as f64 - expected).abs() < expected * 0.1,
        "{fast} vs {expected}"
    );
    rig.untouched();
}

#[test]
fn a_recording_that_does_not_match_its_text_fails_untouched() {
    let rig = Rig::new("sample-recording-mismatch");
    let text = "One sentence here.\n\nAnother one there.";
    assert_eq!(sample_pieces(text, Language::En).len(), 2);
    let id = rig
        .read_with(Source::Sample(text), Language::En, &[])
        .unwrap();
    assert!(
        matches!(rig.ended(id), Outcome::Failed(ReadError::Failed(_))),
        "{:?}",
        rig.outcome(id)
    );
    rig.untouched();
    assert_eq!(rig.heard(), 0);
}

#[test]
fn a_stop_ends_a_sample_at_once() {
    let rig = Rig::new("sample-recording-stop");
    rig.sounds.hold.store(true, Ordering::SeqCst);
    let id = rig.read_sample("en", &[]);
    until("the speech", || {
        rig.outcome(id) == Outcome::Speaking { cut: false }
    });
    assert_eq!(Model::stop_reading(&*rig.model), Some(id));
    assert_eq!(rig.ended(id), Outcome::Stopped);
    rig.silent();
    rig.untouched();
}

#[test]
fn a_sample_replaces_a_reading_as_any_reading() {
    let rig = Rig::new("sample-recording-replace");
    let first = rig.speaking();
    let sample = rig.read_sample("en", &[]);
    assert_eq!(rig.outcome(first), Outcome::Replaced);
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

#[test]
fn the_old_cache_goes_after_a_sample_or_with_the_model() {
    let rig = Rig::new("sample-recording-old-cache");
    let old = rig.dir.join("samples");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("0123.wav"), b"x").unwrap();
    let id = rig.read_text("Hello there.");
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert!(old.exists(), "a reading of text leaves it");
    let id = rig.read_sample("en", &[]);
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    until("the old cache's removal", || !old.exists());
    assert!(rig.dir.exists(), "the model's folder stays");

    std::fs::create_dir_all(&old).unwrap();
    Model::delete(&*rig.model).unwrap();
    until("the deletion", || !old.exists());
}
