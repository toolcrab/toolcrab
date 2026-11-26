//! Which dictations lose their audio: Done ones whose start is `audio_days` or more ago. The
//! text is never removed, and the audio of a dictation still to be decoded never is.

use super::dictation::{Audio, Dictation, State};

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// The `audio_days` setting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AudioDays {
    One,
    #[default]
    Seven,
    Thirty,
    Forever,
}

impl AudioDays {
    pub const ALL: [Self; 4] = [Self::One, Self::Seven, Self::Thirty, Self::Forever];

    /// The config word.
    pub fn as_config(self) -> &'static str {
        match self {
            Self::One => "1",
            Self::Seven => "7",
            Self::Thirty => "30",
            Self::Forever => "forever",
        }
    }

    pub fn from_config(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|days| days.as_config() == word)
    }

    /// Whole days; `None` for `Forever`.
    pub fn days(self) -> Option<u64> {
        match self {
            Self::One => Some(1),
            Self::Seven => Some(7),
            Self::Thirty => Some(30),
            Self::Forever => None,
        }
    }
}

/// Whether `dictation` loses its audio at `now` (unix ms): it is Done, still has its audio and
/// started `days` or more ago. A start in the future (the clock went back) is never old.
pub fn loses_audio(dictation: &Dictation, days: AudioDays, now: u64) -> bool {
    let Some(days) = days.days() else {
        return false;
    };
    dictation.state == State::Done
        && dictation.audio == Audio::Kept
        && now.saturating_sub(dictation.started_at) >= days * DAY_MS
}

/// The ids of `dictations` that lose their audio at `now`, in their order.
pub fn expiring(dictations: &[Dictation], days: AudioDays, now: u64) -> Vec<&str> {
    dictations
        .iter()
        .filter(|d| loses_audio(d, days, now))
        .map(|d| d.id.as_str())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::dictation::tests::in_state;

    const START: u64 = 1_000;

    fn done() -> Dictation {
        in_state(State::Done)
    }

    #[test]
    fn audio_goes_at_exactly_n_days_and_not_a_millisecond_before() {
        for days in [AudioDays::One, AudioDays::Seven, AudioDays::Thirty] {
            let span = days.days().unwrap() * DAY_MS;
            let d = done();
            assert_eq!(d.started_at, START);
            assert!(
                !loses_audio(&d, days, START + span - 1),
                "{days:?} minus 1 ms"
            );
            assert!(loses_audio(&d, days, START + span), "{days:?} exactly");
            assert!(
                loses_audio(&d, days, START + span + 1),
                "{days:?} plus 1 ms"
            );
            assert!(!loses_audio(&d, days, START), "just finished");
        }
    }

    #[test]
    fn forever_keeps_every_recording() {
        assert!(!loses_audio(&done(), AudioDays::Forever, u64::MAX));
    }

    #[test]
    fn only_done_dictations_with_audio_lose_it() {
        let late = u64::MAX;
        for state in [
            State::Recording,
            State::Pending,
            State::Transcribing,
            State::Failed,
        ] {
            assert!(
                !loses_audio(&in_state(state), AudioDays::One, late),
                "{state:?}"
            );
        }
        let mut gone = done();
        gone.audio = Audio::Expired;
        assert!(!loses_audio(&gone, AudioDays::One, late), "already expired");
        let mut recovered = done();
        recovered.recovered = true;
        assert!(loses_audio(&recovered, AudioDays::One, late));
    }

    #[test]
    fn a_start_in_the_future_is_not_old() {
        let mut d = done();
        d.started_at = 10 * DAY_MS;
        assert!(!loses_audio(&d, AudioDays::One, 0));
    }

    #[test]
    fn expiring_lists_the_ids_in_order() {
        let mut old = done();
        old.id = "old".into();
        let mut new = done();
        new.id = "new".into();
        new.started_at = START + DAY_MS;
        let mut failed = in_state(State::Failed);
        failed.id = "failed".into();
        let all = [old, failed, new];
        assert_eq!(expiring(&all, AudioDays::One, START + DAY_MS), ["old"]);
        assert_eq!(
            expiring(&all, AudioDays::One, START + 2 * DAY_MS),
            ["old", "new"]
        );
        assert!(expiring(&all, AudioDays::Forever, u64::MAX).is_empty());
        assert!(expiring(&[], AudioDays::One, u64::MAX).is_empty());
    }

    #[test]
    fn config_words_round_trip() {
        for days in AudioDays::ALL {
            assert_eq!(AudioDays::from_config(days.as_config()), Some(days));
        }
        assert_eq!(AudioDays::from_config("0"), None);
        assert_eq!(AudioDays::from_config("Forever"), None);
        assert_eq!(AudioDays::default(), AudioDays::Seven);
    }
}
