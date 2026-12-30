//! What the start makes of each session folder the scan found, and the service of a dictation that
//! it ended to delete and could not delete: one interrupted by a quit, a crash or that delete goes back to Pending, marked recovered; one whose audio is gone keeps its
//! text. Pure: the caller writes, removes and reports.

use toolcrab_speech::SAMPLE_RATE;

use super::dictation::{self, Audio, Dictation, State};
use super::store::{Found, Wav, parse_id};
use super::worker::Failure;

#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    /// Use it as saved.
    Keep(Dictation),
    /// Use it and write it back.
    Save(Dictation),
    /// Remove the folder: an empty recording and nothing else.
    Remove,
    /// Leave the folder alone; it holds no dictation (at most a broken file moved aside).
    Skip,
}

/// The length of `samples` at [`SAMPLE_RATE`], in whole milliseconds.
fn millis(samples: u32) -> u64 {
    u64::from(samples) * 1000 / u64::from(SAMPLE_RATE)
}

/// The decision for one folder. The folder's name is the dictation's id.
pub fn decide(found: Found) -> Decision {
    let Found {
        id,
        dictation,
        error,
        broken_copy,
        wav,
    } = found;
    let audio = match wav {
        Wav::Samples(samples) => Ok(samples),
        Wav::Missing => Err("the recording is missing".to_string()),
        Wav::Broken(why) => Err(format!("the recording cannot be read: {why}")),
    };
    let Some(mut d) = dictation else {
        return match (audio, parse_id(&id)) {
            (Ok(0), _) if error.is_none() && !broken_copy => Decision::Remove,
            (Ok(samples), Some(started_at)) if samples > 0 => {
                let mut d = dictation::start(&[], id, started_at, None)
                    .expect("nothing else to collide with");
                d.duration_ms = millis(samples);
                d.recover().expect("a new dictation is recording");
                Decision::Save(d)
            }
            _ => Decision::Skip,
        };
    };
    let saved = d.clone();
    d.id = id;
    let interrupted = matches!(d.state, State::Recording | State::Transcribing);
    match audio {
        Ok(samples) if interrupted => {
            if d.state == State::Recording {
                d.duration_ms = millis(samples);
            }
            d.recover().expect("an interrupted dictation recovers");
        }
        Ok(_) => {}
        Err(why) if interrupted || d.state == State::Pending => {
            d.recovered |= interrupted;
            d.state = State::Failed;
            d.waiting = None;
            log::warn!("dictation {}: {why}", d.id);
            d.error = Some(why);
            d.failure = Some(Failure::Audio);
            d.audio = Audio::Expired;
        }
        Err(_) => d.audio = Audio::Expired,
    }
    if d == saved {
        Decision::Keep(d)
    } else {
        Decision::Save(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictation::Waiting;
    use crate::testing::{chunk, in_state};

    const ID: &str = "20261125T142233-7f3a";

    fn found(dictation: Option<Dictation>, wav: Wav) -> Found {
        Found {
            id: ID.into(),
            dictation,
            error: None,
            broken_copy: false,
            wav,
        }
    }

    fn with_text(state: State) -> Dictation {
        let mut d = in_state(state);
        d.chunks.push(chunk(0, 10, "Kept."));
        d.text = "Kept.".into();
        d.consumed = 10;
        d
    }

    fn saved(decision: Decision) -> Dictation {
        match decision {
            Decision::Save(d) => d,
            other => panic!("expected a save, got {other:?}"),
        }
    }

    #[test]
    fn a_recording_with_audio_becomes_pending_and_takes_its_length_from_the_wav() {
        let d = saved(decide(found(
            Some(with_text(State::Recording)),
            Wav::Samples(16_000 * 3 + 8),
        )));
        assert_eq!(
            (d.state, d.recovered, d.waiting),
            (State::Pending, true, None)
        );
        assert_eq!(d.duration_ms, 3_000, "half a millisecond is cut");
        assert_eq!(
            (d.text.as_str(), d.consumed, d.audio),
            ("Kept.", 10, Audio::Kept)
        );
    }

    #[test]
    fn a_transcription_with_audio_becomes_pending_and_keeps_its_length_and_chunks() {
        let d = saved(decide(found(
            Some(with_text(State::Transcribing)),
            Wav::Samples(1),
        )));
        assert_eq!((d.state, d.recovered), (State::Pending, true));
        assert_eq!(d.duration_ms, 5_000);
        assert_eq!((d.chunks.len(), d.consumed), (1, 10));
    }

    #[test]
    fn finished_and_waiting_dictations_with_audio_stay_as_they_are() {
        for state in [State::Pending, State::Done, State::Failed] {
            let mut d = with_text(state);
            if state == State::Pending {
                d.waiting = Some(Waiting::Downloading);
            }
            assert_eq!(
                decide(found(Some(d.clone()), Wav::Samples(80_000))),
                Decision::Keep(d)
            );
        }
    }

    #[test]
    fn a_dictation_still_to_decode_without_audio_fails_and_keeps_its_text() {
        for wav in [Wav::Missing, Wav::Broken("no RIFF/WAVE".into())] {
            for state in [State::Recording, State::Pending, State::Transcribing] {
                let mut before = with_text(state);
                if state == State::Pending {
                    before.waiting = Some(Waiting::NoModel);
                }
                let d = saved(decide(found(Some(before), wav.clone())));
                assert_eq!(
                    (d.state, d.audio, d.waiting),
                    (State::Failed, Audio::Expired, None),
                    "{state:?}"
                );
                assert_eq!(d.recovered, state != State::Pending, "{state:?}");
                assert_eq!(d.text, "Kept.");
                assert_eq!(d.failure, Some(Failure::Audio));
                let error = d.error.clone().unwrap();
                match &wav {
                    Wav::Missing => assert_eq!(error, "the recording is missing"),
                    _ => assert_eq!(error, "the recording cannot be read: no RIFF/WAVE"),
                }
                let mut retried = d.clone();
                assert!(retried.retry().is_err(), "no audio to retry with");
            }
        }
    }

    #[test]
    fn a_finished_dictation_without_audio_keeps_its_state_and_marks_the_audio_gone() {
        for state in [State::Done, State::Failed] {
            let d = saved(decide(found(Some(with_text(state)), Wav::Missing)));
            assert_eq!(
                (d.state, d.audio, d.text.as_str()),
                (state, Audio::Expired, "Kept.")
            );
            assert_eq!(d.error, in_state(state).error, "{state:?}");
            let mut expired = with_text(state);
            expired.audio = Audio::Expired;
            assert_eq!(
                decide(found(Some(expired.clone()), Wav::Missing)),
                Decision::Keep(expired)
            );
        }
    }

    #[test]
    fn a_wav_without_a_file_becomes_a_recovered_pending_dictation() {
        let d = saved(decide(found(None, Wav::Samples(24_000))));
        assert_eq!(d.id, ID);
        assert_eq!(
            d.started_at, 1_795_616_553_000,
            "the start's second, from the id"
        );
        assert_eq!(
            (d.state, d.recovered, d.duration_ms),
            (State::Pending, true, 1_500)
        );
        assert_eq!(
            (d.consumed, d.audio, d.app.clone(), d.model.clone()),
            (0, Audio::Kept, None, None)
        );
        assert!(d.chunks.is_empty() && d.text.is_empty() && d.labels.is_empty());
    }

    #[test]
    fn a_wav_next_to_a_broken_file_is_recovered_and_the_copy_stays() {
        let mut broken = found(None, Wav::Samples(16_000));
        broken.error = Some("moved to …".into());
        broken.broken_copy = true;
        assert_eq!(saved(decide(broken.clone())).duration_ms, 1_000);
        broken.wav = Wav::Samples(0);
        assert_eq!(
            decide(broken.clone()),
            Decision::Skip,
            "removing would take the broken copy"
        );
        broken.error = None;
        assert_eq!(
            decide(broken),
            Decision::Skip,
            "a later start, the copy moved aside before, still keeps it"
        );
    }

    #[test]
    fn an_empty_wav_alone_is_removed_and_a_folder_without_either_is_left() {
        assert_eq!(decide(found(None, Wav::Samples(0))), Decision::Remove);
        assert_eq!(decide(found(None, Wav::Missing)), Decision::Skip);
        assert_eq!(
            decide(found(None, Wav::Broken("short".into()))),
            Decision::Skip
        );
    }

    #[test]
    fn the_folder_name_wins_over_the_id_in_the_file() {
        let mut d = with_text(State::Done);
        d.id = "20200101T000000-0000".into();
        let fixed = saved(decide(found(Some(d), Wav::Samples(1))));
        assert_eq!(fixed.id, ID);
        assert_eq!(fixed.state, State::Done);
    }
}
