//! What the app shows of the dictation: whether it records (for the tray mark), the chosen model's
//! state (for the settings page), the rows of the section's list and what plays, brought from the
//! service to the main thread.

pub mod contract;
mod language_picker;
pub mod logic;
pub mod panel;
pub mod panel_actions;
mod phrase;
mod quick;
mod replacements;
mod section;
mod sending;
mod text_actions;
mod voice_commands;
mod voice_phrases;

use std::rc::Rc;
use std::sync::Arc;

use gpui::{App, AppContext, Entity, SharedString};
use toolcrab_platform::TrayMark;
use toolcrab_speech::LangCode;
use toolcrab_ui::follow;
use toolcrab_ui::model_block::{self, ModelView};

use crate::Shared;
use crate::commands::{MODEL_CANCEL, MODEL_DOWNLOAD};
use crate::service::{
    Action, Dictation, MicProblem, ModelState, OwnCommandRow, Playing, Probe, ProbeAsked,
    Replacement, RewriterState, SpeakerProblem, TagUse, Trouble, UserPhrase,
};

pub fn tray_mark(recording: bool) -> Option<TrayMark> {
    recording.then_some(TrayMark::Recording)
}

/// The row of the speech model of `size` bytes in `state` ([`model_block::model_view`]).
pub fn model_view(state: &ModelState, size: u64) -> ModelView {
    model_block::model_view(state, size, MODEL_DOWNLOAD, MODEL_CANCEL)
}

/// Whether a dictation records, its phase, the chosen model's state and the dictations, as the
/// main thread last heard.
pub struct DictationModel {
    pub recording: bool,
    pub phase: panel::Phase,
    /// The recording is paused ([`crate::service::Snapshot::paused`]).
    pub paused: bool,
    /// `None` while the service does not run.
    pub model: Option<ModelState>,
    /// [`crate::service::Snapshot::to_fetch`].
    pub to_fetch: u64,
    /// The microphone's last problem.
    pub mic: Option<MicProblem>,
    /// What plays ([`Shared::play_position`] says where).
    pub playing: Option<Playing>,
    /// The audio output's last problem; cleared by the next playback that starts.
    pub speaker: Option<SpeakerProblem>,
    /// The end of the panel's dictation decoded so far and its draft after it, and where the
    /// draft starts in it ([`panel::draft`], [`panel::joined`]).
    pub draft: Option<(SharedString, usize)>,
    /// The dictation in review ([`panel::reviewed`]).
    pub review: Option<panel::Reviewed>,
    /// The dictations of the list ([`logic::listed`]), taken again only when the service's
    /// [`crate::service::Snapshot::revision`] changes.
    pub listed: Rc<Vec<Dictation>>,
    /// The row of each of `listed`, in its order.
    pub items: Rc<Vec<logic::Item>>,
    /// Every tag with its use count, most used first; a rename changes no revision.
    pub tags: Rc<Vec<TagUse>>,
    /// Of every dictation, not only `listed` ([`logic::deletable_prompts`]).
    pub deletable_prompts: usize,
    revision: u64,
    /// Why the last start from the section did not happen; cleared by the next change of phase.
    pub refusal: Option<String>,
    /// [`crate::service::Snapshot::language_hint`].
    pub language_hint: Option<LangCode>,
    /// [`crate::service::Snapshot::replacements`], in the user's order.
    pub replacements: Rc<Vec<Replacement>>,
    /// [`crate::service::Snapshot::builtin_off`].
    pub builtin_off: Rc<Vec<String>>,
    /// [`crate::service::Snapshot::builtin_on`].
    pub builtin_on: bool,
    /// [`crate::service::Snapshot::voice_phrases`].
    pub voice_phrases: Rc<Vec<UserPhrase>>,
    /// [`crate::service::Snapshot::voice_commands`].
    pub voice_commands: Rc<Vec<OwnCommandRow>>,
    /// [`crate::service::Snapshot::downloaded`].
    pub downloaded: Vec<&'static str>,
    /// [`crate::service::Snapshot::probe`].
    pub probe: Option<Probe>,
    /// [`crate::service::Snapshot::probe_asked`].
    pub probe_asked: Option<ProbeAsked>,
    /// [`crate::service::Snapshot::actions`].
    pub actions: Rc<Vec<Action>>,
    /// [`crate::service::Snapshot::rewriter`].
    pub rewriter: RewriterState,
    /// The text actions, the one at work and its last failure, for the list's open row.
    pub text_actions: panel_actions::ActionsState,
    /// [`crate::service::Snapshot::troubles`].
    pub troubles: Vec<Trouble>,
}

impl DictationModel {
    /// Creates the model and follows the service's changes; it notifies only when something it
    /// holds changes, at most once per [`follow::UPDATE_GAP`], and always with the latest state.
    /// Create it once per app.
    pub fn new(shared: Arc<Shared>, cx: &mut App) -> Entity<Self> {
        let (on_change, changes) = follow::changes();
        shared.set_on_change(on_change);
        let model = cx.new(|_| {
            let mut model = Self {
                recording: false,
                phase: panel::Phase::Idle,
                paused: false,
                model: None,
                to_fetch: 0,
                mic: None,
                playing: None,
                speaker: None,
                draft: None,
                review: None,
                listed: Rc::default(),
                items: Rc::default(),
                tags: Rc::default(),
                deletable_prompts: 0,
                revision: 0,
                refusal: None,
                language_hint: None,
                replacements: Rc::default(),
                builtin_off: Rc::default(),
                builtin_on: false,
                voice_phrases: Rc::default(),
                voice_commands: Rc::default(),
                downloaded: Vec::new(),
                probe: None,
                probe_asked: None,
                actions: Rc::default(),
                rewriter: RewriterState::default(),
                text_actions: panel_actions::ActionsState::default(),
                troubles: Vec::new(),
            };
            model.follow(&shared);
            model
        });
        changes.follow(&model, move |model| model.follow(&shared), cx);
        model
    }

