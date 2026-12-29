//! A text action at work on a dictation ([`crate::actions`], [`crate::rewrite`]): one at a time in
//! the app, on a thread of its own beside the speech worker, so neither waits for the other. A
//! chain runs its actions in order, each on the result before; each result is a version of its own
//! ([`crate::Dictation::versions`]), so Undo steps back one action at a time. A result that
//! corrects a name adds it to the user's replacements ([`crate::Dictation::learned`]); a
//! translation corrects none and sets the language of the text ([`crate::Dictation::text_lang`]).

use std::collections::VecDeque;
use std::sync::mpsc::{self, Sender};

use toolcrab_core::notice::{Glyph, Label, Notice};
use toolcrab_text_service::job::{self, Job};

use super::actions::{self, Action, SavedActions};
use super::replacements;
use super::review::{ReviewState, SEND_PREVIEW_MS};
use super::rewrite::{self, RewriteError, RewriterState};
use super::{ACTIONS_BUSY, Controller, Error, Fault, ID_TRIES, Msg, NOTICE, Refusal, SAVED};

/// The partial answer in [`crate::Snapshot::action`] changes at most this often. Ours.
pub const PARTIAL_EVERY_MS: u64 = 100;

/// The action at work, as the views see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Running {
    /// The dictation.
    pub id: String,
    /// The action's id.
    pub action: String,
    /// The answer so far, at most [`PARTIAL_EVERY_MS`] behind.
    pub partial: String,
    /// The actions of the chain after this one.
    pub chain_left: usize,
    /// Cancelled; it ends soon and its text is dropped.
    pub cancelling: bool,
}

/// The last action that gave no text, until the next run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionFailure {
    pub id: String,
    pub action: String,
    pub error: RewriteError,
}

/// What a chain run by itself on a dictation just transcribed (`[dictation] auto_actions`) does
/// once it ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Then {
    /// The dictation is in review: it stays there.
    Stay,
    /// In review ([`ReviewState::Open`]) while it runs, then pasted as a stop pastes and the review
    /// ends; after a failure or a cancel the review stays. A review closed meanwhile delivers
    /// nothing. Where the panel cannot show, no review opens and the text is pasted when the chain
    /// ends, also after a failure (a cut answer counts as one there); after a cancel nothing is.
    Paste,
    /// As `Paste`, with an Enter after; with [`crate::DictationSettings::send_preview`], the review
    /// turns [`ReviewState::Sending`] first.
    Send,
}

/// What the rewrite thread of step `seq` tells the controller.
pub(super) use toolcrab_text_service::job::Event as RewriteEvent;

pub(super) struct Rewriting {
    seq: u64,
    id: String,
    action: String,
    /// The actions after this one.
    chain: VecDeque<String>,
    /// The language [`actions::TRANSLATE`] writes in this chain, when the run named one.
    to: Option<String>,
    /// The language this step writes, for [`actions::TRANSLATE`].
    target: Option<String>,
    /// Set for a chain run by itself after Stop.
    then: Option<Then>,
    job: Job,
    /// The step waits for this to drop before it calls the rewriter ([`Rewriting::let_go`]).
    held: Option<Sender<()>>,
    partial: String,
    /// [`Running::partial`].
    shown: String,
    shown_at: Option<u64>,
    /// When `partial` is shown next.
    due: Option<u64>,
    /// Unix ms of the step's start.
    started_at: u64,
    /// The characters of the text the step works on.
    input_chars: usize,
}

impl Rewriting {
    pub(super) fn running(&self) -> Running {
        Running {
            id: self.id.clone(),
            action: self.action.clone(),
            partial: self.shown.clone(),
            chain_left: self.chain.len(),
            cancelling: self.job.cancelling(),
        }
    }

    pub(super) fn due(&self) -> Option<u64> {
        self.due
    }

    pub(super) fn is_on(&self, id: &str) -> bool {
        self.id == id
    }

    /// Lets the step call the rewriter, once a snapshot names it.
    pub(super) fn let_go(&mut self) {
        self.held = None;
    }

    pub(super) fn cancel(&mut self) {
        self.job.cancel();
        self.chain.clear();
    }

