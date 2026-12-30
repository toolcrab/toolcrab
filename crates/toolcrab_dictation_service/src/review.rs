//! Review after Stop (`[dictation] after_stop = review`): a stopped dictation is not delivered; the
//! panel shows its text to edit, then pastes it into the app it started in on the user's word,
//! copies it, closes, or records more words into it (a continuation). The words, the rule of a lost
//! review and the controller's steps, with those of every paste ([`Pending`]).

use std::sync::mpsc;

use anyhow::Context;
use toolcrab_core::notice::{Glyph, Label, Notice, Tone};
use toolcrab_platform::{AppId, KeysDone};
use toolcrab_speech::wav::{self, WavSink};

use super::deliver::{self, Pending, Phase};
use super::{
    COPIED, Controller, DELETE_FAILED, Dictation, ENTER_FAILED, Error, Fault, Msg,
    NOT_PASTED_ACCESS, NOT_PASTED_APP, NOT_PASTED_ELEVATED, NOT_PASTED_GONE, NOT_SENT, NOTICE,
    PASTE_DELAY_MS, PASTE_FAILED, Refusal, SAVE_FAILED, SAVED, State,
};

/// What a stopped dictation does (`[dictation] after_stop`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AfterStop {
    /// Delivered once transcribed ([`deliver::decide`]).
    #[default]
    Paste,
    /// Delivered as `Paste`; a paste that happened is followed by an Enter ([`SEND_DELAY_MS`]).
    PasteAndSend,
    /// Kept in review ([`crate::Snapshot::review`]) until the user pastes, copies or closes it.
    Review,
}

impl AfterStop {
    pub const ALL: [Self; 3] = [Self::Paste, Self::PasteAndSend, Self::Review];

    pub fn as_config(self) -> &'static str {
        match self {
            Self::Paste => "paste",
            Self::PasteAndSend => "paste_and_send",
            Self::Review => "review",
        }
    }

    pub fn from_config(word: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|after| after.as_config() == word)
    }

    /// What it does where the review panel can show (`panel`:
    /// [`toolcrab_platform::Capability::OverlayWindows`]) or not: `Review` is `Paste` without it,
    /// as nothing would show the text.
    pub fn with_panel(self, panel: bool) -> Self {
        if panel || self != Self::Review {
            self
        } else {
            Self::Paste
        }
    }
}

/// What the stop of a dictation does by `after`: one started with Toolcrab itself in front
/// ([`crate::Snapshot::recording_in_toolcrab`]) has nothing to paste into and is kept in review.
/// Its automatic actions still run there.
pub fn ending(after: AfterStop, in_toolcrab: bool) -> AfterStop {
    if in_toolcrab {
        AfterStop::Review
    } else {
        after
    }
}

/// What the dictation hotkey does while a review's text is ready (`[dictation] review_hotkey`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReviewHotkey {
    /// The Paste button's action.
    #[default]
    Paste,
    /// The Paste and send button's action; `Paste` where sending is not offered.
    PasteAndSend,
    /// Starts the next dictation, which ends the review.
    NewDictation,
}

impl ReviewHotkey {
    pub const ALL: [Self; 3] = [Self::Paste, Self::PasteAndSend, Self::NewDictation];

    pub fn as_config(self) -> &'static str {
        match self {
            Self::Paste => "paste",
            Self::PasteAndSend => "paste_and_send",
            Self::NewDictation => "new_dictation",
        }
    }

    pub fn from_config(word: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|press| press.as_config() == word)
    }
}

