//! When the recording dictation gets a draft of its unfinished end, and when drafts stop for
//! being too slow to keep up with the speech.

use toolcrab_speech::SAMPLE_RATE;

/// A draft is asked for once the recording grew by this much since the last one (1 s). Ours.
pub const DRAFT_STEP: u32 = SAMPLE_RATE;
/// Slow drafts in a row that switch drafts off: one slow draft may be the GPU warming up. Ours.
pub const SLOW_IN_ROW: u8 = 2;

/// The drafts of one recording.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Drafts {
    /// The recorded length the last draft asked for went to.
    to: u32,
    /// ... and the one before it.
    before: u32,
    /// Slow drafts in a row.
    slow: u8,
    /// No more drafts in this recording.
    off: bool,
    /// Where the speech of the last draft decoded ends; 0 when no draft stands.
    speech_to: u32,
}

impl Drafts {
    /// Drafts that never come.
    pub fn off() -> Self {
        Self {
            off: true,
            ..Self::default()
        }
    }

    pub fn is_off(&self) -> bool {
        self.off
    }

    /// A draft of the recording up to `flushed` samples is due.
    pub fn due(&self, flushed: u32) -> bool {
        !self.off && flushed.saturating_sub(self.to) >= DRAFT_STEP
    }

    /// Where the speech of the last draft decoded ends (`Job::drafted_to`).
    pub fn speech_to(&self) -> u32 {
        self.speech_to
    }

    /// A draft decoded the speech up to `speech_to`, shown or not: the same speech is not decoded
    /// again.
    pub fn decoded(&mut self, speech_to: u32) {
        self.speech_to = speech_to;
    }

    /// The draft shown was replaced by its chunk: a draft of what is left is new.
    pub fn cleared(&mut self) {
        self.speech_to = 0;
    }

    /// A draft up to `to` was asked for.
    pub fn asked(&mut self, to: u32) {
        (self.before, self.to) = (self.to, to);
    }

    /// The draft up to `to` took `took_ms` to decode. It is slow when that is longer than the
    /// audio it added since the draft before: drafts that cannot keep up with the speech. After
    /// `SLOW_IN_ROW` slow ones in a row drafts are off for good; true when this one turned them
    /// off. A draft for an older ask (`to` is not the last ask) is not counted.
    pub fn took(&mut self, to: u32, took_ms: u64) -> bool {
        if self.off || to != self.to {
            return false;
        }
        let added_ms = u64::from(to.saturating_sub(self.before)) * 1000 / u64::from(SAMPLE_RATE);
        self.slow = if took_ms > added_ms { self.slow + 1 } else { 0 };
        self.off = self.slow >= SLOW_IN_ROW;
        self.off
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u32 = SAMPLE_RATE / 1000;

    /// `Drafts` after drafts asked at each of `asks` (ms), each taking its `took` ms.
    fn after(asks: &[(u32, u64)]) -> (Drafts, Vec<bool>) {
        let mut d = Drafts::default();
        let turned = asks
            .iter()
            .map(|&(at, took)| {
                d.asked(at * MS);
                d.took(at * MS, took)
            })
            .collect();
        (d, turned)
    }

    #[test]
    fn a_draft_is_due_one_step_after_the_last_ask() {
        let mut d = Drafts::default();
        assert!(!d.due(0));
        assert!(!d.due(DRAFT_STEP - 1));
        assert!(d.due(DRAFT_STEP), "exactly one step");
        d.asked(2_500 * MS);
        assert!(!d.due(2_500 * MS + DRAFT_STEP - 1));
        assert!(d.due(2_500 * MS + DRAFT_STEP));
        assert!(!Drafts::off().due(u32::MAX));
        d.asked(u32::MAX);
        assert!(!d.due(u32::MAX), "no overflow");
    }

    #[test]
    fn two_slow_drafts_in_a_row_turn_drafts_off() {
        let (d, turned) = after(&[(1_000, 1_001), (2_000, 1_001)]);
        assert!(d.is_off());
        assert_eq!(turned, [false, true], "the second one turns them off");
        assert!(!d.due(60_000 * MS));
    }

    #[test]
    fn a_draft_exactly_as_long_as_its_audio_keeps_up() {
        let (d, _) = after(&[(1_000, 1_000), (2_000, 1_000), (3_500, 1_500)]);
        assert!(!d.is_off());
    }

    #[test]
    fn the_added_audio_is_counted_from_the_draft_before() {
        // 3 s since the last ask: 2.9 s is fast enough; then 1 s of audio in 1.2 s is slow.
        let (d, _) = after(&[(1_000, 900), (4_000, 2_900), (5_000, 1_200)]);
        assert!(!d.is_off());
        let (d, _) = after(&[(1_000, 900), (4_000, 3_100), (5_000, 1_200)]);
        assert!(d.is_off());
    }

    #[test]
    fn one_slow_draft_among_fast_ones_changes_nothing() {
        let asks: Vec<(u32, u64)> = (1..=12)
            .map(|k| (k * 1_000, if k % 2 == 0 { 5_000 } else { 400 }))
            .collect();
        let (d, turned) = after(&asks);
        assert!(!d.is_off());
        assert!(turned.iter().all(|t| !t));
    }

    #[test]
    fn drafts_once_off_stay_off_however_fast_later_ones_are() {
        let mut d = after(&[(1_000, 2_000), (2_000, 2_000)]).0;
        for k in 3..10 {
            d.asked(k * 1_000 * MS);
            assert!(!d.took(k * 1_000 * MS, 1));
            assert!(d.is_off());
        }
    }

    #[test]
    fn a_draft_for_an_older_ask_is_not_counted() {
        let mut d = Drafts::default();
        d.asked(1_000 * MS);
        d.took(1_000 * MS, 5_000);
        d.asked(2_000 * MS);
        assert!(!d.took(1_000 * MS, 5_000), "stale");
        assert!(!d.is_off());
        assert!(d.took(2_000 * MS, 5_000));
    }
}
