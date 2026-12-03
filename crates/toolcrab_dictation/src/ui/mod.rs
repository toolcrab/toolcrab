//! What the app shows of the dictation: whether it records (for the tray mark), the chosen
//! model's state (for the settings page), the rows of the section's list and what plays,
//! brought from the service to the main thread through a channel and a GPUI task.

pub mod contract;
mod language_picker;
pub mod logic;
pub mod panel;
pub mod panel_actions;
mod quick;
mod replacements;
mod section;
mod text_actions;
mod voice_commands;
mod voice_phrases;

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use gpui::{App, AppContext, Entity, SharedString};
use toolcrab_platform::TrayMark;
use toolcrab_speech::LangCode;
use toolcrab_ui::attention::Tone;
use toolcrab_ui::i18n::{bytes, percent};
use toolcrab_ui::{key, t};

use crate::Shared;
use crate::commands::{MODEL_CANCEL, MODEL_DOWNLOAD};
use crate::service::{
    Action, Dictation, MicProblem, ModelState, OwnCommandRow, Playing, Probe, Replacement,
    RewriterState, SpeakerProblem, TagUse, TextModels, Trouble, UserPhrase,
};

/// The least time between two updates of the model: a download reports every megabyte.
const UPDATE_GAP: Duration = Duration::from_millis(100);

/// The native name of each offered language, for the settings page.
pub const LANGUAGE_NAMES: [(&str, &str); 44] = [
    ("es", "Español"),
    ("it", "Italiano"),
    ("en", "English"),
    ("pt", "Português"),
    ("de", "Deutsch"),
    ("ja", "日本語"),
    ("ru", "Русский"),
    ("pl", "Polski"),
    ("fr", "Français"),
    ("ca", "Català"),
    ("nl", "Nederlands"),
    ("id", "Bahasa Indonesia"),
    ("tr", "Türkçe"),
    ("ms", "Bahasa Melayu"),
    ("uk", "Українська"),
    ("sv", "Svenska"),
    ("vi", "Tiếng Việt"),
    ("no", "Norsk"),
    ("fi", "Suomi"),
    ("th", "ไทย"),
    ("ko", "한국어"),
    ("ro", "Română"),
    ("sk", "Slovenčina"),
    ("tl", "Tagalog"),
    ("hr", "Hrvatski"),
    ("da", "Dansk"),
    ("cs", "Čeština"),
    ("ar", "العربية"),
    ("bg", "Български"),
    ("el", "Ελληνικά"),
    ("gl", "Galego"),
    ("zh", "中文"),
    ("mk", "Македонски"),
    ("ta", "தமிழ்"),
    ("bs", "Bosanski"),
    ("hu", "Magyar"),
    ("ur", "اردو"),
    ("et", "Eesti"),
    ("hi", "हिन्दी"),
    ("sl", "Slovenščina"),
    ("lv", "Latviešu"),
    ("az", "Azərbaycanca"),
    ("sr", "Српски"),
    ("he", "עברית"),
];

/// The native name of language `code`; the code itself for one not offered.
pub fn language_name(code: &str) -> &str {
    LANGUAGE_NAMES
        .iter()
        .find(|(known, _)| *known == code)
        .map_or(code, |(_, name)| name)
}

/// The tray mark for a service that `recording`.
pub fn tray_mark(recording: bool) -> Option<TrayMark> {
    recording.then_some(TrayMark::Recording)
}

/// What the settings row of the chosen model shows.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelView {
    pub text: String,
    /// The share downloaded, `0.0..=1.0`; only while downloading.
    pub fraction: Option<f32>,
    /// The button's text and the command it dispatches.
    pub button: Option<(String, &'static str)>,
    /// Set while the model cannot be used: the row is marked and its button made primary.
    pub alert: Option<Tone>,
    /// The text may be cut short with an ellipsis (a failure's reason has no length limit);
    /// else it keeps its whole width on one line and the row's label gives way.
    pub shortens: bool,
    /// A failure's error as written (English, technical), shown in the text's tooltip.
    pub detail: Option<String>,
}

/// The row of the speech model of `size` bytes in `state`. Progress past the total counts as the
/// total.
pub fn model_view(state: &ModelState, size: u64) -> ModelView {
    model_view_with(state, size, MODEL_DOWNLOAD, MODEL_CANCEL)
}