    /// Cancels and waits up to [`job::QUIT_WAIT`] for the thread, so a shutdown does not wait on a
    /// long model step; a thread still running ends on its own.
    pub(super) fn end(self) {
        if !self.job.end_within(job::QUIT_WAIT) {
            log::warn!("dictation: a text action still running at shutdown");
        }
    }
}

impl Controller {
    /// Refuses a change of the text of `id` while an action works on it.
    pub(super) fn not_rewriting(&self, id: &str) -> Result<(), Error> {
        match &self.rewriting {
            Some(r) if r.is_on(id) => Err(Error::ActionRunning),
            _ => Ok(()),
        }
    }

    /// Runs `chain` on dictation `id`; `text`, when given, is saved first as an edit. `to` is the
    /// language [`actions::TRANSLATE`] writes; a chain with [`actions::TRANSLATE`] that has none is
    /// refused.
    ///
    /// Decision record: `docs/adr/0076-dictation-delivery.md`.
    pub(super) fn action_run(
        &mut self,
        id: &str,
        chain: Vec<String>,
        text: Option<&str>,
        to: Option<String>,
    ) -> Result<(), Error> {
        if self.rewriting.is_some() {
            return Err(Error::ActionRunning);
        }
        let i = self.index(id).ok_or_else(|| Error::Unknown(id.into()))?;
        self.list[i].can_rewrite()?;
        if chain.is_empty() {
            return Err(Error::NoActionGiven);
        }
        let model = self.text_models.chosen;
        for action in &chain {
            actions::find(&self.saved_actions, action).map_err(Error::Action)?;
            if !actions::runs_on(action, model) {
                return Err(Error::Action(actions::ActionError::TooSmallModel(
                    action.clone(),
                )));
            }
        }
        if self.rewriter.ready() == RewriterState::Absent {
            return Err(Error::NoRewriter);
        }
        self.review_hold(id).ok();
        if let Some(text) = text {
            let at = self.clock.now_ms();
            self.change(id, |d| d.edit(text, at).map(drop))?;
        }
        if self.list[i].text.trim().is_empty() {
            return Err(Error::NoText);
        }
        if to.is_none()
            && chain.iter().any(|action| action == actions::TRANSLATE)
            && self
                .settings
                .translate_target(
                    rewrite::source_language(&self.list[i])
                        .or_else(|| rewrite::tagged_language(&self.list[i])),
                )
                .is_none()
        {
            return Err(Error::NoTargetLanguage);
        }
        self.action_failure = None;
        let mut chain = VecDeque::from(chain);
        let first = chain.pop_front().expect("checked above");
        self.rewrite_step(id.into(), first, chain, None, to);
        Ok(())
    }

    /// Starts the automatic actions on `id`, which was just transcribed, and then `extra` unless it
    /// is among them, opening its review unless `then` is [`Then::Stay`] or the panel cannot show;
    /// false, and nothing runs, when none applies: the setting lists none the chosen model is
    /// offered and `extra` is none such either, or the language model is not ready. While another
    /// action runs, nothing runs either: [`ACTIONS_BUSY`] is shown and the text is handled as after
    /// a failed chain, so it opens in review and is not pasted (false only where no review can
    /// show, as a failure then delivers it). The open review of another dictation is never
    /// replaced: the actions still run, the text only stays in the list. A text that stays there
    /// with no review of its own is said to be [`SAVED`], in one notice with [`ACTIONS_BUSY`], as a
    /// later notice takes the place of an earlier one.
    pub(super) fn auto_actions(&mut self, id: &str, mut then: Then, extra: Option<&str>) -> bool {
        let model = self.text_models.chosen;
        let listed = &self.settings.auto_actions;
        let extra = extra.filter(|a| !listed.iter().any(|l| l == a));
        let mut chain: VecDeque<String> = listed
            .iter()
            .map(String::as_str)
            .chain(extra)
            .filter(|a| actions::find(&self.saved_actions, a).is_ok() && actions::runs_on(a, model))
            .map(str::to_string)
            .collect();
        let ready = self.rewriter.ready() == RewriterState::Ready;
        let Some(first) = chain.pop_front().filter(|_| ready) else {
            return false;
        };
        let in_review = self.review.as_ref().map(|r| r.id == id);
        if in_review == Some(false) {
            then = Then::Stay;
        }
        let busy = self.rewriting.is_some();
        let notice = |key| Notice::new(NOTICE, Glyph::Dictation, Label::key(key));
        match (then == Then::Stay && in_review != Some(true), busy) {
            (true, true) => {
                let saved = notice(SAVED).detail(Label::key(ACTIONS_BUSY));
                self.glances.notice(saved);
            }
            (true, false) => self.glances.notice(notice(SAVED)),
            (false, true) => self.glances.notice(notice(ACTIONS_BUSY)),
            (false, false) => {}
        }
        if busy {
            if then == Then::Stay {
                return true;
            }
            if !self.outlet.panel_offered() {
                return false;
            }
            self.open_review(id, ReviewState::Open, false);
            return true;
        }
        self.action_failure = None;
        if then != Then::Stay && self.outlet.panel_offered() {
            self.open_review(id, ReviewState::Open, false);
        }
        self.rewrite_step(id.into(), first, chain, Some(then), None);
        true
    }