/// The dictation in review: from its stop, or from a continuation begun with no review open, until
/// a paste lands, a copy, a close, the next start, its delete, a failed or empty transcription.
/// With [`AfterStop::Paste`] or [`AfterStop::PasteAndSend`] only from the start of its automatic
/// actions (`[dictation] auto_actions`) until they deliver it. Never kept across restarts of the
/// service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    /// The dictation; its text and state are in [`crate::Snapshot::dictations`] (it may still be
    /// transcribing).
    pub id: String,
    /// The app in front at its start ([`Dictation::app`]); `None` when unknown, or when it no
    /// longer runs as a continuation opens the review.
    pub app: Option<AppId>,
    /// Paste and paste-and-send are offered: this session sends the paste keys and brings
    /// another app to the front, and `app` is known. False (Wayland, an unknown app, a dictation
    /// started in Toolcrab): copy only, and a paste call copies and closes.
    pub can_paste: bool,
    pub state: ReviewState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewState {
    /// Waiting for the user.
    Open,
    /// The text is on the clipboard; `app` is brought to the front, the paste keys follow and,
    /// with `send`, an Enter. Only a close is taken meanwhile.
    Pasting { send: bool },
    /// The last paste did not happen; the text is on the clipboard, the review stays open.
    Failed(ReviewFailure),
    /// The result of the automatic actions of a paste-and-send (`[dictation] send_preview`): pasted
    /// and sent by itself at `until_ms` ([`crate::Clock::now_ms`]) unless held first.
    Sending { until_ms: u64 },
    /// More words are recorded into it ([`Dictation::continued`]), then decoded; `Open` again once
    /// they are in its text or cancelled. Every review call is refused meanwhile, a close too; Stop
    /// and Cancel are those of a recording.
    Continuing,
}

/// Why a paste from review did not happen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewFailure {
    /// Toolcrab may not send the paste keys (Accessibility on macOS, the portal on Linux).
    NoAccess,
    /// The app is not running any more, has no window, or the system refused to bring it
    /// forward; the system's reason.
    AppGone(String),
    /// The app did not come to the front within [`ACTIVATE_WAIT_MS`].
    NotInFront,
    /// The app runs as administrator and Toolcrab does not: it takes no keys from Toolcrab.
    Elevated,
    /// The paste or the Enter could not be sent; the system's reason.
    Failed(String),
}

/// How long the app may take to come to the front after the request: 1 s. Ours.
pub const ACTIVATE_WAIT_MS: u64 = 1_000;
/// From the paste keys to the Enter of a paste-and-send (review or [`AfterStop::PasteAndSend`]):
/// 250 ms, so that the app has taken the pasted text (some read the clipboard asynchronously)
/// before Enter sends it. Ours.
pub const SEND_DELAY_MS: u64 = 250;
/// How long the answer to sent keys may take before they count as not sent, on
/// [`crate::Clock::monotonic_ms`]: the Linux portal's limit for sending them after the ask, on the
/// same clock, plus [`KEYS_SEND_MS`], 3 s; the keys never go out later.
pub const KEYS_ANSWER_MS: u64 =
    toolcrab_platform::linux::remote_desktop::KEYS_LIMIT.as_millis() as u64 + KEYS_SEND_MS;
/// From the portal's decision to send the keys to their answer here: the key presses and the
/// wake-up. Ours.
const KEYS_SEND_MS: u64 = 500;

/// How long the result of the automatic actions is shown before a paste-and-send: 2 s. Ours.
pub const SEND_PREVIEW_MS: u64 = 2_000;

/// Whether review of a dictation started in `origin` is lost now that `front` is in front and
/// Toolcrab is active or not: another known app took the front. Toolcrab itself (the user
/// clicked into the panel) and the origin keep it; an unknown origin or front never loses it.
pub fn lost(origin: Option<&AppId>, front: Option<&AppId>, toolcrab_active: bool) -> bool {
    match (origin, front) {
        (Some(origin), Some(front)) => !toolcrab_active && front != origin,
        _ => false,
    }
}

impl Controller {
    /// Refuses a call for `id` unless it is in review, no continuation records or is decoded
    /// and, unless `closing`, no paste is under way.
    pub(super) fn in_review(&self, id: &str, closing: bool) -> Result<(), Error> {
        match &self.review {
            Some(review) if review.id == id => match review.state {
                ReviewState::Continuing => Err(Error::Continuing),
                ReviewState::Pasting { .. } if !closing => Err(Error::Pasting),
                _ => Ok(()),
            },
            _ => Err(Error::NoReview(id.into())),
        }
    }

