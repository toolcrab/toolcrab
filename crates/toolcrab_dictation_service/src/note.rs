//! The panel's line after a quiet stop ([`crate::DictationHandle::stop_quietly`]): that the
//! recording is kept in the list, or that nothing was heard, for `[dictation] saved_note_seconds`.

use super::{Controller, State};

/// What the panel says about the dictation stopped quietly ([`crate::Snapshot::saved_note`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedNote {
    /// The dictation stopped.
    pub id: String,
    pub state: NoteState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteState {
    /// Its words are still being decoded: whether it is kept is not known yet.
    Saving,
    /// It is kept in the list, or waits there for the speech model; shown until `until_ms`
    /// ([`crate::Clock::now_ms`]).
    Saved { until_ms: u64 },
    /// No words were heard, so it was deleted; shown until `until_ms`.
    NothingHeard { until_ms: u64 },
}

impl NoteState {
    /// When it goes by itself; `None` while saving.
    pub fn until_ms(self) -> Option<u64> {
        match self {
            Self::Saving => None,
            Self::Saved { until_ms } | Self::NothingHeard { until_ms } => Some(until_ms),
        }
    }
}

impl Controller {
    /// The note for `id` just stopped quietly: saved at once when it stays in the list for now
    /// (`kept`: a continuation, or one waiting for the speech model, which may still turn out
    /// empty: [`Self::note_decoded`]), else saving. None with `saved_note_seconds = 0`.
    pub(super) fn note_stopped(&mut self, id: &str, kept: bool) {
        let ms = self.settings.saved_note_ms();
        self.saved_note = (ms > 0).then(|| SavedNote {
            id: id.into(),
            state: if kept {
                NoteState::Saved {
                    until_ms: self.clock.now_ms() + ms,
                }
            } else {
                NoteState::Saving
            },
        });
        self.dirty = true;
    }

    /// The decoding of `id` ended: kept, or deleted as `empty`, which also takes back a note
    /// that says saved, or that said so until its time was up. One the user `closed` does not
    /// come back, nor does one in place of another's: of several empty ones in a row only the
    /// last is reported. While another dictation is at work (`other_at_work`) an empty one is
    /// not reported at all, and its note goes.
    pub(super) fn note_decoded(&mut self, id: &str, empty: bool, closed: bool) {
        if empty && self.other_at_work() {
            if self.saved_note.as_ref().is_some_and(|n| n.id == id) {
                self.note_close();
            }
            return;
        }
        let until_ms = self.clock.now_ms() + self.settings.saved_note_ms();
        if empty && !closed && self.saved_note.is_none() {
            self.note_stopped(id, true);
        }
        if let Some(note) = self
            .saved_note
            .as_mut()
            .filter(|n| n.id == id && (empty || n.state == NoteState::Saving))
        {
            note.state = if empty {
                NoteState::NothingHeard { until_ms }
            } else {
                NoteState::Saved { until_ms }
            };
            self.dirty = true;
        }
    }

    /// Whether a dictation is recording, in review or on its way to its text, so that "nothing
    /// heard" would seem to be about it. One recovered is never handed on, so it does not count.
    fn other_at_work(&self) -> bool {
        self.recording.is_some()
            || self.review.is_some()
            || self
                .list
                .iter()
                .any(|d| !d.recovered && matches!(d.state, State::Pending | State::Transcribing))
    }

    /// Moves the note on: gone when its time is up at `now` or its dictation went, saved when
    /// that failed or waits for the speech model.
    pub(super) fn note_due(&mut self, now: u64) {
        let Some(note) = &self.saved_note else {
            return;
        };
        let dictation = self.index(&note.id).map(|i| &self.list[i]);
        match note.state {
            NoteState::Saving if dictation.is_none() => self.note_close(),
            NoteState::Saving
                if dictation.is_some_and(|d| d.state == State::Failed || d.waiting.is_some()) =>
            {
                let id = note.id.clone();
                self.note_decoded(&id, false, false);
            }
            NoteState::Saving => {}
            other if other.until_ms().is_some_and(|at| at <= now) => self.note_close(),
            _ => {}
        }
    }

    /// When the note goes by itself.
    pub(super) fn note_until(&self) -> Option<u64> {
        self.saved_note.as_ref()?.state.until_ms()
    }

    pub(super) fn note_close(&mut self) {
        if self.saved_note.take().is_some() {
            self.dirty = true;
        }
    }
}
