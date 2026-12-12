//! The audio of the app's samples kept on disk: voiced once, then played from there without the
//! model, as any sample plays.

use toolcrab_tts::fake::LEVEL;

use super::*;

/// The app's English sample, whose audio a reading keeps.
fn english() -> &'static str {
    crate::sample("en")
}

/// The samples of the player's pause after the last unit, which adds to the audio kept.
fn end_pause() -> u64 {
    (Pauses::default().paragraph * f64::from(SAMPLE_RATE)).round() as u64
}

impl Rig {
    fn samples_dir(&self) -> PathBuf {
        self.dir.join(SAMPLES_DIR)
    }

    /// The audio file names of `text`'s units in `voice`, read in `language`.
    fn names(&self, text: &str, language: Language, voice: &str) -> Vec<String> {
        let voice = toolcrab_tts::voices::voice(voice).unwrap();
        sample_pieces(text, language)
            .iter()
            .map(|piece| sample_key(self.model.set, voice, piece, self.model.steps).name())
            .collect()
    }

    /// The names of the files in the samples' folder, sorted; none without the folder.
    fn files(&self) -> Vec<String> {
        let mut files: Vec<String> = std::fs::read_dir(self.samples_dir())
            .map(|entries| {
                let names = entries.map(|entry| entry.unwrap().file_name());
                names.map(|name| name.into_string().unwrap()).collect()
            })
            .unwrap_or_default();
        files.sort();
        files
    }

    fn read_sample(&self, text: &'static str) -> u64 {
        self.read_with(Source::Sample(text), Language::En, &[])
            .unwrap()
    }

    /// Keeps `audio` as each unit of the English sample in its recommended voice.
    fn keep(&self, audio: &[i16]) -> Vec<String> {
        let names = self.names(english(), Language::En, "en-f1");
        for name in &names {
            assert!(samples::store(&self.samples_dir(), name, audio).unwrap());
        }
        names
    }

    fn heard(&self) -> u64 {
        self.sounds.heard.load(Ordering::SeqCst)
    }
}

#[test]
fn a_sample_is_voiced_once_kept_and_then_played_from_disk_alike() {
    let rig = Rig::new("sample-cache-once");
    let id = rig.read_sample(english());
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    let names = rig.names(english(), Language::En, "en-f1");
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(rig.files(), sorted, "each unit kept, no part left");
    let voiced = rig.spoken();
    assert_eq!(voiced.len(), names.len());
    let heard = rig.heard();
    let kept: Vec<i16> = names
        .iter()
        .flat_map(|name| samples::load(&rig.samples_dir(), name).unwrap())
        .collect();
    assert_eq!(
        kept.len() as u64 + end_pause(),
        heard,
        "all the audio played is kept"
    );
    assert!(
        kept.iter().all(|&s| s.abs() == LEVEL),
        "as the engine gave it"
    );

    let again = rig.read_sample(english());
    assert_eq!(rig.ended(again), Outcome::Finished { cut: false });
    assert_eq!(rig.spoken(), voiced, "nothing voiced again");
    assert_eq!(rig.heard(), 2 * heard, "the same audio played");
    assert_eq!(rig.cues(), [Cue::Accepted, Cue::Accepted], "the same cues");
    assert!(rig.sounds.notices().is_empty());
    rig.silent();
}

#[test]
fn a_kept_sample_plays_without_loading_the_model() {
    let rig = Rig::new("sample-cache-hit");
    let audio: Vec<i16> = (0..2_000).map(|n| (n % 300) as i16).collect();
    let names = rig.keep(&audio);
    let id = rig.read_sample(english());
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(rig.engine().loader().0.loads(), 0, "no load");
    assert!(!rig.loaded());
    assert_eq!(rig.budget.in_use(), 0, "the budget is not taken");
    assert!(rig.spoken().is_empty());
    assert_eq!(
        rig.heard(),
        (audio.len() * names.len()) as u64 + end_pause()
    );
    assert_eq!(rig.cues(), [Cue::Accepted]);
    let place = rig
        .published
        .lock()
        .unwrap()
        .iter()
        .any(|status| status.reading);
    assert!(place, "the reading was shown as any");
    rig.silent();
}

#[test]
fn a_sample_in_another_voice_or_text_is_voiced_anew() {
    let rig = Rig::new("sample-cache-voice");
    rig.keep(&[1; 100]);
    let id = rig
        .read_with(Source::Sample(english()), Language::En, &["en-m2"])
        .unwrap();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert!(rig.voices_used().iter().all(|voice| voice == "en-m2.rvq"));
    assert!(!rig.voices_used().is_empty(), "voiced in the voice chosen");
    let id = rig.read_sample("Hello there.");
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(rig.spoken().last().unwrap(), "Hello there.");
}