    /// Records more words into `id` in review, to go into `text` (the field's text, saved as the
    /// edit first; `None`: its text) at byte offset `at` ([`crate::dictation::caret`]; `None`: the
    /// end) once decoded. Refused while anything records, a paste or a send is under way or a text
    /// action works on it. With no review open, a done `id` opens its own, continued from
    /// Toolcrab's window: it pastes into the app it started in while that app runs
    /// ([`Self::open_review`]); where the panel cannot show, none opens and the text is delivered
    /// once decoded.
    ///
    /// Decision record: `docs/adr/0081-dictation-review-and-continuation.md`.
    pub(super) fn review_continue(
        &mut self,
        id: &str,
        text: Option<&str>,
        at: Option<usize>,
    ) -> Result<(), Error> {
        if self.recording.is_some() {
            return Err(Refusal::AlreadyRecording.into());
        }
        self.note_close();
        let reopen = self.review.is_none();
        let done = self
            .index(id)
            .is_some_and(|i| self.list[i].state == State::Done);
        if !reopen {
            self.in_review(id, false)?;
        } else if !done {
            return Err(Error::NoReview(id.into()));
        }
        if self.preview_due().is_some() {
            return Err(Error::Sending);
        }
        self.not_rewriting(id)?;
        let i = self.index(id).ok_or_else(|| Error::Unknown(id.into()))?;
        let field = text.map_or_else(|| self.list[i].text.clone(), str::to_string);
        let at = at.unwrap_or(field.len());
        self.list[i].clone().resume(&field, at, 0)?;
        let audio = self
            .store
            .audio_path(id)
            .map_err(|error| Error::Failed(Fault::of(error)))?;
        let samples = wav::sample_count(&audio)
            .context("the recording cannot be read")
            .map_err(|error| Error::Failed(Fault::of(error)))?
            .min(self.list[i].audio_end());
        let (capture, on_air) = self.take_mic()?;
        if !field.trim().is_empty() {
            self.review_edit(id, Some(&field))?;
        }
        let target = match &self.review {
            Some(review) => review.app.clone(),
            None => self.paste_target(id, true).0,
        };
        self.record(id, &audio, capture, on_air, Some(samples), target.is_none())?;
        if let Err(error) = self.change(id, |d| d.resume(&field, at, samples)) {
            self.end_recording();
            return Err(error);
        }
        match &mut self.review {
            Some(review) => review.state = ReviewState::Continuing,
            None if self.outlet.panel_offered() => {
                self.open_review(id, ReviewState::Continuing, true);
            }
            None => {}
        }
        Ok(())
    }

    /// Ends the continuation of `id`, whose recording just ended: its audio is cut back and
    /// its review, when open, takes the text as it was. Audio that cannot be cut back is
    /// [`Error::Logged`]; the continuation has ended all the same.
    pub(super) fn cancel_continuation(&mut self, id: &str, from: u32) -> Result<(), Error> {
        if let Some(current) = self.current.as_ref().filter(|c| c.id == id) {
            current.abort();
        }
        self.resume.take_if(|r| r.id == id);
        let cut = self
            .store
            .audio_path(id)
            .and_then(|path| Ok(WavSink::append(&path, from).and_then(WavSink::finish)?));
        self.step(id, Dictation::cancel)?;
        self.continued_done(id);
        cut.map(drop).map_err(|error| {
            let fault = Fault::of(error.context("the cancelled part stays in the audio"));
            log::warn!("{DELETE_FAILED}: dictation {id}: {fault}");
            Error::Logged(fault)
        })
    }

    /// The continuation of `id` ended: its review, when open, waits for the user again.
    pub(super) fn continued_done(&mut self, id: &str) {
        if let Some(review) = self.review.as_mut().filter(|r| r.id == id) {
            review.state = ReviewState::Open;
            self.dirty = true;
        }
    }

    /// The continuation of `id` ended: nothing is delivered. The new words, if any were heard
    /// (`added`), are in its text: its review shows them, or [`SAVED`] says so when that is gone (a
    /// restart, a newer dictation, a failed decode). After a quiet stop, or for a dictation
    /// recovered from an interruption, nothing is said.
    pub(super) fn merged(&mut self, id: &str, added: bool) {
        if self.review.as_ref().is_some_and(|r| r.id == id) {
            self.continued_done(id);
        } else if added
            && self
                .index(id)
                .is_some_and(|i| self.list[i].quiet.is_none() && !self.list[i].recovered)
        {
            self.glances
                .notice(Notice::new(NOTICE, Glyph::Dictation, Label::key(SAVED)));
        }
    }

