//! Which dictations lose their audio: Done ones whose start is `audio_days` or more ago. The
//! text is never removed, and the audio of a dictation still to be decoded never is. Done
//! dictations with the built-in prompt tag whose last paste (else start) is `prompt_days` or
//! more ago are removed whole.

use super::dictation::{Audio, Dictation, State};
use super::tags::PROMPT;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// How long something is kept: the `audio_days` and the `prompt_days` setting.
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
    dictation.audio == Audio::Kept && done_and_old(dictation, dictation.started_at, days, now)
}

/// Whether `dictation` is removed at `now`: it is Done, carries the prompt tag and was last
/// pasted (`Dictation::pasted_at`, else started) `days` or more ago. A time in the future is
/// never old.
pub fn removed(dictation: &Dictation, days: AudioDays, now: u64) -> bool {
    let since = dictation.pasted_at.unwrap_or(dictation.started_at);
    dictation.labels.iter().any(|id| id == PROMPT) && done_and_old(dictation, since, days, now)
}

fn done_and_old(dictation: &Dictation, since: u64, days: AudioDays, now: u64) -> bool {
    days.days().is_some_and(|days| {
        dictation.state == State::Done && now.saturating_sub(since) >= days * DAY_MS
    })
}

/// The ids of `dictations` that lose their audio at `now`, in their order.
pub fn expiring(dictations: &[Dictation], days: AudioDays, now: u64) -> Vec<&str> {
    dictations
        .iter()
        .filter(|d| loses_audio(d, days, now))
        .map(|d| d.id.as_str())
        .collect()
}

/// The ids of `dictations` that are removed at `now`, in their order.
pub fn removing(dictations: &[Dictation], days: AudioDays, now: u64) -> Vec<&str> {
    dictations
        .iter()
        .filter(|d| removed(d, days, now))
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

    fn prompt() -> Dictation {
        let mut d = done();
        d.labels = vec!["t0001".into(), PROMPT.into()];
        d
    }

    #[test]
    fn a_prompt_goes_at_exactly_n_days_and_not_a_millisecond_before() {
        for days in [AudioDays::One, AudioDays::Seven, AudioDays::Thirty] {
            let span = days.days().unwrap() * DAY_MS;
            let d = prompt();
            assert!(!removed(&d, days, START + span - 1), "{days:?} minus 1 ms");
            assert!(removed(&d, days, START + span), "{days:?} exactly");
            assert!(removed(&d, days, START + span + 1), "{days:?} plus 1 ms");
            assert!(!removed(&d, days, START), "just finished");
        }
        assert!(!removed(&prompt(), AudioDays::Forever, u64::MAX));
    }

    #[test]
    fn only_done_dictations_with_the_prompt_tag_are_removed() {
        let late = u64::MAX;
        for state in [
            State::Recording,
            State::Pending,
            State::Transcribing,
            State::Failed,
        ] {
            let mut d = prompt();
            d.state = state;
            assert!(!removed(&d, AudioDays::One, late), "{state:?}");
        }
        let mut untagged = prompt();
        untagged.labels = vec!["t0001".into()];
        assert!(
            !removed(&untagged, AudioDays::One, late),
            "the tag was taken off"
        );
        assert!(!removed(&done(), AudioDays::One, late), "never tagged");
        let mut lookalike = done();
        lookalike.labels = vec!["Prompt".into()];
        assert!(
            !removed(&lookalike, AudioDays::One, late),
            "only the id counts"
        );
        let mut no_audio = prompt();
        no_audio.audio = Audio::Expired;
        assert!(
            removed(&no_audio, AudioDays::One, late),
            "the audio does not matter"
        );
        let mut future = prompt();
        future.started_at = 10 * DAY_MS;
        assert!(!removed(&future, AudioDays::One, 0), "the clock went back");
        assert!(!removed(&future, AudioDays::One, 11 * DAY_MS - 1));
        assert!(removed(&future, AudioDays::One, 11 * DAY_MS));
    }

    #[test]
    fn removing_lists_the_prompt_ids_in_order() {
        let mut old = prompt();
        old.id = "old".into();
        let mut kept = done();
        kept.id = "kept".into();
        let mut new = prompt();
        new.id = "new".into();
        new.started_at = START + DAY_MS;
        let all = [old, kept, new];
        assert!(removing(&all, AudioDays::One, START + DAY_MS - 1).is_empty());
        assert_eq!(removing(&all, AudioDays::One, START + DAY_MS), ["old"]);
        assert_eq!(
            removing(&all, AudioDays::One, START + 2 * DAY_MS),
            ["old", "new"]
        );
        assert!(removing(&all, AudioDays::Forever, u64::MAX).is_empty());
        assert!(removing(&[], AudioDays::One, u64::MAX).is_empty());
    }

    #[test]
    fn a_pasted_prompt_counts_from_its_last_paste() {
        let pasted = START + 20 * DAY_MS;
        for days in [AudioDays::One, AudioDays::Seven, AudioDays::Thirty] {
            let span = days.days().unwrap() * DAY_MS;
            let mut d = prompt();
            d.pasted_at = Some(pasted);
            assert!(!removed(&d, days, pasted), "{days:?} just pasted");
            assert!(!removed(&d, days, pasted + span - 1), "{days:?} minus 1 ms");
            assert!(removed(&d, days, pasted + span), "{days:?} exactly");
        }
        let mut d = prompt();
        d.pasted_at = Some(pasted);
        assert!(!removed(&d, AudioDays::Forever, u64::MAX));
    }

    #[test]
    fn an_old_dictation_pasted_again_is_kept_and_its_audio_still_goes_by_its_start() {
        let mut d = prompt();
        let pasted = START + 100 * DAY_MS;
        d.pasted_at = Some(pasted);
        let now = pasted + DAY_MS / 4;
        assert!(!removed(&d, AudioDays::One, now), "pasted 6 h ago");
        assert!(
            loses_audio(&d, AudioDays::One, now),
            "the audio counts from the start"
        );
    }

    #[test]
    fn a_paste_time_in_the_future_or_before_the_start_is_taken_as_it_is() {
        let mut future = prompt();
        future.pasted_at = Some(10 * DAY_MS);
        assert!(!removed(&future, AudioDays::One, 0), "the clock went back");
        assert!(!removed(&future, AudioDays::One, 11 * DAY_MS - 1));
        assert!(removed(&future, AudioDays::One, 11 * DAY_MS));
        let mut early = prompt();
        early.started_at = 10 * DAY_MS;
        early.pasted_at = Some(0);
        assert!(
            removed(&early, AudioDays::One, DAY_MS),
            "the paste time wins"
        );
    }

    #[test]
    fn a_record_without_a_paste_time_reads_and_counts_from_its_start() {
        let mut d = prompt();
        d.pasted_at = None;
        let json = serde_json::to_string(&d).unwrap();
        assert!(!json.contains("pasted_at"), "{json}");
        let back: Dictation = serde_json::from_str(&json).unwrap();
        assert_eq!(back.pasted_at, None);
        assert!(!removed(&back, AudioDays::One, START + DAY_MS - 1));
        assert!(removed(&back, AudioDays::One, START + DAY_MS));
        d.pasted_at = Some(START + DAY_MS);
        let back: Dictation = serde_json::from_str(&serde_json::to_string(&d).unwrap()).unwrap();
        assert_eq!(back.pasted_at, Some(START + DAY_MS));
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
