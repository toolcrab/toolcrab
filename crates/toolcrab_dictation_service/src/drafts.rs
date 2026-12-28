//! When the recording dictation gets a draft of its unfinished end: the pace follows how long
//! drafts take on this machine, and drafts stop when they are too slow.

use toolcrab_speech::SAMPLE_RATE;

/// The first draft is asked for once this much is recorded, and never sooner than this much
/// after the last ask (0.5 s). Ours.
pub const DRAFT_STEP_MIN: u32 = SAMPLE_RATE / 2;
/// A draft that took longer than this is too slow; exactly this is not. Ours.
pub const DRAFT_TOO_SLOW_MS: u64 = 3_000;
/// Too slow drafts in a row that switch drafts off: one may be the GPU warming up. Ours.
pub const SLOW_IN_ROW: u8 = 2;
/// The pause after a draft's last speech ([`toolcrab_speech::pipeline::Draft::silence`]) from
/// which a voice command it ends with is done without waiting for its final chunk: 300 ms. Over
/// [`toolcrab_speech::pipeline::SPAN_CLOSED`], so a running span never does it; Silero closes a
/// span only after 500 ms of silence anyway. Ours.
pub const COMMAND_SILENCE: u32 = SAMPLE_RATE * 3 / 10;

/// The drafts of one recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drafts {
    /// The recorded length the last draft asked for went to.
    to: u32,
    /// The audio to record after `to` before the next draft: twice what the last one took.
    step: u32,
    /// Too slow drafts in a row.
    slow: u8,
    /// No more drafts in this recording.
    off: bool,
    /// Where the speech of the last draft decoded ends; 0 when no draft stands.
    speech_to: u32,
}