    /// Cancels an automatic chain; its dictation keeps the text it has and is not delivered.
    pub(super) fn cancel_auto_actions(&mut self) {
        if let Some(r) = self.rewriting.as_mut().filter(|r| r.then.is_some()) {
            r.then = None;
            r.cancel();
            self.dirty = true;
        }
    }

    /// Whether a chain ending with `then` hands its text over with no review shown first.
    fn hands_over_unseen(&self, then: Option<Then>) -> bool {
        matches!(then, Some(Then::Paste | Then::Send)) && !self.outlet.panel_offered()
    }

    /// An automatic chain on `id` ended, `done` when every step gave its text.
    ///
    /// Decision record: `docs/adr/0076-dictation-delivery.md`.
    fn auto_ended(&mut self, id: &str, then: Option<Then>, done: bool) {
        let shown = self.review.as_ref().is_some_and(|r| r.id == id);
        match then {
            _ if self.hands_over_unseen(then) => self.hand_over(id, then == Some(Then::Send)),
            None | Some(Then::Stay) => {}
            Some(Then::Paste | Then::Send) if !shown => {}
            Some(Then::Paste) if done => {
                self.end_review();
                self.hand_over(id, false);
            }
            Some(Then::Send) if done && self.settings.send_preview => {
                let until_ms = self.clock.now_ms() + SEND_PREVIEW_MS;
                self.open_review(id, ReviewState::Sending { until_ms }, false);
                if !self.review_on_screen {
                    self.review_hold(id).ok();
                }
            }
            Some(Then::Send) if done => {
                self.end_review();
                self.hand_over(id, true);
            }
            Some(Then::Paste | Then::Send) => self.open_review(id, ReviewState::Open, false),
        }
    }

    /// Starts the next action of `chain` on `id`, or ends the chain as done.
    fn chain_on(
        &mut self,
        id: String,
        mut chain: VecDeque<String>,
        then: Option<Then>,
        to: Option<String>,
    ) {
        match chain.pop_front() {
            Some(next) => self.rewrite_step(id, next, chain, then, to),
            None => self.auto_ended(&id, then, true),
        }
    }