    /// Takes the service's state now; whether anything changed.
    fn follow(&mut self, shared: &Shared) -> bool {
        let (recording, phase, state) = (shared.recording(), shared.phase(), shared.model());
        let to_fetch = shared.read_snapshot(|s| s.to_fetch).unwrap_or_default();
        let mic = shared.read_snapshot(|s| s.mic.clone()).flatten();
        let (playing, speaker) = shared
            .read_snapshot(|s| (s.playing.clone(), s.speaker.clone()))
            .unwrap_or_default();
        let draft = shared
            .read_snapshot(|s| {
                panel::draft(s).map(|(text, preview)| {
                    let (end, muted) = panel::joined(text, &preview, panel::TAIL_CHARS);
                    (SharedString::from(end), muted)
                })
            })
            .flatten();
        let review = shared.read_snapshot(panel::reviewed).flatten();
        let paused = shared
            .read_snapshot(|s| s.paused.is_some())
            .unwrap_or(false);
        let revision = self.revision;
        let rows = shared
            .read_snapshot(|s| {
                (s.revision != revision).then(|| {
                    let deletable = logic::deletable_prompts(&s.dictations);
                    (s.revision, logic::listed(&s.dictations), deletable)
                })
            })
            .flatten();
        let tags = shared.read_snapshot(|s| s.tags.clone()).unwrap_or_default();
        let language_hint = shared.read_snapshot(|s| s.language_hint.clone()).flatten();
        let (replacements, builtin_off, builtin_on) = shared
            .read_snapshot(|s| (s.replacements.clone(), s.builtin_off.clone(), s.builtin_on))
            .unwrap_or_default();
        let downloaded = shared
            .read_snapshot(|s| s.downloaded.clone())
            .unwrap_or_default();
        let voice_phrases = shared
            .read_snapshot(|s| s.voice_phrases.clone())
            .unwrap_or_default();
        let mut changed = false;
        if self.phase != phase {
            self.refusal = None;
            changed = true;
        }
        if self.recording != recording
            || self.paused != paused
            || self.model != state
            || self.to_fetch != to_fetch
            || self.mic != mic
            || self.draft != draft
            || self.review != review
            || self.playing != playing
            || self.speaker != speaker
            || self.language_hint != language_hint
        {
            changed = true;
        }
        (self.language_hint, self.review, self.paused) = (language_hint, review, paused);
        (self.playing, self.speaker) = (playing, speaker);
        self.to_fetch = to_fetch;
        (self.recording, self.phase, self.model, self.mic, self.draft) =
            (recording, phase, state, mic, draft);
        if let Some((revision, listed, deletable)) = rows {
            self.revision = revision;
            if self.deletable_prompts != deletable {
                self.deletable_prompts = deletable;
                changed = true;
            }
            if *self.listed != listed {
                self.items = Rc::new(logic::items(&listed));
                self.listed = Rc::new(listed);
                changed = true;
            }
        }
        if *self.tags != tags {
            self.tags = Rc::new(tags);
            changed = true;
        }
        if *self.replacements != replacements {
            self.replacements = Rc::new(replacements);
            changed = true;
        }
        if *self.builtin_off != builtin_off || self.builtin_on != builtin_on {
            (self.builtin_off, self.builtin_on) = (Rc::new(builtin_off), builtin_on);
            changed = true;
        }
        if self.downloaded != downloaded {
            self.downloaded = downloaded;
            changed = true;
        }
        if *self.voice_phrases != voice_phrases {
            self.voice_phrases = Rc::new(voice_phrases);
            changed = true;
        }
        let voice_commands = shared
            .read_snapshot(|s| s.voice_commands.clone())
            .unwrap_or_default();
        if *self.voice_commands != voice_commands {
            self.voice_commands = Rc::new(voice_commands);
            changed = true;
        }
        let (probe, asked) = shared
            .read_snapshot(|s| (s.probe.clone(), s.probe_asked))
            .unwrap_or_default();
        if self.probe != probe || self.probe_asked != asked {
            (self.probe, self.probe_asked) = (probe, asked);
            changed = true;
        }
        let (actions, rewriter) = shared
            .read_snapshot(|s| (s.actions.clone(), s.rewriter))
            .unwrap_or_default();
        if *self.actions != actions || self.rewriter != rewriter {
            (self.actions, self.rewriter) = (Rc::new(actions), rewriter);
            changed = true;
        }
        let text_actions = shared
            .read_snapshot(panel_actions::ActionsState::of)
            .unwrap_or_default();
        if self.text_actions != text_actions {
            self.text_actions = text_actions;
            changed = true;
        }
        let troubles = shared
            .read_snapshot(|s| s.troubles.clone())
            .unwrap_or_default();
        if self.troubles != troubles {
            self.troubles = troubles;
            changed = true;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use toolcrab_speech::languages::LANGUAGES;
    use toolcrab_ui::i18n::SPEECH_LANGUAGE_NAMES;

    #[test]
    fn every_offered_language_has_its_name_in_the_catalogs_order() {
        let codes: Vec<&str> = LANGUAGES.iter().map(|language| language.code).collect();
        let named: Vec<&str> = SPEECH_LANGUAGE_NAMES
            .iter()
            .map(|(code, _)| *code)
            .collect();
        assert_eq!(named, codes);
    }

    #[test]
    fn the_tray_mark_follows_the_recording() {
        assert_eq!(tray_mark(true), Some(TrayMark::Recording));
        assert_eq!(tray_mark(false), None);
    }
}