#[test]
fn a_broken_kept_file_is_voiced_again_and_replaced() {
    let rig = Rig::new("sample-cache-broken");
    let names = rig.keep(&[7; 64]);
    let whole = std::fs::read(rig.samples_dir().join(&names[0])).unwrap();
    let mut wrong = whole.clone();
    wrong[0..4].copy_from_slice(b"JUNK");
    let broken: [&[u8]; 3] = [&[], &whole[..whole.len() - 1], &wrong];
    for (n, bytes) in broken.into_iter().enumerate() {
        std::fs::write(rig.samples_dir().join(&names[0]), bytes).unwrap();
        let id = rig.read_sample(english());
        assert_eq!(rig.ended(id), Outcome::Finished { cut: false }, "{n}");
        assert_eq!(rig.spoken().len(), n + 1, "{n}: the broken unit voiced");
        let fixed = samples::load(&rig.samples_dir(), &names[0]).unwrap();
        assert!(fixed.iter().all(|&s| s.abs() == LEVEL), "{n}: replaced");
    }
}

#[test]
fn a_stopped_or_failed_sample_keeps_nothing() {
    let rig = Rig::new("sample-cache-stop");
    rig.gates.chunk.set(Some(1));
    let id = rig.read_sample(english());
    until("the voicing", || {
        rig.gates.chunk.waits() && rig.spoken().len() == 1
    });
    Model::stop_reading(&*rig.model);
    rig.open();
    assert_eq!(rig.ended(id), Outcome::Stopped);
    assert!(rig.files().is_empty(), "{:?}", rig.files());

    rig.engine()
        .loader()
        .0
        .fail_next_speak(Error::Io("broken".into()));
    let id = rig.read_sample(english());
    assert!(matches!(rig.ended(id), Outcome::Failed(_)));
    assert!(rig.files().is_empty(), "{:?}", rig.files());
}

#[test]
fn a_stop_ends_a_kept_sample_at_once() {
    let rig = Rig::new("sample-cache-stop-kept");
    rig.keep(&[3; 48_000]);
    rig.sounds.hold.store(true, Ordering::SeqCst);
    let id = rig.read_sample(english());
    until("the speech", || {
        rig.outcome(id) == Outcome::Speaking { cut: false }
    });
    assert_eq!(Model::stop_reading(&*rig.model), Some(id));
    assert_eq!(rig.ended(id), Outcome::Stopped);
    rig.silent();
    assert_eq!(rig.engine().loader().0.loads(), 0);
}

#[test]
fn a_kept_sample_replaces_a_reading_as_any_sample() {
    let rig = Rig::new("sample-cache-replace");
    rig.keep(&[5; 2_000]);
    let first = rig.speaking();
    let sample = rig.read_sample(english());
    assert_eq!(rig.outcome(first), Outcome::Replaced);
    rig.open();
    assert_eq!(rig.ended(sample), Outcome::Finished { cut: false });
    assert_eq!(rig.spoken().len(), 2, "only the first reading voiced");
    rig.silent();
}

#[test]
fn a_kept_sample_is_refused_while_a_dictation_records() {
    let rig = Rig::new("sample-cache-recording");
    rig.keep(&[5; 2_000]);
    let recording = rig.arbiter.record();
    let refusal = rig
        .read_with(Source::Sample(english()), Language::En, &[])
        .unwrap_err();
    assert_eq!(refusal, ReadError::Recording);
    drop(recording);
    assert_eq!(rig.heard(), 0);
}

#[test]
fn storing_removes_old_files_and_a_deletion_removes_the_folder() {
    let rig = Rig::new("sample-cache-stale");
    let kept = rig.keep(&[2; 100]);
    samples::store(&rig.samples_dir(), "0123.wav", &[1]).unwrap();
    std::fs::write(rig.samples_dir().join("old.wav.part"), b"x").unwrap();
    let id = rig.read_sample(english());
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(rig.files().len(), kept.len() + 2, "a hit removes nothing");

    let id = rig
        .read_with(Source::Sample(english()), Language::En, &["en-m1"])
        .unwrap();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    let mut expected = kept;
    expected.extend(rig.names(english(), Language::En, "en-m1"));
    expected.sort();
    until("the old files' removal", || rig.files() == expected);

    Model::delete(&*rig.model).unwrap();
    until("the deletion", || !rig.samples_dir().exists());
    assert!(rig.dir.exists(), "the model's folder stays");
}