impl Default for Drafts {
    fn default() -> Self {
        Self {
            to: 0,
            step: DRAFT_STEP_MIN,
            slow: 0,
            off: false,
            speech_to: 0,
        }
    }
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
        !self.off && flushed.saturating_sub(self.to) >= self.step
    }

    /// Where the speech of the last draft decoded ends.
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

    /// `to` is where the last draft asked for went to: a draft up to it is not stale.
    pub fn is_last_ask(&self, to: u32) -> bool {
        to == self.to
    }

    /// A draft up to `to` was asked for.
    pub fn asked(&mut self, to: u32) {
        self.to = to;
    }

    /// The draft up to `to` took `took_ms`. The next draft comes once twice that time in audio is
    /// recorded, never sooner than [`DRAFT_STEP_MIN`]. After [`SLOW_IN_ROW`] too slow ones in a row
    /// ([`DRAFT_TOO_SLOW_MS`]) drafts are off for good; true when this one turned them off.
    /// `ended` (it was ended before it was done) and a draft for an older ask (`to` is not the
    /// last ask) change nothing.
    pub fn took(&mut self, to: u32, took_ms: u64, ended: bool) -> bool {
        if self.off || ended || to != self.to {
            return false;
        }
        let samples = took_ms.saturating_mul(2 * u64::from(SAMPLE_RATE)) / 1000;
        self.step = u32::try_from(samples)
            .unwrap_or(u32::MAX)
            .max(DRAFT_STEP_MIN);
        let slow = took_ms > DRAFT_TOO_SLOW_MS;
        self.slow = if slow { self.slow.saturating_add(1) } else { 0 };
        self.off = self.slow >= SLOW_IN_ROW;
        self.off
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u32 = SAMPLE_RATE / 1000;

    /// `Drafts` after one draft asked at 10 s that took `took_ms`.
    fn after_one(took_ms: u64) -> Drafts {
        let mut d = Drafts::default();
        d.asked(10_000 * MS);
        d.took(10_000 * MS, took_ms, false);
        d
    }

    /// The audio from the last ask to the next draft, in samples.
    fn step(d: &Drafts) -> u32 {
        (d.to..=u32::MAX).find(|&n| d.due(n)).unwrap() - d.to
    }

    #[test]
    fn the_first_draft_is_due_at_the_shortest_step() {
        let d = Drafts::default();
        assert!(!d.due(0));
        assert!(!d.due(DRAFT_STEP_MIN - 1), "one sample short");
        assert!(d.due(DRAFT_STEP_MIN), "exactly the step");
        assert!(d.due(u32::MAX));
        assert!(!Drafts::off().due(u32::MAX));
    }

    #[test]
    fn the_next_step_is_twice_the_last_draft_never_under_the_shortest() {
        assert_eq!(step(&after_one(0)), DRAFT_STEP_MIN);
        let half = u64::from(DRAFT_STEP_MIN / 2 / MS);
        assert_eq!(step(&after_one(half - 1)), DRAFT_STEP_MIN);
        assert_eq!(step(&after_one(half)), DRAFT_STEP_MIN);
        assert_eq!(step(&after_one(half + 1)), DRAFT_STEP_MIN + 2 * MS);
        assert_eq!(step(&after_one(1_500)), 3 * SAMPLE_RATE);
    }

    #[test]
    fn the_step_follows_the_last_draft_not_the_slowest() {
        let mut d = after_one(2_000);
        assert_eq!(step(&d), 4 * SAMPLE_RATE);
        d.asked(20_000 * MS);
        d.took(20_000 * MS, 100, false);
        assert_eq!(step(&d), DRAFT_STEP_MIN, "a fast machine is fast again");
    }

    #[test]
    fn exactly_the_limit_is_not_too_slow_one_ms_more_is() {
        let mut d = Drafts::default();
        for k in 1..=5 {
            d.asked(k * 10_000 * MS);
            assert!(!d.took(k * 10_000 * MS, DRAFT_TOO_SLOW_MS, false));
        }
        assert!(!d.is_off());
        d.asked(60_000 * MS);
        assert!(!d.took(60_000 * MS, DRAFT_TOO_SLOW_MS + 1, false));
        d.asked(70_000 * MS);
        assert!(
            d.took(70_000 * MS, DRAFT_TOO_SLOW_MS + 1, false),
            "the second in a row"
        );
        assert!(d.is_off());
        assert!(!d.due(u32::MAX));
    }

    #[test]
    fn one_too_slow_draft_among_fast_ones_changes_nothing() {
        let mut d = Drafts::default();
        for k in 1..=12 {
            let took = if k % 2 == 0 { 10_000 } else { 400 };
            d.asked(k * 10_000 * MS);
            assert!(!d.took(k * 10_000 * MS, took, false), "{k}");
        }
        assert!(!d.is_off());
    }

    #[test]
    fn ended_drafts_alone_never_turn_drafts_off() {
        let mut d = Drafts::default();
        for k in 1..=20 {
            d.asked(k * 10_000 * MS);
            assert!(!d.took(k * 10_000 * MS, 60_000, true), "{k}");
        }
        assert!(!d.is_off());
        assert_eq!(step(&d), DRAFT_STEP_MIN, "nor pace them");
    }

    #[test]
    fn an_ended_draft_leaves_the_step_as_it_was() {
        let mut d = after_one(1_500);
        d.asked(20_000 * MS);
        d.took(20_000 * MS, 100, true);
        assert_eq!(step(&d), 3 * SAMPLE_RATE);
        d.asked(30_000 * MS);
        d.took(30_000 * MS, 60_000, true);
        assert_eq!(step(&d), 3 * SAMPLE_RATE);
    }

    /// Whether drafts that took these (ms; `None`: ended) one after another turn drafts off.
    fn turned_off(drafts: &[Option<u64>]) -> bool {
        let mut d = Drafts::default();
        for (k, took) in (1..).zip(drafts) {
            d.asked(k * 10_000 * MS);
            d.took(k * 10_000 * MS, took.unwrap_or(1), took.is_none());
        }
        d.is_off()
    }

    #[test]
    fn an_ended_draft_neither_counts_nor_breaks_a_slow_row() {
        let (slow, fast) = (Some(DRAFT_TOO_SLOW_MS + 1), Some(DRAFT_TOO_SLOW_MS));
        assert!(
            turned_off(&[slow, None, slow]),
            "ended does not reset the row"
        );
        assert!(turned_off(&[slow, None, None, None, slow]));
        assert!(!turned_off(&[slow, fast, slow]), "a fast one does");
        assert!(!turned_off(&[slow, None]));
        assert!(!turned_off(&[None, slow, None]));
    }

    #[test]
    fn drafts_once_off_stay_off_however_fast_later_ones_are() {
        let mut d = Drafts::default();
        for k in 1..=2 {
            d.asked(k * 10_000 * MS);
            d.took(k * 10_000 * MS, 5_000, false);
        }
        assert!(d.is_off());
        for k in 3..10 {
            d.asked(k * 10_000 * MS);
            assert!(!d.took(k * 10_000 * MS, 1, false));
            assert!(d.is_off());
            assert!(!d.due(u32::MAX));
        }
    }

    #[test]
    fn a_draft_for_an_older_ask_changes_nothing() {
        let mut d = Drafts::default();
        d.asked(10_000 * MS);
        d.took(10_000 * MS, 5_000, false);
        d.asked(20_000 * MS);
        let before = d.clone();
        assert!(!d.took(10_000 * MS, 5_000, false), "stale");
        assert!(!d.took(10_000 * MS, 0, false), "stale and fast");
        assert_eq!(d, before, "neither the step nor the count");
        assert!(d.took(20_000 * MS, 5_000, false));
    }

    #[test]
    fn a_running_span_never_has_the_pause_of_a_command() {
        const { assert!(COMMAND_SILENCE > toolcrab_speech::pipeline::SPAN_CLOSED) };
    }

    #[test]
    fn only_the_last_ask_stands() {
        let mut d = Drafts::default();
        assert!(d.is_last_ask(0), "none asked yet");
        d.asked(10_000 * MS);
        assert!(d.is_last_ask(10_000 * MS));
        assert!(!d.is_last_ask(10_000 * MS - 1));
        assert!(!d.is_last_ask(10_000 * MS + 1));
        d.asked(20_000 * MS);
        assert!(!d.is_last_ask(10_000 * MS), "stale");
    }

    #[test]
    fn no_overflow_at_the_ends() {
        let mut d = Drafts::default();
        d.asked(u32::MAX);
        assert!(!d.due(u32::MAX));
        assert!(!d.took(u32::MAX, u64::MAX, false));
        assert!(!d.due(u32::MAX));
        let mut d = Drafts::default();
        d.asked(0);
        d.took(0, u64::MAX, false);
        assert!(!d.due(u32::MAX - 1));
        assert!(d.due(u32::MAX), "the step saturates");
        d.asked(1);
        assert!(d.took(1, u64::MAX, false), "the second too slow in a row");
    }
}