/// `model_view` whose buttons dispatch `download` (also to try again) and `cancel`.
pub fn model_view_with(
    state: &ModelState,
    size: u64,
    download: &'static str,
    cancel: &'static str,
) -> ModelView {
    let button = |key: &str, command| Some((t!(key), command));
    match state {
        ModelState::Missing => ModelView {
            text: t!("settings.dictation.model_missing", size = bytes(size)),
            fraction: None,
            button: button(key!("settings.dictation.model_download"), download),
            alert: Some(Tone::Warning),
            shortens: false,
            detail: None,
        },
        ModelState::Downloading { done, total } => {
            let done = (*done).min(*total);
            let fraction = if *total == 0 {
                0.0
            } else {
                done as f64 / *total as f64
            };
            let progress = t!(
                "settings.dictation.model_progress",
                done = bytes(done),
                total = bytes(*total)
            );
            ModelView {
                text: format!("{} · {progress}", percent((fraction * 100.0).floor())),
                fraction: Some(fraction as f32),
                button: button(key!("settings.dictation.model_cancel"), cancel),
                alert: None,
                shortens: false,
                detail: None,
            }
        }
        ModelState::Ready => ModelView {
            text: t!("settings.dictation.model_ready"),
            fraction: None,
            button: None,
            alert: None,
            shortens: false,
            detail: None,
        },
        ModelState::Failed(why) => ModelView {
            text: t!(
                "settings.dictation.model_failed",
                reason = contract::failure_reason(why)
            ),
            fraction: None,
            button: button(key!("settings.dictation.model_retry"), download),
            alert: Some(Tone::Error),
            shortens: true,
            detail: Some(why.detail.clone()),
        },
    }
}

/// Whether a dictation records, its phase, the chosen model's state and the dictations, as the
/// main thread last heard.
pub struct DictationModel {
    pub recording: bool,
    pub phase: panel::Phase,
    /// The recording is paused (`Snapshot::paused`).
    pub paused: bool,
    /// `None` while the service does not run.
    pub model: Option<ModelState>,
    /// The microphone's last problem.
    pub mic: Option<MicProblem>,
    /// What plays (`Shared::play_position` says where).
    pub playing: Option<Playing>,
    /// The audio output's last problem; cleared by the next playback that starts.
    pub speaker: Option<SpeakerProblem>,
    /// The end of the panel's dictation decoded so far and its draft after it, and where the
    /// draft starts in it (`panel::draft`, `panel::joined`).
    pub draft: Option<(SharedString, usize)>,
    /// The dictation in review (`panel::reviewed`).
    pub review: Option<panel::Reviewed>,
    /// The dictations of the list (`logic::listed`), taken again only when the service's
    /// `Snapshot::revision` changes.
    pub listed: Rc<Vec<Dictation>>,
    /// The row of each of `listed`, in its order.
    pub items: Rc<Vec<logic::Item>>,
    /// Every tag with its use count, most used first; a rename changes no revision.
    pub tags: Rc<Vec<TagUse>>,
    /// Of every dictation, not only `listed` (`logic::deletable_prompts`).
    pub deletable_prompts: usize,
    revision: u64,
    /// Why the last start from the section did not happen; cleared by the next change of phase.
    pub refusal: Option<String>,
    /// `Snapshot::language_hint`.
    pub language_hint: Option<LangCode>,
    /// `Snapshot::replacements`, in the user's order.
    pub replacements: Rc<Vec<Replacement>>,
    /// `Snapshot::builtin_off`.
    pub builtin_off: Rc<Vec<String>>,
    /// `Snapshot::builtin_on`.
    pub builtin_on: bool,
    /// `Snapshot::voice_phrases`.
    pub voice_phrases: Rc<Vec<UserPhrase>>,
    /// `Snapshot::voice_commands`.
    pub voice_commands: Rc<Vec<OwnCommandRow>>,
    /// `Snapshot::downloaded`.
    pub downloaded: Vec<&'static str>,
    /// `Snapshot::text_model`; `None` while the service does not run.
    pub text_model: Option<TextModels>,
    /// `Snapshot::probe`.
    pub probe: Option<Probe>,
    /// `Snapshot::actions`.
    pub actions: Rc<Vec<Action>>,
    /// `Snapshot::rewriter`.
    pub rewriter: RewriterState,
    /// The text actions, the one at work and its last failure, for the list's open row.
    pub text_actions: panel_actions::ActionsState,
    /// `Snapshot::troubles`.
    pub troubles: Vec<Trouble>,
}