    /// Starts `action` on the text of `id` as it is now. [`actions::TRANSLATE`] writes `to`, else
    /// the setting's language for the text; where there is none, or the text is in it, the step is
    /// skipped and the chain goes on.
    fn rewrite_step(
        &mut self,
        id: String,
        action: String,
        chain: VecDeque<String>,
        then: Option<Then>,
        to: Option<String>,
    ) {
        self.dirty = true;
        let (Some(i), Ok(found)) = (self.index(&id), actions::find(&self.saved_actions, &action))
        else {
            let error = RewriteError::UnknownAction(action.clone());
            log::warn!("dictation {id}: action {action} did not start: {error}");
            self.auto_ended(&id, then, false);
            self.action_failure = Some(ActionFailure { id, action, error });
            return;
        };
        let d = &self.list[i];
        let mut target = None;
        if action == actions::TRANSLATE {
            let source = rewrite::source_language(d).map(str::to_string);
            let tagged = rewrite::tagged_language(d);
            target = to
                .clone()
                .or_else(|| self.settings.translate_target(source.as_deref().or(tagged)));
            if target.is_none() || target == source {
                return self.chain_on(id, chain, then, to);
            }
        }
        let instruction = actions::for_text(&found.id, &found.instruction, &d.text);
        let system = rewrite::fill(instruction, d, target.as_deref());
        let user = rewrite::message(&d.text);
        let input_chars = d.text.chars().count();
        self.rewrite_seq += 1;
        let seq = self.rewrite_seq;
        let (rewriter, tx) = (self.rewriter.clone(), self.tx.clone());
        let opts = actions::options(&action);
        let (held, go) = mpsc::channel::<()>();
        let started = Job::start(
            "toolcrab-dictation-rewrite",
            move |on_piece, flag| {
                let _ = go.recv();
                rewriter.rewrite(&system, &user, &opts, on_piece, flag)
            },
            move |event| drop(tx.send(Msg::Rewrite { seq, event })),
        );
        match started {
            Ok(job) => {
                self.rewriting = Some(Rewriting {
                    seq,
                    id,
                    action,
                    chain,
                    to,
                    target,
                    then,
                    job,
                    held: Some(held),
                    partial: String::new(),
                    shown: String::new(),
                    shown_at: None,
                    due: None,
                    started_at: self.clock.now_ms(),
                    input_chars,
                });
            }
            Err(error) => {
                let error = RewriteError::Failed(error.to_string());
                log::warn!("dictation {id}: action {action} did not start: {error}");
                self.auto_ended(&id, then, false);
                self.action_failure = Some(ActionFailure { id, action, error });
            }
        }
    }

    pub(super) fn rewrite_event(&mut self, seq: u64, event: RewriteEvent) {
        let now = self.clock.now_ms();
        let Some(r) = self.rewriting.as_mut().filter(|r| r.seq == seq) else {
            self.dirty = false;
            return;
        };
        match event {
            RewriteEvent::Piece(piece) => {
                r.partial.push_str(&piece);
                match r.shown_at {
                    Some(at) if now < at + PARTIAL_EVERY_MS => {
                        r.due.get_or_insert(at + PARTIAL_EVERY_MS);
                        self.dirty = false;
                    }
                    _ => {
                        r.shown.clone_from(&r.partial);
                        r.shown_at = Some(now);
                        r.due = None;
                    }
                }
            }
            RewriteEvent::End(result) => self.rewritten(result),
        }
    }

    /// Shows the partial answer that waited for [`PARTIAL_EVERY_MS`].
    pub(super) fn rewrite_due(&mut self, now: u64) {
        if let Some(r) = &mut self.rewriting
            && r.due.is_some_and(|due| due <= now)
        {
            r.shown.clone_from(&r.partial);
            r.shown_at = Some(now);
            r.due = None;
            self.dirty = true;
        }
    }

    /// Makes `text`, the answer of `action` (into `target`), the text of dictation `i` and saves
    /// it, learning the names it corrected unless it is `cut`, which then stops the chain as
    /// [`RewriteError::Cut`].
    fn take_answer(
        &mut self,
        i: usize,
        (action, target): (&str, Option<&str>),
        text: &str,
        cut: bool,
    ) -> Result<(), RewriteError> {
        let at = self.clock.now_ms();
        let before = self.list[i].text.clone();
        let taken = match self.list[i].rewrite(text, action, target, at) {
            Ok(_) if cut => Err(RewriteError::Cut(text.to_owned())),
            Ok(changed) => {
                if changed && target.is_none() {
                    let after = self.list[i].text.clone();
                    let taught = self.learn_names(&before, &after);
                    let d = &mut self.list[i];
                    d.learned.retain(|e| {
                        let key = replacements::fold(&e.heard);
                        !taught.iter().any(|t| replacements::fold(&t.heard) == key)
                    });
                    d.learned.extend(taught);
                }
                Ok(())
            }
            Err(Refusal::EmptyText) => return Err(RewriteError::Empty),
            Err(refusal) => return Err(RewriteError::Failed(refusal.to_string())),
        };
        self.save(&self.list[i]);
        taken
    }