    /// Saves `text`, when given, as the edit of `id`: the same text (trimmed) changes and writes
    /// nothing. A failed write ([`Error::Failed`]) shows [`SAVE_FAILED`]; every review call that
    /// takes the field's text keeps the review open then.
    pub(super) fn review_edit(&mut self, id: &str, text: Option<&str>) -> Result<(), Error> {
        let Some(text) = text else { return Ok(()) };
        self.not_rewriting(id)?;
        let at = self.clock.now_ms();
        let i = self.index(id).ok_or_else(|| Error::Unknown(id.into()))?;
        if !self.list[i].clone().edit(text, at)? {
            return Ok(());
        }
        let edited = self.change(id, |d| d.edit(text, at).map(drop));
        self.not_saved(&edited);
        edited
    }

    /// Shows [`SAVE_FAILED`] when `written` is a failed write.
    pub(super) fn not_saved(&self, written: &Result<(), Error>) {
        if let Err(Error::Failed(fault)) = written {
            let notice = super::failure_notice(SAVE_FAILED, fault);
            self.glances.notice(notice);
        }
    }

    pub(super) fn review_paste(
        &mut self,
        id: &str,
        text: Option<&str>,
        send: bool,
    ) -> Result<(), Error> {
        self.in_review(id, false)?;
        self.not_rewriting(id)?;
        let done = self
            .index(id)
            .is_some_and(|i| self.list[i].state == State::Done);
        if !done {
            return Err(Error::NoText);
        }
        self.review_edit(id, text)?;
        let target = self
            .review
            .as_ref()
            .and_then(|r| r.app.clone().filter(|_| r.can_paste));
        let can_paste = target.is_some() && self.outlet.can_paste();
        self.copy(id, can_paste)?;
        let Some(review) = self.review.as_mut() else {
            return Ok(());
        };
        let Some(app) = target else {
            self.end_review();
            self.notice_copied(None);
            return Ok(());
        };
        if !can_paste {
            self.review_failed(ReviewFailure::NoAccess);
            return Ok(());
        }
        review.state = ReviewState::Pasting { send };
        let now = self.clock.now_ms();
        let mut pending = Pending {
            at: now + PASTE_DELAY_MS,
            phase: Phase::Paste,
            target: Some(app.clone()),
            dictation: Some(id.into()),
            tag: true,
            send,
            review: true,
        };
        if self.takes_keys(&app) {
            self.deliver_later(pending);
            return Ok(());
        }
        match self.outlet.activate(&app) {
            Ok(()) => {
                pending.phase = Phase::Activating { since: now };
                self.deliver_later(pending);
            }
            Err(error) => self.review_failed(ReviewFailure::AppGone(format!("{error:#}"))),
        }
        Ok(())
    }

    /// [`deliver::takes_keys`] for `app` now.
    fn takes_keys(&self, app: &AppId) -> bool {
        let front = self.outlet.frontmost();
        deliver::takes_keys(app, front.as_ref(), self.outlet.toolcrab_active())
    }

    /// Schedules `pending` in place of the paste under way; one from review it replaces leaves
    /// that review open, not pasted.
    pub(super) fn deliver_later(&mut self, pending: Pending) {
        if self.pending.replace(pending).is_some_and(|old| old.review)
            && let Some(review) = self.review.as_mut()
            && matches!(review.state, ReviewState::Pasting { .. })
        {
            review.state = ReviewState::Open;
            self.dirty = true;
        }
    }