impl DictationModel {
    /// Creates the model and follows the service's changes; it notifies only when something it
    /// holds changes, at most once per `UPDATE_GAP`, and always with the latest state. Create it
    /// once per app.
    pub fn new(shared: Arc<Shared>, cx: &mut App) -> Entity<Self> {
        let (sender, mut changes) = futures::channel::mpsc::unbounded::<()>();
        shared.set_on_change(Arc::new(move || {
            let _ = sender.unbounded_send(());
        }));
        let model = cx.new(|_| {
            let mut model = Self {
                recording: false,
                phase: panel::Phase::Idle,
                paused: false,
                model: None,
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
                text_model: None,
                probe: None,
                actions: Rc::default(),
                rewriter: RewriterState::default(),
                text_actions: panel_actions::ActionsState::default(),
                troubles: Vec::new(),
            };
            model.follow(&shared);
            model
        });
        let weak = model.downgrade();
        cx.spawn(async move |cx| {
            while changes.next().await.is_some() {
                while changes.try_recv().is_ok() {}
                let alive = weak.update(cx, |model, cx| {
                    if model.follow(&shared) {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    return;
                }
                cx.background_executor().timer(UPDATE_GAP).await;
            }
        })
        .detach();
        model
    }

    /// Takes the service's state now; whether anything changed.
    fn follow(&mut self, shared: &Shared) -> bool {
        let (recording, phase, state) = (shared.recording(), shared.phase(), shared.model());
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
        let text_model = shared.read_snapshot(|s| s.text_model.clone());
        if self.text_model != text_model {
            self.text_model = text_model;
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
        let probe = shared.read_snapshot(|s| s.probe.clone()).flatten();
        if self.probe != probe {
            self.probe = probe;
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
    use crate::service::{DownloadFailure, FailureCause};
    use toolcrab_speech::languages::LANGUAGES;

    #[test]
    fn every_offered_language_has_its_name_in_the_catalogs_order() {
        let codes: Vec<&str> = LANGUAGES.iter().map(|language| language.code).collect();
        let named: Vec<&str> = LANGUAGE_NAMES.iter().map(|(code, _)| *code).collect();
        assert_eq!(named, codes);
        assert_eq!(language_name("uk"), "Українська");
        assert_eq!(language_name("cy"), "cy", "not offered: the code");
    }

    #[test]
    fn the_tray_mark_follows_the_recording() {
        assert_eq!(tray_mark(true), Some(TrayMark::Recording));
        assert_eq!(tray_mark(false), None);
    }

    const MB: u64 = 1 << 20;

    fn downloading(done: u64, total: u64) -> ModelView {
        model_view(&ModelState::Downloading { done, total }, 574 * MB)
    }

    fn button(text: &str, command: &'static str) -> Option<(String, &'static str)> {
        Some((text.to_string(), command))
    }

    #[test]
    fn a_missing_ready_or_failed_model_says_so_and_offers_what_fits() {
        assert_eq!(
            model_view(&ModelState::Missing, 574 * MB),
            ModelView {
                text: "Not downloaded · 574 MB".into(),
                fraction: None,
                button: button("Download", MODEL_DOWNLOAD),
                alert: Some(Tone::Warning),
                shortens: false,
                detail: None,
            }
        );
        assert_eq!(
            model_view(&ModelState::Missing, 0).text,
            "Not downloaded · 0 B"
        );
        assert_eq!(
            model_view(&ModelState::Ready, 574 * MB),
            ModelView {
                text: "Downloaded".into(),
                fraction: None,
                button: None,
                alert: None,
                shortens: false,
                detail: None,
            }
        );
        let failed = |cause, detail: &str| {
            model_view(
                &ModelState::Failed(DownloadFailure {
                    cause,
                    detail: detail.into(),
                }),
                MB,
            )
        };
        assert_eq!(
            failed(FailureCause::Server(404), "HTTP status 404"),
            ModelView {
                text: "Download failed: the server answered with error 404".into(),
                fraction: None,
                button: button("Try again", MODEL_DOWNLOAD),
                alert: Some(Tone::Error),
                shortens: true,
                detail: Some("HTTP status 404".into()),
            }
        );
        let full = failed(
            FailureCause::DiskFull,
            "disk error: No space left (os error 28)",
        );
        assert_eq!(full.text, "Download failed: the disk is full");
        assert_eq!(
            full.detail.as_deref(),
            Some("disk error: No space left (os error 28)"),
            "the raw text apart, for the tooltip"
        );
        assert_eq!(
            failed(FailureCause::Unexpected, "").detail.as_deref(),
            Some(""),
            "an empty detail stays empty"
        );
    }

    #[test]
    fn a_download_shows_its_share_floored_and_can_be_cancelled() {
        assert_eq!(
            downloading(241 * MB, 574 * MB),
            ModelView {
                text: "41% · 241 MB of 574 MB".into(),
                fraction: Some(241.0 / 574.0),
                button: button("Cancel", MODEL_CANCEL),
                alert: None,
                shortens: false,
                detail: None,
            }
        );
        let start = downloading(0, 574 * MB);
        assert_eq!(
            (start.text.as_str(), start.fraction),
            ("0% · 0 B of 574 MB", Some(0.0))
        );
        let almost = downloading(574 * MB - 1, 574 * MB);
        assert!(almost.text.starts_with("99% · "), "{}", almost.text);
        let end = downloading(574 * MB, 574 * MB);
        assert_eq!(
            (end.text.as_str(), end.fraction),
            ("100% · 574 MB of 574 MB", Some(1.0))
        );
    }

    #[test]
    fn progress_past_the_total_or_of_an_empty_total_stays_in_range() {
        let past = downloading(600 * MB, 574 * MB);
        assert_eq!(
            (past.text.as_str(), past.fraction),
            ("100% · 574 MB of 574 MB", Some(1.0))
        );
        let empty = downloading(0, 0);
        assert_eq!(
            (empty.text.as_str(), empty.fraction),
            ("0% · 0 B of 0 B", Some(0.0))
        );
        let nothing_expected = downloading(5, 0);
        assert_eq!(nothing_expected.fraction, Some(0.0));
        assert_eq!(nothing_expected.button, button("Cancel", MODEL_CANCEL));
        assert_eq!(
            nothing_expected.alert, None,
            "a download under way is no alert"
        );
    }
}