    /// The step ended: its text becomes the dictation's and the chain goes on, or it stops. An
    /// answer cut at its bound ([`RewriteError::Cut`]) becomes the text too, and the chain stops on
    /// it as on a failure; where the chain hands its text over unseen ([`Self::hands_over_unseen`])
    /// it is [`RewriteError::Dropped`] instead, and the text stays as it was before the step.
    ///
    /// Decision record: `docs/adr/0076-dictation-delivery.md`.
    fn rewritten(&mut self, result: Result<String, RewriteError>) {
        let Some(r) = self.rewriting.take() else {
            return;
        };
        let cancelled = r.job.cancelling();
        r.job.end();
        let Some(i) = self.index(&r.id) else {
            return;
        };
        let cancelled_then = r.then.filter(|_| self.outlet.panel_offered());
        let result = match result {
            _ if cancelled => {
                return self.auto_ended(&r.id, cancelled_then, false);
            }
            Err(RewriteError::Cancelled) => return self.auto_ended(&r.id, cancelled_then, false),
            Ok(text) => self.take_answer(i, (&r.action, r.target.as_deref()), &text, false),
            Err(RewriteError::Cut(_)) if self.hands_over_unseen(r.then) => {
                Err(RewriteError::Dropped)
            }
            Err(RewriteError::Cut(text)) => {
                self.take_answer(i, (&r.action, r.target.as_deref()), &text, true)
            }
            Err(error) => Err(error),
        };
        let ms = self.clock.now_ms().saturating_sub(r.started_at);
        let model = super::text_model::text_model(self.text_models.chosen)
            .file
            .id;
        let step = format!("dictation {}: action {} with model {model}", r.id, r.action);
        match &result {
            Ok(()) => log::info!(
                "{step} done in {ms} ms, {} → {} characters",
                r.input_chars,
                self.list[i].text.chars().count()
            ),
            Err(error) => log::warn!("{step} failed after {ms} ms: {error}"),
        }
        match result {
            Ok(()) => self.chain_on(r.id, r.chain, r.then, r.to),
            Err(error) => {
                self.auto_ended(&r.id, r.then, false);
                self.action_failure = Some(ActionFailure {
                    id: r.id,
                    action: r.action,
                    error,
                });
            }
        }
    }

    /// Cancels the action at work and the rest of its chain; whether one was.
    pub(super) fn action_cancel(&mut self) -> bool {
        match &mut self.rewriting {
            Some(r) => {
                r.cancel();
                true
            }
            None => false,
        }
    }

    /// Decision record: `docs/adr/0076-dictation-delivery.md`.
    pub(super) fn undo(&mut self, id: &str) -> Result<(), Error> {
        self.not_rewriting(id)?;
        self.change(id, |d| d.undo())?;
        self.review_hold(id).ok();
        Ok(())
    }

    fn new_action_id(&mut self) -> Result<String, Error> {
        for _ in 0..ID_TRIES {
            let id = actions::new_id((self.random)());
            if !self.saved_actions.own.iter().any(|a| a.id == id) {
                return Ok(id);
            }
        }
        Err(Error::Failed(Fault::other("no free action id; try again")))
    }

    /// Applies `change` to a copy of the actions and writes it; the action it gives.
    pub(super) fn change_actions(
        &mut self,
        change: impl FnOnce(&mut SavedActions) -> Result<Action, actions::ActionError>,
    ) -> Result<Action, Error> {
        let mut next = self.saved_actions.clone();
        let action = change(&mut next).map_err(Error::Action)?;
        self.store
            .save_actions(&next)
            .map_err(|error| Error::Failed(Fault::of(error)))?;
        self.saved_actions = next;
        self.dirty = true;
        Ok(action)
    }

    pub(super) fn action_add(&mut self, name: &str, instruction: &str) -> Result<Action, Error> {
        let id = self.new_action_id()?;
        self.change_actions(|saved| actions::add(saved, id, name, instruction))
    }
}