    /// Runs the step of the paste under way that is due at `now`. The keys go out only while the
    /// target app still takes them ([`deliver::turned_away`]); else the text stays copied, or,
    /// already pasted, stays unsent.
    ///
    /// Decision record: `docs/adr/0076-dictation-delivery.md`.
    pub(super) fn delivery_due(&mut self, now: u64) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        if pending.review {
            if self.review.is_none() {
                return;
            }
            self.dirty = true;
        }
        let front = self.outlet.frontmost();
        let away = deliver::turned_away(
            pending.target.as_ref(),
            front.as_ref(),
            self.outlet.toolcrab_active(),
        );
        let next = |phase, at| Pending {
            phase,
            at,
            ..pending.clone()
        };
        match pending.phase {
            Phase::Answer { enter } => {
                let answered = self.answer.as_ref().and_then(|a| a.try_recv().ok());
                let waited = self.clock.monotonic_ms().saturating_sub(self.answer_asked);
                let result = match answered {
                    Some(result) => result,
                    None if waited < KEYS_ANSWER_MS && self.answer.is_some() => {
                        let left = KEYS_ANSWER_MS - waited;
                        self.pending = Some(next(pending.phase, now + left));
                        return;
                    }
                    None => Err(anyhow::anyhow!(
                        "the system did not say whether the keys were sent"
                    )),
                };
                self.answer = None;
                self.keys_answered(pending, enter, result, now);
            }
            Phase::Activating { since } => {
                if pending
                    .target
                    .as_ref()
                    .is_some_and(|app| self.takes_keys(app))
                {
                    self.pending = Some(next(Phase::Paste, now + PASTE_DELAY_MS));
                } else if now.saturating_sub(since) >= ACTIVATE_WAIT_MS {
                    self.review_failed(ReviewFailure::NotInFront);
                } else {
                    self.pending = Some(next(pending.phase, now + PASTE_DELAY_MS));
                }
            }
            Phase::Paste if away => {
                self.not_pasted();
                if pending.review {
                    self.review_failed(ReviewFailure::NotInFront);
                } else {
                    self.glances.notice(self.copied(Some(NOT_PASTED_APP)));
                }
            }
            Phase::Enter if away => {
                self.delivered(&pending);
                let notice = Notice::new(NOTICE, Glyph::Dictation, Label::key(NOT_SENT));
                self.glances.notice(notice);
            }
            Phase::Paste => self.send_keys(pending, false, now),
            Phase::Enter => self.send_keys(pending, true, now),
        }
    }

    /// Sends the paste keys, or the Enter when `enter`, of `pending`; their answer is taken at once
    /// when given before the send returns, else awaited as [`Phase::Answer`].
    fn send_keys(&mut self, pending: Pending, enter: bool, now: u64) {
        let (reply, answer) = mpsc::channel();
        let wake = self.tx.clone();
        let done: KeysDone = Box::new(move |result| {
            if reply.send(result).is_ok() {
                let _ = wake.send(Msg::KeysAnswered);
            }
        });
        if enter {
            self.outlet.press_enter(done);
        } else {
            self.outlet.paste(done);
        }
        match answer.try_recv() {
            Ok(result) => self.keys_answered(pending, enter, result, now),
            Err(_) => {
                self.answer = Some(answer);
                self.answer_asked = self.clock.monotonic_ms();
                self.pending = Some(Pending {
                    phase: Phase::Answer { enter },
                    at: now + KEYS_ANSWER_MS,
                    ..pending
                });
            }
        }
    }

    /// Takes the answer to the keys of [`Phase::Answer`] when it came; one for keys no longer
    /// awaited is dropped.
    pub(super) fn keys_answer_came(&mut self) {
        let Some(result) = self.answer.as_ref().and_then(|a| a.try_recv().ok()) else {
            self.dirty = false;
            return;
        };
        self.answer = None;
        let awaited = self
            .pending
            .take_if(|p| matches!(p.phase, Phase::Answer { .. }));
        let Some(
            pending @ Pending {
                phase: Phase::Answer { enter },
                ..
            },
        ) = awaited
        else {
            return;
        };
        if pending.review && self.review.is_none() {
            return;
        }
        let now = self.clock.now_ms();
        self.keys_answered(pending, enter, result, now);
    }

    /// The keys of `pending`, its Enter when `enter`, went out at `now` or did not (`result`).
    ///
    /// Decision record: `docs/adr/0076-dictation-delivery.md`.
    fn keys_answered(
        &mut self,
        pending: Pending,
        enter: bool,
        result: anyhow::Result<()>,
        now: u64,
    ) {
        match (enter, result) {
            (false, Ok(())) => {
                self.pasted(now);
                if pending.send {
                    self.pending = Some(Pending {
                        phase: Phase::Enter,
                        at: now + SEND_DELAY_MS,
                        ..pending
                    });
                } else {
                    self.delivered(&pending);
                }
            }
            (false, Err(error)) if toolcrab_platform::is_paste_into_elevated(&error) => {
                self.not_pasted();
                if pending.review {
                    self.review_failed(ReviewFailure::Elevated);
                } else {
                    self.glances.notice(self.copied(Some(NOT_PASTED_ELEVATED)));
                }
            }
            (false, Err(error)) => {
                self.not_pasted();
                self.delivery_failed(&pending, format!("{error:#}"));
            }
            (true, Ok(())) => {
                self.sent(now);
                self.delivered(&pending);
            }
            (true, Err(error)) => {
                self.delivered(&pending);
                log::warn!("the Enter was not sent: {error:#}");
                let notice = Notice::new(NOTICE, Glyph::Dictation, Label::key(ENTER_FAILED));
                self.glances.notice(notice);
            }
        }
    }

    /// The paste, and its Enter when one was due, went out.
    fn delivered(&mut self, pending: &Pending) {
        if pending.review {
            self.review_pasted();
        } else if let Some(id) = &pending.dictation {
            self.tag_prompt(id, pending.tag);
        }
    }

    /// The paste could not be sent: `reason`, the system's.
    fn delivery_failed(&mut self, pending: &Pending, reason: String) {
        log::warn!("the paste was not sent: {reason}");
        if pending.review {
            self.review_failed(ReviewFailure::Failed(reason));
        } else {
            self.glances.notice(paste_failed());
        }
    }

    /// The paste landed: the dictation went into another app, so it is a prompt.
    fn review_pasted(&mut self) {
        if let Some(review) = self.review.take() {
            self.tag_prompt(&review.id, true);
        }
        self.end_review();
    }

    /// Keeps the review open as [`Failed(why)`](ReviewState::Failed) and says so beside the copy.
    fn review_failed(&mut self, why: ReviewFailure) {
        self.pending.take_if(|p| p.review);
        self.paste_stopped();
        let notice = match &why {
            ReviewFailure::NoAccess => self.copied(Some(NOT_PASTED_ACCESS)),
            ReviewFailure::AppGone(_) => self.copied(Some(NOT_PASTED_GONE)),
            ReviewFailure::NotInFront => self.copied(Some(NOT_PASTED_APP)),
            ReviewFailure::Elevated => self.copied(Some(NOT_PASTED_ELEVATED)),
            ReviewFailure::Failed(_) => paste_failed(),
        };
        self.glances.notice(notice);
        if let Some(review) = &mut self.review {
            review.state = ReviewState::Failed(why);
        }
        self.dirty = true;
    }

    /// The paste target of a review of `id` ([`Review::app`], [`Review::can_paste`]): the app it
    /// started in; one opened `later` from the list keeps it only while it runs.
    fn paste_target(&self, id: &str, later: bool) -> (Option<AppId>, bool) {
        let app = self
            .index(id)
            .and_then(|i| self.list[i].app.clone())
            .filter(|app| !later || self.outlet.running(app));
        let can_paste =
            app.is_some() && self.outlet.paste_offered() && self.outlet.activate_offered();
        (app, can_paste)
    }

    /// Opens the review of `id` in `state`, as a stop with [`AfterStop::Review`] does; `later`:
    /// from the list, long after its stop ([`Self::paste_target`]).
    pub(super) fn open_review(&mut self, id: &str, state: ReviewState, later: bool) {
        let (app, can_paste) = self.paste_target(id, later);
        self.review = Some(Review {
            id: id.into(),
            app,
            can_paste,
            state,
        });
        self.dirty = true;
    }

    /// When the preview of a paste-and-send ends ([`ReviewState::Sending`]).
    pub(super) fn preview_due(&self) -> Option<u64> {
        match self.review.as_ref()?.state {
            ReviewState::Sending { until_ms } => Some(until_ms),
            _ => None,
        }
    }

    /// The review's window is on screen (`on`) or not. A send preview once hidden is held for good
    /// ([`Self::review_hold`]): it must never send by itself when shown again much later.
    pub(super) fn set_review_on_screen(&mut self, on: bool) {
        self.review_on_screen = on;
        if let Some(id) = self.review.as_ref().filter(|_| !on).map(|r| r.id.clone()) {
            self.review_hold(&id).ok();
        }
    }

    /// Pastes and sends the previewed text once its time is up.
    pub(super) fn preview_ended(&mut self, now: u64) {
        let Some(id) = self
            .review
            .as_ref()
            .filter(|_| self.preview_due().is_some_and(|at| at <= now))
            .map(|r| r.id.clone())
        else {
            return;
        };
        if let Err(error) = self.review_paste(&id, None, true) {
            log::error!("dictation {id}: the previewed text is not sent: {error}");
            self.review_hold(&id).ok();
        }
    }

    /// Stops the countdown of a previewed paste-and-send; the review stays open. Whether one
    /// ran.
    pub(super) fn review_hold(&mut self, id: &str) -> Result<bool, Error> {
        self.in_review(id, false)?;
        match &mut self.review {
            Some(review) if matches!(review.state, ReviewState::Sending { .. }) => {
                review.state = ReviewState::Open;
                self.dirty = true;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Closes the review; a paste from it still under way is not sent.
    pub(super) fn end_review(&mut self) {
        let step = self.pending.take_if(|p| p.review);
        if step.is_some() {
            self.paste_stopped();
        }
        if self.review.take().is_some() || step.is_some() {
            self.dirty = true;
        }
    }

    /// A paste from review stopped: before its keys the copy stays plain; after them (its Enter not
    /// sent) what the pasteboard held still goes back at [`Self::put_back_at`].
    fn paste_stopped(&mut self) {
        if self.put_back_at.is_none() {
            self.not_pasted();
        }
    }

    /// The [`COPIED`] notice, with the key of why it was not pasted.
    fn copied(&self, why: Option<&'static str>) -> Notice {
        let notice = Notice::new(NOTICE, Glyph::Dictation, Label::key(COPIED));
        match why {
            Some(key) => notice.detail(Label::key(key)),
            None => notice,
        }
    }

    pub(super) fn notice_copied(&self, why: Option<&'static str>) {
        self.glances.notice(self.copied(why));
    }
}

fn paste_failed() -> Notice {
    Notice::new(NOTICE, Glyph::Dictation, Label::key(PASTE_FAILED)).tone(Tone::Error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_words_round_trip_and_paste_is_the_default() {
        for after in AfterStop::ALL {
            assert_eq!(AfterStop::from_config(after.as_config()), Some(after));
        }
        assert_eq!(AfterStop::default(), AfterStop::Paste);
        assert_eq!(AfterStop::from_config("Review"), None, "words are exact");
        assert_eq!(AfterStop::from_config(""), None);
        for press in ReviewHotkey::ALL {
            assert_eq!(ReviewHotkey::from_config(press.as_config()), Some(press));
        }
        assert_eq!(ReviewHotkey::default(), ReviewHotkey::Paste);
        assert_eq!(ReviewHotkey::from_config("review"), None);
        assert_eq!(ReviewHotkey::from_config("New_dictation"), None);
    }

    #[test]
    fn a_dictation_started_in_toolcrab_ends_in_review_whatever_the_setting() {
        for after in AfterStop::ALL {
            assert_eq!(ending(after, true), AfterStop::Review, "{after:?}");
            assert_eq!(ending(after, false), after, "{after:?}: the setting holds");
        }
    }

    #[test]
    fn without_the_panel_review_is_paste_and_the_other_endings_hold() {
        for after in AfterStop::ALL {
            assert_eq!(after.with_panel(true), after, "{after:?}");
        }
        assert_eq!(AfterStop::Review.with_panel(false), AfterStop::Paste);
        assert_eq!(AfterStop::Paste.with_panel(false), AfterStop::Paste);
        assert_eq!(
            AfterStop::PasteAndSend.with_panel(false),
            AfterStop::PasteAndSend
        );
        for after in AfterStop::ALL {
            assert_ne!(
                ending(after, true).with_panel(false),
                AfterStop::Review,
                "{after:?}: started in Toolcrab, no panel"
            );
        }
    }

    #[test]
    fn only_another_known_app_in_front_loses_the_review() {
        let (term, chat) = (AppId::bundle("term"), AppId::bundle("chat"));
        let apps = [None, Some(&term), Some(&chat)];
        let mut lost_count = 0;
        for origin in apps {
            for front in apps {
                for active in [false, true] {
                    let want = origin.is_some() && front.is_some() && origin != front && !active;
                    assert_eq!(
                        lost(origin, front, active),
                        want,
                        "{origin:?} {front:?} {active}"
                    );
                    lost_count += usize::from(want);
                }
            }
        }
        assert_eq!(
            lost_count, 2,
            "term→chat and chat→term, with Toolcrab in the back"
        );
    }
}
