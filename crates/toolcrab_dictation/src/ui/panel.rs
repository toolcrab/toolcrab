//! The recording panel: a small window at the bottom centre of the primary display (or by the text
//! caret, [`toolcrab_core::PanelPlace`]) while a dictation records or awaits its text. Recording,
//! its row holds the level, the time, the "After stopping" choice (`[dictation] after_stop`: show
//! the text, paste, paste and send; stored like the Settings page, so it holds from this stop on),
//! Pause, Stop, whose tooltip says what follows, and Cancel, which asks first on a long recording;
//! the draft and the suggestion to add a language heard grow it upward. After a stop in review
//! ([`Snapshot::review`]) it grows into a field with the text, the same choice in its top row (for
//! the next dictation), and Paste and send, Paste and Copy at the right edge; the dictation hotkey
//! then does what `[dictation] review_hotkey` says ([`press()`]). Beside the choice, on its inner
//! side, a button with a menu switches the automatic actions (`[dictation] auto_actions`). A
//! dictation started with Toolcrab in front has nothing to paste into: its row hides the choice and
//! its stop shows the text ([`review::ending`]). "Continue recording" in the review records more
//! words into it, at the field's cursor ([`continues`], [`continue_at`]): the panel is the
//! recording one again, without either choice, then the review with the merged text. It takes the
//! keyboard from the app the user dictates into only when the user clicks into that field, and
//! gives it back before a paste. After Escape stopped a recording it says for a few seconds that
//! the recording is kept in the list, with Open and ✕ ([`note_line`]). A review yields the one
//! panel place to the read-aloud player ([`firmness`]); the hotkey then only asks the place back.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, Context, DismissEvent, Entity, Focusable, FontFeatures, Global,
    InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Task, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Escape, InputEvent, Textarea, TextareaState};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::popover::Popover;
use gpui_component::spinner::Spinner;
use gpui_component::{
    ActiveTheme, Disableable, Icon, IconName, Selectable, Sizable, h_flex, v_flex,
};
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_platform::{AppId, Capability, CaretSide};
use toolcrab_speech::recorder::BANDS;
use toolcrab_ui::action_row::{
    GET_MODEL, GroupClick, Line, Measured, action_group, failure_text as action_failure_text,
    label_width, line_content, more_width,
};
use toolcrab_ui::attention::Tone;
use toolcrab_ui::escape::EscapeHold;
use toolcrab_ui::failure_line::{FAILURE_LINE_HEIGHT, failure_height, failure_line};
use toolcrab_ui::panel::{Anchor, Firmness, Occupant, PanelWindow, Wanted, reads_caret};
use toolcrab_ui::popup_tip::PopupTips;
use toolcrab_ui::{Lucide, host, hotkeys, key, labelled_icon_button, named, t};

use super::DictationModel;
use super::contract::dictation_settings;
use super::panel_actions::{
    self, FieldShows, ReviewActions, Stamp, Translate, cancel_command, run_command,
    translate_command, translate_width, undo_command,
};
#[cfg(test)]
use super::section::HINT_TIP;
use super::section::{language_hint, language_hint_view};
use super::text_actions::{self, AutoLabel, AutoMenu};
use crate::commands::{
    DISCARD, NOTE_CLOSE, PAUSE, RESUME, REVIEW_CLOSE, REVIEW_CONTINUE, REVIEW_COPY, REVIEW_HOLD,
    REVIEW_PASTE, STOP, TOGGLE,
};
use crate::service::{
    AfterStop, Audio, Dictation, EMPTY, NOT_PASTED_ACCESS, NOT_PASTED_APP, NOT_PASTED_ELEVATED,
    NOT_PASTED_GONE, NoteState, PASTE_FAILED, Review, ReviewFailure, ReviewHotkey, ReviewState,
    RewriterState, Snapshot, State, dictation, review,
};
use crate::{ID, Shared};
use toolcrab_ui::clicks::{OnFirstClick, TriggerOnFirstClick};

/// What the panel shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Recording,
    /// A dictation of this session waits for or runs its decoding.
    Transcribing,
    /// A stopped dictation is in review ([`Snapshot::review`]); `decoding` as in `Transcribing`.
    Review {
        decoding: bool,
    },
    /// After a quiet stop ([`Snapshot::saved_note`]); `decoding` as in `Transcribing`.
    Note {
        state: NoteState,
        decoding: bool,
    },
}

/// The panel's size in points without a draft; wide enough for the level meter and the time
/// beside it, and for the time beside the question before a discard.
pub const SIZE: (f64, f64) = (464.0, 40.0);
/// The panel's least width in review, in points; wider when the labels need it
/// ([`panel_actions::review_width`]), up to [`MAX_REVIEW_WIDTH`].
pub const REVIEW_WIDTH: f64 = 560.0;
pub const MAX_REVIEW_WIDTH: f64 = 760.0;
/// Lines of text the review field shows, short and tall ([`Shape::Review`]).
pub const REVIEW_LINES: usize = 8;
pub const REVIEW_TALL_LINES: usize = 18;
/// Height of the review's top row (↕ and ✕), in points.
const REVIEW_TOP: f64 = toolcrab_ui::tokens::PANEL_TOP_ROW as f64;
/// The review field's padding, top and bottom together, in points.
const FIELD_PADDING: f64 = 16.0;
/// Height of one line over the review's buttons, in points.
const LINE_OVER_HEIGHT: u32 = 24;
/// What a failure sentence over the review's buttons leaves free above and below it, in points:
/// one line of it takes [`LINE_OVER_HEIGHT`].
const FAILURE_PADDING: f32 = (LINE_OVER_HEIGHT as f32 - FAILURE_LINE_HEIGHT) / 2.0;
/// What a line over the review's buttons is narrower than the window, in points: its padding (12
/// a side) and the window's border (1 a side).
const LINE_OVER_INSET: f32 = 26.0;
/// The [`failure_line`] that says why the review was not pasted.
const REVIEW_FAILURE: &str = "dictation-review-failure";
/// The holder of the review's action line and its tooltip.
const ACTION_LINE_TIP: &str = "dictation-review-action-line-tip";
const REVIEW_LINE_TIP: &str = "dictation-review-line-tip";
const DELETE_QUESTION_TIP: &str = "dictation-panel-delete-question-tip";
/// Lines of the draft shown; older ones are cut off at the top.
pub const TEXT_LINES: usize = 3;
/// Height of one line of the draft, in points.
const LINE_HEIGHT: f64 = 20.0;
/// Space above the draft, in points.
const TEXT_GAP: f64 = 10.0;
/// Height of the language suggestion's line over the rest, in points.
const HINT_HEIGHT: f64 = 34.0;
/// Room over the recording panel for the open menu of the automatic actions, in points; a
/// longer menu scrolls.
const AUTO_MENU_ROOM: f64 = 200.0;
/// Space between that open menu and the panel's box, in points.
const AUTO_MENU_GAP: f64 = 4.0;
/// Height of a small button (gpui-component's `Size::Small`), in points.
const SMALL_BUTTON: f64 = 24.0;
/// The widest the button of the automatic actions grows in the recording row, in points; the
/// row's fixed controls keep their room.
const AUTO_MAX_WIDTH: f64 = 120.0;
/// Characters of the draft's end handed to the view: more than [`TEXT_LINES`] hold, so the box
/// is full, yet a long dictation is not laid out whole on every tick.
pub const TAIL_CHARS: usize = 400;
/// How often the level meter and the time are redrawn while recording.
pub(super) const TICK: Duration = Duration::from_millis(60);
/// How often the countdown of a paste-and-send is redrawn.
const COUNTDOWN_TICK: Duration = Duration::from_millis(200);
/// Bars of the level meter: one per frequency band of the microphone.
const BARS: usize = BANDS;
/// A band this quiet (dB below full scale) or quieter shows as an empty bar.
const FLOOR_DB: f32 = -60.0;
/// A band this loud (dB below full scale) or louder fills its bar.
const TOP_DB: f32 = -10.0;
/// What a bar keeps of the one before it when its band drops, so a fall reads smoothly.
const FALL: f32 = 0.6;
/// How much louder (dB) each bar's band is taken than the one on its left: about 3 dB per octave
/// over the 100 Hz to 7 kHz the bands span, since speech is weaker in the high bands.
const TILT_DB_PER_BAR: f32 = 1.15;
/// A recording longer than this is discarded only after a second click.
const ASK_AFTER: Duration = Duration::from_secs(10);
/// How long, in ms, the review's paste and copy buttons ignore clicks after the panel came back
/// from a continuation: its Cancel sits where they are, so a double click would paste.
pub const RETURN_GUARD_MS: u64 = 600;

/// Whether a click on the review's paste and copy buttons at `now_ms` is ignored, the panel
/// having come back from a continuation at `returned_at_ms` (`None`: it did not); a clock set
/// back guards nothing.
pub fn guards(now_ms: u64, returned_at_ms: Option<u64>) -> bool {
    returned_at_ms
        .and_then(|at| now_ms.checked_sub(at))
        .is_some_and(|since| since < RETURN_GUARD_MS)
}

/// The height the caret anchor is chosen for ([`toolcrab_ui::panel::caret_anchor`]): the panel
/// with a draft and a suggestion, so either arriving later grows it away from the caret.
fn caret_height() -> f64 {
    panel_size(Above::ALL).1
}

/// Whether Cancel asks before discarding a recording that ran for `elapsed`.
pub fn asks_before_discard(elapsed: Duration) -> bool {
    elapsed > ASK_AFTER
}

/// The phase `snapshot` shows. A dictation picked up from an earlier run is never delivered
/// and one waiting for a model to download may wait long, so neither counts.
pub fn phase(snapshot: &Snapshot) -> Phase {
    let decoding_any = snapshot.dictations.iter().any(decoding);
    if snapshot.recording.is_some() {
        Phase::Recording
    } else if snapshot.review.is_some() {
        Phase::Review {
            decoding: decoding_any,
        }
    } else if let Some(note) = &snapshot.saved_note {
        Phase::Note {
            state: note.state,
            decoding: decoding_any,
        }
    } else if decoding_any {
        Phase::Transcribing
    } else {
        Phase::Idle
    }
}

fn decoding(dictation: &Dictation) -> bool {
    !dictation.recovered
        && match dictation.state {
            State::Transcribing => true,
            State::Pending => dictation.waiting.is_none(),
            _ => false,
        }
}

/// The dictation the panel is about: the recording one, else the newest one decoding.
fn busy(snapshot: &Snapshot) -> Option<&Dictation> {
    match &snapshot.recording {
        Some(id) => snapshot.dictations.iter().find(|d| &d.id == id),
        None => snapshot.dictations.iter().find(|d| decoding(d)),
    }
}

/// The app the busy dictation of `snapshot` was started in; `None` when unknown or nothing is
/// busy.
pub fn origin(snapshot: &Snapshot) -> Option<AppId> {
    busy(snapshot).and_then(|d| d.app.clone())
}

/// The text decoded so far of the busy dictation of `snapshot` and the draft of its words after
/// that ([`Snapshot::preview`], only while it records); `None` while nothing is busy, neither has
/// words yet or the note after a quiet stop shows. For a continuation: the kept text up to its
/// insert place, and all its new words ([`Dictation::added`] and the preview) as the draft, as none
/// is in the text yet.
pub fn draft(snapshot: &Snapshot) -> Option<(&str, String)> {
    if matches!(phase(snapshot), Phase::Note { .. }) {
        return None;
    }
    let d = busy(snapshot)?;
    let recording = snapshot.recording.as_ref() == Some(&d.id);
    let preview = if recording {
        snapshot.preview.trim()
    } else {
        ""
    };
    let (text, new) = match &d.continued {
        Some(c) => {
            let added = d.added();
            let words: Vec<&str> = [added.trim(), preview]
                .into_iter()
                .filter(|w| !w.is_empty())
                .collect();
            (c.text.get(..c.at).unwrap_or(&c.text), words.join(" "))
        }
        None => (d.text.as_str(), preview.to_string()),
    };
    let text = text.trim();
    (!text.is_empty() || !new.is_empty()).then_some((text, new))
}

/// The setting the panel's "After stopping" control stores.
const AFTER_STOP: &str = "dictation.after_stop";

/// This session sends an Enter after the paste keys: what the "After stopping" setting offers
/// paste-and-send by.
pub(super) fn sends() -> bool {
    #[cfg(test)]
    if let Some(sends) = tests::SENDS.get() {
        return sends;
    }
    toolcrab_platform::capabilities().offers(Some(Capability::SyntheticPaste))
}

/// The panel's "After stopping" choices in their order; paste-and-send only where the session
/// `sends`, as on the Settings page.
pub fn after_stop_choices(sends: bool) -> Vec<AfterStop> {
    [AfterStop::Review, AfterStop::Paste, AfterStop::PasteAndSend]
        .into_iter()
        .filter(|after| sends || *after != AfterStop::PasteAndSend)
        .collect()
}

/// The "After stopping" choices the panel offers beside a dictation: none for one with no app
/// to paste into (`no_target`: started with Toolcrab in front, whose stop always shows the
/// text, [`review::ending`]; in review, [`no_paste_target`]), so the control is hidden there.
pub fn ending_choices(sends: bool, no_target: bool) -> Vec<AfterStop> {
    if no_target {
        Vec::new()
    } else {
        after_stop_choices(sends)
    }
}

/// What the recording row shows beside the level, the time, Stop and Cancel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingRow {
    /// What Stop leads to ([`stop_tooltip`]).
    pub ending: AfterStop,
    /// The "After stopping" choices; none hides the control.
    pub choices: Vec<AfterStop>,
    /// The button of the automatic actions.
    pub auto: bool,
    /// It records more words into a reviewed dictation: Cancel drops only those.
    pub continuing: bool,
}

/// The row for a recording with `after` set, where the session `sends`, started with Toolcrab
/// in front or not, `continuing` a review ([`ReviewState::Continuing`]) or not. A continuation
/// always goes back to its review and runs no automatic action, so it offers neither choice.
pub fn recording_row(
    after: AfterStop,
    sends: bool,
    in_toolcrab: bool,
    continuing: bool,
) -> RecordingRow {
    if continuing {
        return RecordingRow {
            ending: AfterStop::Review,
            choices: Vec::new(),
            auto: false,
            continuing,
        };
    }
    RecordingRow {
        ending: review::ending(after, in_toolcrab),
        choices: ending_choices(sends, in_toolcrab),
        auto: true,
        continuing,
    }
}

/// The choice `after` shows as: where the session does not send, paste-and-send pastes only.
pub fn after_stop_shown(after: AfterStop, sends: bool) -> AfterStop {
    match after {
        AfterStop::PasteAndSend if !sends => AfterStop::Paste,
        after => after,
    }
}

/// The key of the Stop button's tooltip: what the stop leads to.
pub fn stop_tooltip(after: AfterStop, sends: bool) -> &'static str {
    match after_stop_shown(after, sends) {
        AfterStop::Paste => key!("dictation.panel.stop_paste_tooltip"),
        AfterStop::PasteAndSend => key!("dictation.panel.stop_send_tooltip"),
        AfterStop::Review => key!("dictation.panel.stop_review_tooltip"),
    }
}

/// One control of the recording row after the level and the time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowControl {
    Auto,
    /// The "After stopping" choices.
    Choices,
    Pause,
    Stop,
    Cancel,
}

/// The controls of `row` from left to right: the optional ones first, then Pause (Resume while
/// paused), Stop and Cancel, which are always there, nearest the edge.
pub fn row_controls(row: &RecordingRow) -> Vec<RowControl> {
    let optional = [
        row.auto.then_some(RowControl::Auto),
        (!row.choices.is_empty()).then_some(RowControl::Choices),
    ];
    optional
        .into_iter()
        .flatten()
        .chain([RowControl::Pause, RowControl::Stop, RowControl::Cancel])
        .collect()
}

/// The Pause control of a recording that writes, the Resume control of one that is `paused`:
/// its icon, its tooltip's key and its command. Only the icon changes, so the row keeps its
/// place.
pub fn pause_control(paused: bool) -> (Lucide, &'static str, &'static str) {
    if paused {
        (Lucide::Play, key!("dictation.panel.resume_tooltip"), RESUME)
    } else {
        (Lucide::Pause, key!("dictation.panel.pause_tooltip"), PAUSE)
    }
}

/// The line beside the frozen time of a recording paused for `paused_for`, its time as
/// [`elapsed_text`] writes it.
pub fn paused_text(paused_for: Duration) -> String {
    t!("dictation.panel.paused", time = elapsed_text(paused_for))
}

/// What a press of the dictation hotkey does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    /// Starts or stops a dictation; a start ends a review.
    Toggle,
    /// The review's paste, with an Enter after it when `send`.
    Paste { send: bool },
    /// The review's copy: the panel cannot paste it.
    Copy,
    /// Nothing: the text is still decoding, a paste or a text action is under way, or the
    /// field is blank.
    Ignore,
}

/// The press in `phase` with `reviewed` in review, its field holding `field` (`None` before it
/// is filled: the dictation's text is pasted), by the `review_hotkey` setting where the session
/// `sends`.
///
/// Decision record: `docs/adr/0076-dictation-delivery.md`.
pub fn press(
    phase: Phase,
    reviewed: Option<&Reviewed>,
    field: Option<&str>,
    hotkey: ReviewHotkey,
    sends: bool,
) -> Press {
    let Some(reviewed) = reviewed.filter(|_| matches!(phase, Phase::Review { .. })) else {
        return Press::Toggle;
    };
    let sending = matches!(reviewed.review.state, ReviewState::Sending { .. });
    if hotkey == ReviewHotkey::NewDictation && !sending {
        return Press::Toggle;
    }
    let pasting = matches!(reviewed.review.state, ReviewState::Pasting { .. });
    let busy = pasting || reviewed.actions.acting();
    if reviewed.text.is_none() || busy || field.is_some_and(|f| kept(Some(f)).is_none()) {
        return Press::Ignore;
    }
    if !reviewed.review.can_paste {
        return Press::Copy;
    }
    Press::Paste {
        send: sending || hotkey == ReviewHotkey::PasteAndSend && sends,
    }
}

/// How often the panel is redrawn in `phase` with `reviewed` in review: the level and the time
/// while recording, the countdown of a paste-and-send; `None`: only on a change.
pub fn tick_every(phase: Phase, reviewed: Option<&Reviewed>) -> Option<Duration> {
    match phase {
        Phase::Recording => Some(TICK),
        Phase::Review { .. }
            if reviewed.is_some_and(|r| matches!(r.review.state, ReviewState::Sending { .. })) =>
        {
            Some(COUNTDOWN_TICK)
        }
        _ => None,
    }
}

/// The whole seconds before `review` is sent by itself at `now_ms`
/// ([`crate::service::Clock::now_ms`]), rounded up: 0 once its time is up; `None` without a
/// countdown.
pub fn countdown(review: &Review, now_ms: u64) -> Option<u64> {
    match review.state {
        ReviewState::Sending { until_ms } => Some(until_ms.saturating_sub(now_ms).div_ceil(1000)),
        _ => None,
    }
}

/// The command that stops the countdown of `review` before the panel changes what it would
/// send; `None` without a countdown.
pub fn hold_command(review: &Review) -> Option<Command> {
    matches!(review.state, ReviewState::Sending { .. })
        .then(|| Command::new(REVIEW_HOLD, json!({ "id": review.id })))
}

/// Whether the field holding `field` now differs from what the countdown of `reviewed` would
/// send, so it is held ([`hold_command`]).
pub fn holds_on_edit(reviewed: &Reviewed, field: &str) -> bool {
    matches!(reviewed.review.state, ReviewState::Sending { .. })
        && reviewed.text.as_deref() != Some(field)
}

/// The command of [`press()`] for review `id` with the field's `field`; `None` for `Ignore`.
pub fn press_command(press: Press, id: &str, field: Option<&str>) -> Option<Command> {
    Some(match press {
        Press::Toggle => Command::new(TOGGLE, json!({})),
        Press::Paste { send } => Command::new(REVIEW_PASTE, review_args(id, field, Some(send))),
        Press::Copy => Command::new(REVIEW_COPY, review_args(id, field, None)),
        Press::Ignore => return None,
    })
}

/// The dictation hotkey, with the review and its field as the panel shows them now.
pub(super) fn hotkey_press(model: &Entity<DictationModel>, cx: &mut App) {
    let (phase, reviewed) = {
        let model = model.read(cx);
        (model.phase, model.review.clone())
    };
    let aside = cx
        .try_global::<Panel>()
        .is_some_and(|panel| panel.aside.is_some());
    let holds = toolcrab_ui::panel::holds(Occupant::Dictation, cx);
    if review_hidden(phase, may_show(holds, aside)) {
        if aside {
            cx.global_mut::<Panel>().aside = None;
            place(model, cx);
        }
        toolcrab_ui::panel::ask_back(Occupant::Dictation, cx);
        return;
    }
    let id = reviewed
        .as_ref()
        .map(|r| r.review.id.clone())
        .unwrap_or_default();
    let panel = cx.try_global::<Panel>();
    let field = panel
        .and_then(|panel| panel.view.as_ref())
        .and_then(|view| view.read(cx).text(&id, cx));
    let window = panel.and_then(|panel| panel.window.handle());
    let hotkey = dictation_settings(cx).review_hotkey();
    let press = press(phase, reviewed.as_ref(), field.as_deref(), hotkey, sends());
    if matches!(press, Press::Paste { .. } | Press::Copy)
        && let Some(window) = window
    {
        let _ = window.update(cx, |_, window, _| give_keys_back(window));
    }
    if let Some(command) = press_command(press, &id, field.as_deref()) {
        host::dispatch(command, cx);
    }
}

/// Whether the review in `phase` is hidden by another panel in the one place or aside (`holds`:
/// [`may_show`]): the hotkey then takes no action on it, it only brings the panel back.
pub fn review_hidden(phase: Phase, holds: bool) -> bool {
    matches!(phase, Phase::Review { .. }) && !holds
}

/// How long the panel stays aside while the main window has not become the active window.
pub const ASIDE_GRACE_MS: u64 = 2_000;

/// The panel stepped aside for the Settings window ([`step_aside`]) at `at_ms` ([`now_ms`]);
/// `main_seen` once the main window was the active window since.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Aside {
    pub at_ms: u64,
    pub main_seen: bool,
}

/// `aside` after a poll at `now_ms` with the main window `main_active` or not; `None` ends it:
/// the main window is not active after it was, or did not become active within
/// [`ASIDE_GRACE_MS`].
pub fn aside_after(aside: Aside, main_active: bool, now_ms: u64) -> Option<Aside> {
    if main_active {
        return Some(Aside {
            main_seen: true,
            ..aside
        });
    }
    (!aside.main_seen && now_ms.saturating_sub(aside.at_ms) < ASIDE_GRACE_MS).then_some(aside)
}

/// Whether the panel's window may show while it claims the place: it `holds` it and is not
/// `aside`.
pub fn may_show(holds: bool, aside: bool) -> bool {
    holds && !aside
}

/// Gives the keyboard back to the app in front, so that a paste reaches it.
fn give_keys_back(window: &mut Window) {
    if let Err(error) = toolcrab_platform::unfocus_overlay(window)
        && !toolcrab_platform::is_unsupported(&error)
    {
        log::error!("{error:#}");
    }
}

/// The line under the review field when the text cannot be pasted from here.
const PASTE_YOURSELF: &str = key!("dictation.panel.paste_yourself");
const SAVED_IN_LIST: &str = key!("dictation.panel.saved_in_list");
/// The line during the countdown of a paste-and-send, and once its time is up.
const SENDING_IN: &str = key!("dictation.panel.sending_in");
const SENDING_NOW: &str = key!("dictation.panel.sending_now");
/// The note after a quiet stop ([`note_line`]).
const SAVING: &str = key!("dictation.panel.saving");
const SAVED_NOTE: &str = key!("dictation.panel.saved_note");

/// What the note after a quiet stop in `state` says: the key of its text, and whether it offers
/// Open, which shows the dictation in the main window; only once it is kept. Its ✕ is always
/// there.
pub fn note_line(state: NoteState) -> (&'static str, bool) {
    match state {
        NoteState::Saving => (SAVING, false),
        NoteState::Saved { .. } => (SAVED_NOTE, true),
        NoteState::NothingHeard { .. } => (EMPTY, false),
    }
}

/// The dictation in review as the panel shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reviewed {
    pub review: Review,
    /// Its text once it is done; `None` while it is still transcribing.
    pub text: Option<String>,
    pub actions: ReviewActions,
    /// Its audio is kept, so more can be recorded into it.
    pub audio: bool,
}

/// The review of `snapshot` with its dictation's text and text actions; `None` without a
/// review.
pub fn reviewed(snapshot: &Snapshot) -> Option<Reviewed> {
    let review = snapshot.review.clone()?;
    let dictation = snapshot.dictations.iter().find(|d| d.id == review.id);
    let text = dictation
        .filter(|d| d.state == State::Done)
        .map(|d| d.text.trim().to_string());
    let audio = dictation.is_some_and(|d| d.audio == Audio::Kept);
    let actions = ReviewActions::of(snapshot, &review.id);
    Some(Reviewed {
        review,
        text,
        actions,
        audio,
    })
}

/// Whether the review offers "Continue recording", as the service takes
/// `dictation.review_continue`: for a decoded dictation with its audio, while the review waits
/// for the user (a failed paste too) and no text action works on it. A paste, a send countdown
/// and a continuation under way are refused.
pub fn continues(reviewed: &Reviewed) -> bool {
    reviewed.text.is_some()
        && reviewed.audio
        && !reviewed.actions.acting()
        && matches!(
            reviewed.review.state,
            ReviewState::Open | ReviewState::Failed(_)
        )
}

/// Where a continuation puts its words into the field's `text`: at the input's `cursor` (a
/// UTF-8 byte offset) once the user `placed` it there, else at the end.
pub fn continue_at(text: &str, cursor: usize, placed: bool) -> usize {
    if placed && text.is_char_boundary(cursor) {
        cursor
    } else {
        text.len()
    }
}

/// `dictation.review_continue` for review `id` with the field's `text` and the insert place
/// `at` in it; without a field the dictation's own text and its end.
pub fn continue_command(id: &str, field: Option<(&str, usize)>) -> Command {
    let mut args = json!({ "id": id });
    if let Some((text, at)) = field {
        (args["text"], args["at"]) = (text.into(), at.into());
    }
    Command::new(REVIEW_CONTINUE, args)
}

/// The field's cursor once `merged` came back from a continuation started on the field's
/// `text` at byte `at`: right after the new words, which stand before the rest of `text`; the
/// end when `merged` does not end with that rest.
pub fn caret_after(text: &str, at: usize, merged: &str) -> usize {
    let blank: &[char] = &[' ', '\t'];
    let (kept, at) = dictation::caret(text, at);
    let rest = kept[at..].trim_start_matches(blank);
    merged
        .strip_suffix(rest)
        .map_or(merged.len(), |head| head.trim_end_matches(blank).len())
}

/// Whether the button "Continue recording" `labelled` wide (with its icon) keeps its label
/// beside the right group `right`: the widest row still has room for "More" `more` wide, the
/// Translate button `translate` wide (0: none) and Undo's slot; else it is an icon alone.
pub fn continue_labelled(labelled: f64, right: &[f64], more: f64, translate: f64) -> bool {
    let fixed: Vec<f64> = right.iter().copied().chain([labelled]).collect();
    panel_actions::left_room(MAX_REVIEW_WIDTH, &fixed, translate) >= more
}

/// Whether the field, filled for the review `filled_for` (`None`: not yet), takes the text of
/// `reviewed` now: once per review, as its text arrives, so a later change never overwrites
/// what the user typed.
pub fn fills(filled_for: Option<&str>, reviewed: &Reviewed) -> bool {
    reviewed.text.is_some() && filled_for != Some(reviewed.review.id.as_str())
}

/// The review's buttons that need the text: Copy always, these where the session has them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewButtons {
    pub paste: bool,
    pub send: bool,
    /// They take a click: the field holds text and no paste, continuation or text action is under
    /// way.
    pub enabled: bool,
    /// `Some(send)` while a paste is under way: the button that started it is shown busy.
    pub pasting: Option<bool>,
    /// The countdown of a paste-and-send runs: Don't send and Send now instead.
    pub sending: bool,
}

/// The buttons for `review` with the field holding `field` (`None` before it is filled), where
/// this session `sends` an Enter after a paste (the capability the "After stopping" setting
/// offers paste-and-send by).
pub fn review_buttons(review: &Review, field: Option<&str>, sends: bool) -> ReviewButtons {
    let pasting = match review.state {
        ReviewState::Pasting { send } => Some(send),
        _ => None,
    };
    ReviewButtons {
        paste: review.can_paste,
        send: review.can_paste && sends,
        enabled: kept(field).is_some()
            && pasting.is_none()
            && review.state != ReviewState::Continuing,
        pasting,
        sending: matches!(review.state, ReviewState::Sending { .. }) && review.can_paste && sends,
    }
}

/// A button of the review's right group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewAction {
    Send,
    Paste,
    Copy,
    /// Stops the countdown ([`hold_command`]).
    DontSend,
    /// Pastes and sends at once, as Send.
    SendNow,
}

impl ReviewButtons {
    /// These buttons while a text action runs (`acting`) or not: it takes no paste.
    pub fn acting(self, acting: bool) -> Self {
        Self {
            enabled: self.enabled && !acting,
            ..self
        }
    }

    /// The right group from left to right: Copy, always there, at the edge; the ones a session
    /// may lack to its left. During the countdown Send now at the edge, Don't send beside it.
    pub fn order(&self) -> Vec<ReviewAction> {
        if self.sending {
            return vec![ReviewAction::DontSend, ReviewAction::SendNow];
        }
        [
            (self.send, ReviewAction::Send),
            (self.paste, ReviewAction::Paste),
            (true, ReviewAction::Copy),
        ]
        .into_iter()
        .filter_map(|(shown, action)| shown.then_some(action))
        .collect()
    }

    /// Every right group these buttons may show for this review: the one of [`Self::order`] and,
    /// where a countdown can come or go, the other; the left group is fitted beside the widest.
    pub fn groups(&self) -> Vec<Vec<ReviewAction>> {
        let normal = Self {
            sending: false,
            ..*self
        };
        let mut groups = vec![normal.order()];
        if self.send {
            groups.push(
                Self {
                    sending: true,
                    ..*self
                }
                .order(),
            );
        }
        groups
    }
}

/// The key of the label of `action`.
fn right_label(action: ReviewAction) -> &'static str {
    match action {
        ReviewAction::Send => key!("dictation.panel.paste_send"),
        ReviewAction::Paste => key!("dictation.panel.paste"),
        ReviewAction::Copy => key!("dictation.panel.copy"),
        ReviewAction::DontSend => key!("dictation.panel.dont_send"),
        ReviewAction::SendNow => key!("dictation.panel.send_now"),
    }
}

/// Unix milliseconds, the service clock's time ([`crate::service::Clock::now_ms`]).
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// The field's text as a review command saves it: never blank, which the service refuses.
fn kept(field: Option<&str>) -> Option<&str> {
    field.filter(|text| !text.trim().is_empty())
}

/// Whether `review` has no app to paste into at all: its dictation started with Toolcrab in
/// front (or in an app not known), so nothing is pasted for it, unlike a paste that failed.
pub fn no_paste_target(review: &Review) -> bool {
    review.app.is_none()
}

/// The key of the line over the review's buttons: why the last paste did not happen, or that a
/// countdown runs; else, with [`no_paste_target`], that the text is kept and Copy takes it; else
/// that the user pastes the copy themselves where the panel cannot paste; `None` otherwise.
pub fn review_line(review: &Review) -> Option<&'static str> {
    match &review.state {
        ReviewState::Failed(why) => Some(match why {
            ReviewFailure::NoAccess => NOT_PASTED_ACCESS,
            ReviewFailure::AppGone(_) => NOT_PASTED_GONE,
            ReviewFailure::NotInFront => NOT_PASTED_APP,
            ReviewFailure::Elevated => NOT_PASTED_ELEVATED,
            ReviewFailure::Failed(_) => PASTE_FAILED,
        }),
        ReviewState::Sending { .. } => Some(SENDING_IN),
        _ if no_paste_target(review) => Some(SAVED_IN_LIST),
        _ if !review.can_paste => Some(PASTE_YOURSELF),
        _ => None,
    }
}

/// The text of the line over the review's buttons ([`review_line`]) at `now_ms`: the countdown
/// with its seconds left.
pub fn review_line_text(review: &Review, now_ms: u64) -> Option<String> {
    match countdown(review, now_ms) {
        Some(0) => Some(t!(SENDING_NOW)),
        Some(seconds) => Some(t!(SENDING_IN, seconds = seconds)),
        None => review_line(review).map(|key| t!(key)),
    }
}

/// The arguments of a review command for `id`, with the field's `text` unless it is blank (the
/// dictation keeps its own then).
pub fn review_args(id: &str, text: Option<&str>, send: Option<bool>) -> serde_json::Value {
    let mut args = json!({ "id": id });
    if let Some(text) = kept(text) {
        args["text"] = text.into();
    }
    if let Some(send) = send {
        args["send"] = send.into();
    }
    args
}

/// The arguments of the `review_close` that `front` in front asks for ([`review::lost`]), with
/// the field's `text` so an edit is kept; `None` while the review is not lost, while it is
/// `hidden` by another claim on the panel place or aside (the user never saw it go), and during a
/// continuation, which refuses a close (Stop and Cancel end it).
pub fn close_on_switch(
    review: &Review,
    front: Option<&AppId>,
    toolcrab_active: bool,
    hidden: bool,
    text: Option<&str>,
) -> Option<serde_json::Value> {
    (!hidden
        && review.state != ReviewState::Continuing
        && review::lost(review.app.as_ref(), front, toolcrab_active))
    .then(|| review_args(&review.id, text, None))
}

/// The close of a review that a switch of apps asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Closing {
    /// Taken: no switch asks again for this review.
    Asked(String),
    /// Refused (an edit that could not be saved) while `front` was in front.
    Failed { id: String, front: AppId },
}

/// What still holds of `closing` for review `id` with `front` in front: a failed close only
/// while that app stays in front, so the next switch asks once more and an app that just stays
/// there does not ask on every read; `None` lets a switch ask.
pub fn closing_holds(closing: Option<Closing>, id: &str, front: Option<&AppId>) -> Option<Closing> {
    closing.filter(|closing| match closing {
        Closing::Asked(asked) => asked == id,
        Closing::Failed {
            id: failed,
            front: then,
        } => failed == id && front == Some(then),
    })
}

/// The [`tail`] of `text` and `preview` joined by a space, and the byte index in it where the
/// preview's part starts (its length when none of the preview is in it).
pub fn joined(text: &str, preview: &str, max: usize) -> (String, usize) {
    let (text, preview) = (text.trim(), preview.trim());
    let space = if text.is_empty() || preview.is_empty() {
        ""
    } else {
        " "
    };
    let joined = format!("{text}{space}{preview}");
    let end = tail(&joined, max);
    let cut = joined.len() - end.len();
    let muted = (text.len() + space.len())
        .saturating_sub(cut)
        .min(end.len());
    (end.to_owned(), muted)
}

/// The end of `text` in at most `max` characters, trimmed; a word cut by the limit is dropped
/// unless the end holds no space to start at (a script without spaces, one long word).
pub fn tail(text: &str, max: usize) -> &str {
    let text = text.trim();
    if max == 0 {
        return "";
    }
    let start = match text.char_indices().rev().nth(max - 1) {
        Some((start, _)) if start > 0 => start,
        _ => return text,
    };
    let (before, end) = text.split_at(start);
    if before.ends_with(char::is_whitespace) || end.starts_with(char::is_whitespace) {
        return end.trim_start();
    }
    match end.find(char::is_whitespace) {
        Some(space) => end[space..].trim_start(),
        None => end,
    }
}

/// What the panel shows above its control row, top first: the room of the open menu of the
/// automatic actions (clear, outside the panel's box), the language suggestion, the draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Above {
    pub menu: bool,
    pub hint: bool,
    pub draft: bool,
}

impl Above {
    pub const NOTHING: Self = Self {
        menu: false,
        hint: false,
        draft: false,
    };
    pub const DRAFT: Self = Self {
        draft: true,
        ..Self::NOTHING
    };
    pub const HINT: Self = Self {
        hint: true,
        ..Self::NOTHING
    };
    /// Everything that stays: the menu, open only for a moment, is left out.
    pub const ALL: Self = Self {
        hint: true,
        ..Self::DRAFT
    };
    pub const EVERY: [Self; 4] = [Self::NOTHING, Self::DRAFT, Self::HINT, Self::ALL];
}

/// The window's size in points with `above` over the control row; one width, so the row never
/// moves sideways.
pub fn panel_size(above: Above) -> (f64, f64) {
    let draft = if above.draft {
        TEXT_GAP + LINE_HEIGHT * TEXT_LINES as f64
    } else {
        0.0
    };
    let hint = if above.hint { HINT_HEIGHT } else { 0.0 };
    let menu = if above.menu { AUTO_MENU_ROOM } else { 0.0 };
    (SIZE.0, SIZE.1 + draft + hint + menu)
}

/// How far above the button of the automatic actions in the control row its menu opens, in
/// points, so that it stands in the clear room over a panel box `box_height` tall
/// ([`panel_size`] without the menu): the draft and the row stay in view.
pub fn auto_menu_offset(box_height: f64) -> f64 {
    let button_top = (SIZE.1 + SMALL_BUTTON) / 2.0;
    box_height - button_top + AUTO_MENU_GAP
}

/// What the panel's window is sized for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Recording(Above),
    /// `tall` shows [`REVIEW_TALL_LINES`] of text, else [`REVIEW_LINES`]; `over` is the height of
    /// the lines over the buttons ([`lines_over`]); `over` and `width` in whole points.
    Review {
        tall: bool,
        over: u32,
        width: u32,
    },
}

impl Default for Shape {
    fn default() -> Self {
        Self::Recording(Above::NOTHING)
    }
}

impl From<Above> for Shape {
    fn from(above: Above) -> Self {
        Self::Recording(above)
    }
}

/// The window's size in points for `shape`.
pub fn shape_size(shape: Shape) -> (f64, f64) {
    match shape {
        Shape::Recording(above) => panel_size(above),
        Shape::Review { tall, over, width } => {
            let text = if tall {
                REVIEW_TALL_LINES
            } else {
                REVIEW_LINES
            };
            let field = FIELD_PADDING + LINE_HEIGHT * text as f64;
            (
                f64::from(width),
                REVIEW_TOP + field + f64::from(over) + SIZE.1,
            )
        }
    }
}

/// The height of the lines over the buttons of `reviewed` in a panel `width` points wide, in
/// points: [`review_line`] and [`panel_actions::action_line`], a failure sentence with all its
/// wrapped lines.
///
/// Decision record: `docs/adr/0096-section-and-row-layout.md`.
fn lines_over(reviewed: &Reviewed, width: u32, cx: &App) -> u32 {
    let failure = |text: &str| {
        let sentence = failure_height(text, width as f32 - LINE_OVER_INSET, cx);
        (sentence + 2.0 * FAILURE_PADDING).ceil() as u32
    };
    let action = panel_actions::action_line(&reviewed.actions).map(|line| match line {
        Line::GetModel => LINE_OVER_HEIGHT,
        Line::Failed(error) => {
            let text = action_failure_text(&toolcrab_ui::i18n::locale(), &error);
            failure(&text.unwrap_or_default())
        }
    });
    let review = review_line(&reviewed.review).map(|key| match reviewed.review.state {
        ReviewState::Failed(_) => failure(&t!(key)),
        _ => LINE_OVER_HEIGHT,
    });
    action.unwrap_or(0) + review.unwrap_or(0)
}

/// Whether the panel is up in `phase` for a dictation started in `origin`, with `front` the app
/// in front and Toolcrab itself active or not: hidden only while a third app is in front, one
/// the text does not go to. Toolcrab in front never hides it (a dictation started from its
/// window, or the user clicked into the panel); an unknown origin or front app hides nothing.
/// A review stays up until it ends ([`close_on_switch`] ends it when another app comes forward).
pub fn panel_visible(
    phase: Phase,
    origin: Option<&AppId>,
    front: Option<&AppId>,
    toolcrab_active: bool,
) -> bool {
    match phase {
        Phase::Idle => false,
        Phase::Review { .. } => true,
        Phase::Recording | Phase::Transcribing | Phase::Note { .. } => {
            toolcrab_active || origin.is_none() || front.is_none() || front == origin
        }
    }
}

/// Whether the panel is shown in `phase` where overlay windows are `usable` and the session
/// knows `has_display`.
pub fn shown(phase: Phase, usable: bool, has_display: bool) -> bool {
    usable && has_display && phase != Phase::Idle
}

/// The action that closes the focused popup menu (its Escape).
///
/// Decision record: `docs/adr/0083-gpui-component-workarounds.md`.
const MENU_CANCEL: &str = "ui::Cancel";

/// What a press of Escape does to the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EscapeDoes {
    Nothing,
    /// Closes the popup menu open in the panel; the panel stays.
    CloseMenu,
    /// Answers the Cancel button's question with "keep recording".
    KeepRecording,
    /// Stops the recording and closes the panel, keeping the words ([`STOP`] with `quiet`).
    StopQuietly,
    /// Stops the countdown of a paste-and-send: nothing is sent.
    Hold,
    /// Cancels the text action at work.
    CancelAction,
    /// As the review's ✕.
    Close,
    /// As the ✕ of the note after a quiet stop.
    CloseNote,
}

/// What Escape does in `phase` with `reviewed` in review, while a popup menu of the panel is
/// open (`menu_open`) and while the Cancel button's question is up (`confirming`).
pub fn escape_does(
    phase: Phase,
    reviewed: Option<&Reviewed>,
    menu_open: bool,
    confirming: bool,
) -> EscapeDoes {
    if menu_open {
        return EscapeDoes::CloseMenu;
    }
    match phase {
        Phase::Idle | Phase::Transcribing => EscapeDoes::Nothing,
        Phase::Recording if confirming => EscapeDoes::KeepRecording,
        Phase::Recording => EscapeDoes::StopQuietly,
        Phase::Note { .. } => EscapeDoes::CloseNote,
        Phase::Review { .. } => match reviewed {
            Some(r) if matches!(r.review.state, ReviewState::Sending { .. }) => EscapeDoes::Hold,
            Some(r) if r.actions.running.as_ref().is_some_and(|r| !r.cancelling) => {
                EscapeDoes::CancelAction
            }
            _ => EscapeDoes::Close,
        },
    }
}

/// Whether the panel takes Escape from every app ([`toolcrab_platform::grab_escape`]): only while
/// its window is up (`window_open`) in a phase where Escape does something to it. Never for the
/// note after a quiet stop, which leaves the key to the app in front and closes by itself.
pub fn takes_escape(phase: Phase, window_open: bool) -> bool {
    window_open && matches!(phase, Phase::Recording | Phase::Review { .. })
}

/// `elapsed` as `m:ss`, or `h:mm:ss` from an hour on; rounded down.
pub fn elapsed_text(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// The height of each bar of the meter, lowest frequency first, each `0.0..=1.0`.
#[derive(Debug, Clone, Default)]
pub struct Levels([f32; BARS]);

impl Levels {
    /// Moves each bar to its band of `bands`, in dB: on a scale from [`FLOOR_DB`] (empty) to
    /// [`TOP_DB`] (full) with the high bands raised by [`TILT_DB_PER_BAR`] each, rising at once and
    /// falling to [`FALL`] times the bar before; a missing or NaN band is silence, like
    /// `NEG_INFINITY`.
    pub fn push(&mut self, bands: Option<[f32; BARS]>) {
        let bands = bands.unwrap_or([f32::NEG_INFINITY; BARS]);
        for (i, (bar, db)) in self.0.iter_mut().zip(bands).enumerate() {
            let db = db + TILT_DB_PER_BAR * i as f32;
            let scaled = if db.is_nan() {
                0.0
            } else {
                ((db - FLOOR_DB) / (TOP_DB - FLOOR_DB)).clamp(0.0, 1.0)
            };
            *bar = scaled.max(*bar * FALL);
        }
    }

    pub fn clear(&mut self) {
        self.0 = [0.0; BARS];
    }

    pub fn shown(&self) -> impl Iterator<Item = f32> + '_ {
        self.0.iter().copied()
    }
}

/// The level meter: a thin bar per frequency band of `levels`, growing up from a common
/// baseline; in the theme's `warning` while `paused`.
pub(super) fn level_meter(levels: &Levels, paused: bool, cx: &App) -> gpui::Div {
    let color = if paused {
        cx.theme().warning
    } else {
        cx.theme().foreground
    };
    h_flex()
        .flex_none()
        .h(px(20.0))
        .gap(px(1.0))
        .items_end()
        .children(levels.shown().map(|value| {
            div()
                .w(px(2.0))
                .h(px(2.0 + value * 18.0))
                .rounded(px(1.0))
                .bg(color)
        }))
}

/// The panel while a dictation is busy; its window only while it is up.
#[derive(Default)]
struct Panel {
    window: PanelWindow<Shape>,
    /// Outlives a hidden window, so the question before a discard survives a switch of apps.
    view: Option<Entity<PanelView>>,
    origin: Option<AppId>,
    /// The app in front, last read.
    front: Option<AppId>,
    /// Reads the app in front.
    watch: Option<Task<()>>,
    /// The review field shows [`REVIEW_TALL_LINES`]; until the panel closes.
    tall: bool,
    /// The close a switch of apps asked for, so it is asked once per switch ([`closing_holds`]).
    closing: Option<Closing>,
    /// The caret anchor, read once as the panel's dictation starts; `None` places it at the
    /// bottom centre.
    caret: Option<Anchor>,
    /// Reads the caret; the window waits for it.
    caret_read: Option<Task<()>>,
    /// The review's width its row was last measured for; kept for the next dictation.
    review_width: Option<u32>,
    /// The menu of the automatic actions is open; the recording window makes room for it.
    auto_open: bool,
    /// Escape taken from every app while [`takes_escape`] ([`install`]); none before.
    escape: Option<EscapeHold>,
    shared: Option<Arc<Shared>>,
    /// Whether the window was last said to be on screen ([`Shared::review_on_screen`]).
    on_screen: Option<bool>,
    /// Stepped aside for the Settings window ([`step_aside`]).
    aside: Option<Aside>,
    /// The tooltips of the window's buttons, each in a window of its own ([`PopupTips::tipped`]).
    tips: PopupTips,
}

impl Global for Panel {}

/// Opens and closes the panel with `model`'s phase for the rest of the app's life. Call once.
pub fn install(model: Entity<DictationModel>, shared: Arc<Shared>, cx: &mut App) {
    let escape = EscapeHold::new(
        toolcrab_platform::grab_escape,
        "Escape does not reach the dictation panel",
        escape,
        cx,
    );
    cx.set_global(Panel {
        escape: Some(escape),
        shared: Some(shared.clone()),
        ..Panel::default()
    });
    let turned = model.clone();
    toolcrab_ui::panel::on_turn(
        Occupant::Dictation,
        move |cx| {
            let front = cx.global::<Panel>().front.clone();
            close_if_lost(&turned, front.as_ref(), cx);
            place(&turned, cx);
        },
        cx,
    );
    sync(&model, &shared, cx);
    cx.observe(&model, move |model, cx| sync(&model, &shared, cx))
        .detach();
}

/// How firmly the panel claims the one panel place in `phase`: a review gives it to the
/// player and gets it back, a dictation at work takes it.
pub fn firmness(phase: Phase) -> Firmness {
    match phase {
        Phase::Review { .. } => Firmness::Yields,
        _ => Firmness::Takes,
    }
}

/// The panel's claim on the one panel place: only while its window would show ([`panel_visible`]
/// with `origin`, `front` and Toolcrab `active`), as firm as [`firmness`] says.
pub fn claim(
    phase: Phase,
    origin: Option<&AppId>,
    front: Option<&AppId>,
    active: bool,
) -> Option<Firmness> {
    panel_visible(phase, origin, front, active).then(|| firmness(phase))
}

/// [`claim`], none while the panel is `aside`: its window is hidden then in every phase.
pub fn claim_now(
    phase: Phase,
    origin: Option<&AppId>,
    front: Option<&AppId>,
    active: bool,
    aside: bool,
) -> Option<Firmness> {
    claim(phase, origin, front, active).filter(|_| !aside)
}

/// Steps the panel aside for the Settings window while a session runs: its window hides in every
/// phase and the session goes on, until [`aside_after`] ends it or the dictation hotkey on a review
/// brings it back.
///
/// Decision record: `docs/adr/0084-gpui-window-updates.md`.
pub(super) fn step_aside(cx: &mut App) {
    if !cx
        .try_global::<Panel>()
        .is_some_and(|panel| panel.watch.is_some())
    {
        return;
    }
    let panel = cx.global_mut::<Panel>();
    panel.aside = Some(Aside {
        at_ms: now_ms(),
        main_seen: false,
    });
    if let Some(view) = panel.view.clone() {
        cx.defer(move |cx| {
            let model = view.read(cx).model.clone();
            place(&model, cx);
        });
    }
}

/// Claims the panel place as `claimed` and says the service whether the window is on screen
/// now; whether it is.
fn claim_and_tell(claimed: Option<Firmness>, cx: &mut App) -> bool {
    toolcrab_ui::panel::claim(Occupant::Dictation, claimed, cx);
    let visible = claimed.is_some() && toolcrab_ui::panel::holds(Occupant::Dictation, cx);
    tell_on_screen(visible, cx);
    visible
}

/// Says the service whether the window is on screen, once per change.
fn tell_on_screen(on: bool, cx: &mut App) {
    let panel = cx.global_mut::<Panel>();
    if panel.on_screen == Some(on) {
        return;
    }
    panel.on_screen = Some(on);
    if let Some(shared) = &panel.shared {
        shared.review_on_screen(on);
    }
}

/// Whether closing the panel dismisses the language suggestion: only one its view drew
/// (`view_shown_hint`: `None` without a view), and only while one is raised (`hint`).
fn dismisses_hint(view_shown_hint: Option<bool>, hint: bool) -> bool {
    view_shown_hint == Some(true) && hint
}

fn sync(model: &Entity<DictationModel>, shared: &Arc<Shared>, cx: &mut App) {
    let phase = model.read(cx).phase;
    let usable = toolcrab_platform::capabilities().overlay_windows.usable();
    if !shown(phase, usable, true) {
        toolcrab_ui::panel::claim(Occupant::Dictation, None, cx);
        let mut panel = std::mem::take(cx.global_mut::<Panel>());
        let drawn = panel.view.as_ref().map(|view| view.read(cx).hint_shown);
        if dismisses_hint(drawn, language_hint(cx).is_some()) {
            host::dispatch(super::logic::dismiss_hint(), cx);
        }
        let kept = cx.global_mut::<Panel>();
        kept.review_width = panel.review_width;
        kept.escape = panel.escape.take().map(|mut escape| {
            escape.set(false);
            escape
        });
        (kept.shared, kept.on_screen) = (panel.shared, panel.on_screen);
        kept.tips = panel.tips.clone();
        panel.tips.set_body(None, cx);
        panel.window.close(cx);
        cx.global_mut::<Panel>().window = panel.window;
        tell_on_screen(false, cx);
        return;
    }
    if cx.global::<Panel>().view.is_none() {
        let origin = shared.read_snapshot(origin).flatten();
        let view = cx.new(|cx| PanelView::new(model.clone(), shared.clone(), cx));
        let followed = model.clone();
        let watch = toolcrab_ui::panel::watch_front(cx, move |front, cx| {
            let aside = cx
                .global::<Panel>()
                .aside
                .and_then(|aside| aside_after(aside, host::main_window_active(cx), now_ms()));
            let panel = cx.global_mut::<Panel>();
            (panel.front, panel.aside) = (front.clone(), aside);
            close_if_lost(&followed, front.as_ref(), cx);
            place(&followed, cx);
        });
        let place_by = dictation_settings(cx).panel_place();
        let offered = toolcrab_platform::capabilities().caret_position.usable();
        let caret_read = reads_caret(place_by, offered, toolcrab_platform::this_app_is_active())
            .then(|| {
                let followed = model.clone();
                toolcrab_ui::panel::read_caret(caret_height(), cx, move |anchor, cx| {
                    let panel = cx.global_mut::<Panel>();
                    (panel.caret, panel.caret_read) = (anchor, None);
                    place(&followed, cx);
                })
            });
        let panel = cx.global_mut::<Panel>();
        panel.front = origin.clone();
        (panel.view, panel.origin, panel.watch) = (Some(view), origin, Some(watch));
        panel.caret_read = caret_read;
    }
    place(model, cx);
}

/// Closes the review, keeping the field's text, once another app came to the front while
/// the review holds the panel place.
fn close_if_lost(model: &Entity<DictationModel>, front: Option<&AppId>, cx: &mut App) {
    let Some(reviewed) = model.read(cx).review.clone() else {
        return;
    };
    let id = &reviewed.review.id;
    let panel = cx.global_mut::<Panel>();
    panel.closing = closing_holds(panel.closing.take(), id, front);
    if panel.closing.is_some() {
        return;
    }
    let panel = cx.global::<Panel>();
    let text = panel
        .view
        .as_ref()
        .and_then(|view| view.read(cx).text(id, cx));
    let active = toolcrab_platform::this_app_is_active();
    let hidden = !may_show(
        toolcrab_ui::panel::holds(Occupant::Dictation, cx),
        panel.aside.is_some(),
    );
    if close_on_switch(&reviewed.review, front, active, hidden, text.as_deref()).is_some() {
        cx.global_mut::<Panel>().closing = Some(Closing::Asked(id.clone()));
        let acting = reviewed.actions.acting();
        let mut closed = true;
        for command in panel_actions::close_commands(id, text.as_deref(), acting) {
            closed = host::dispatch(command, cx);
        }
        if let (false, Some(front)) = (closed, front) {
            cx.global_mut::<Panel>().closing = Some(Closing::Failed {
                id: id.clone(),
                front: front.clone(),
            });
        }
    }
}

/// What the window is sized for in `phase`: in review by `tall`, the lines over its buttons
/// for `reviewed` and the `width` its row was measured for ([`REVIEW_WIDTH`] before that), else
/// by `above`.
pub fn shape(
    phase: Phase,
    reviewed: Option<&Reviewed>,
    tall: bool,
    above: Above,
    width: Option<u32>,
    cx: &App,
) -> Shape {
    match phase {
        Phase::Review { .. } => {
            let width = width.unwrap_or(REVIEW_WIDTH as u32);
            Shape::Review {
                tall,
                width,
                over: reviewed.map_or(0, |r| lines_over(r, width, cx)),
            }
        }
        _ => Shape::Recording(above),
    }
}

/// Opens, hides or resizes the panel's window as [`panel_visible`], the suggestion, the draft and
/// the review say now, and takes or gives back Escape with it.
fn place(model: &Entity<DictationModel>, cx: &mut App) {
    place_window(model, cx);
    follow_escape(model.read(cx).phase, cx);
}

/// Takes Escape from every app while [`takes_escape`] says so in `phase`, where the platform
/// can ([`toolcrab_platform::escape_grab_offered`]); gives it back the moment it does not.
fn follow_escape(phase: Phase, cx: &mut App) {
    let panel = cx.global::<Panel>();
    let wanted = toolcrab_platform::escape_grab_offered()
        && takes_escape(phase, panel.window.handle().is_some());
    if let Some(escape) = &mut cx.global_mut::<Panel>().escape {
        escape.set(wanted);
    }
}

/// A press of the taken Escape: to the panel, as [`escape_does`] says.
fn escape(cx: &mut App) {
    let panel = cx.global::<Panel>();
    let (Some(window), Some(view)) = (panel.window.handle(), panel.view.clone()) else {
        return;
    };
    let _ = window.update(cx, |_, window, cx| {
        view.update(cx, |view, cx| view.escape(window, cx));
    });
}

fn place_window(model: &Entity<DictationModel>, cx: &mut App) {
    let phase = model.read(cx).phase;
    let above = Above {
        menu: cx.global::<Panel>().auto_open && phase == Phase::Recording,
        hint: language_hint(cx).is_some(),
        draft: model.read(cx).draft.is_some(),
    };
    let reviewed = model.read(cx).review.as_ref();
    let panel = cx.global::<Panel>();
    let sized = shape(phase, reviewed, panel.tall, above, panel.review_width, cx);
    let claimed = claim_now(
        phase,
        panel.origin.as_ref(),
        panel.front.as_ref(),
        toolcrab_platform::this_app_is_active(),
        panel.aside.is_some(),
    );
    let visible = claim_and_tell(claimed, cx);
    let panel = cx.global::<Panel>();
    if let Some(window) = panel
        .window
        .handle()
        .filter(|_| claimed.is_some() && !visible)
    {
        let _ = window.update(cx, |_, window, _| {
            if window.is_window_active() {
                give_keys_back(window);
            }
        });
    }
    let panel = cx.global::<Panel>();
    let wanted = Wanted {
        visible,
        shape: sized,
        size: shape_size(sized),
        caret: panel.caret,
        caret_pending: panel.caret_read.is_some(),
    };
    let view = panel.view.clone().map(Into::into);
    toolcrab_ui::panel::place(window, wanted, view, "dictation panel", cx);
    let panel = cx.global::<Panel>();
    let body = panel.window.frame().map(|frame| (frame, CaretSide::Above));
    panel.tips.clone().set_body(body, cx);
}

fn window(cx: &mut App) -> &mut PanelWindow<Shape> {
    &mut cx.global_mut::<Panel>().window
}

/// The feature's hotkey as the settings page shows it; `None` without one.
pub(super) fn hotkey(cx: &App) -> Option<String> {
    if toolcrab_ui::i18n::words().desktop_assigns_hotkeys {
        return hotkeys::assigned(hotkeys::status(cx), ID).key;
    }
    hotkeys::shown_text(&dictation_settings(cx).hotkey)
}

/// What an icon adds to a small button's label: the icon and the gap after it, in points.
const ICON_GAP: f64 = 20.0;

/// What the review's answer text is narrower than the window, in points: the field's margins
/// (12 a side), its border (1 a side) and the text's padding (8 a side).
const ANSWER_INSET: f32 = 42.0;

/// Whether an answer of `lines` lines is pinned to its newest words in a field showing `room`
/// lines; one that fits is drawn from the top.
pub fn answer_pinned(lines: usize, room: usize) -> bool {
    lines > room
}

/// The lines `text` takes in the panel's font wrapped at `width` points.
fn wrapped_lines(text: &str, width: f32, window: &Window) -> usize {
    let size = gpui::rems(0.875).to_pixels(window.rem_size());
    toolcrab_ui::wrapped_lines(text, size, width, window)
}

fn dispatch(name: &'static str, cx: &mut App) {
    host::dispatch(Command::new(name, json!({})), cx);
}

/// Stores `code` as the language Translate targets, unless `translate` has it as its target.
pub(super) fn translate_to(translate: &Translate, code: &str, cx: &mut App) {
    if !panel_actions::stores_target(translate, code) {
        return;
    }
    host::store("dictation.translate_to", json!(code), cx);
}

struct PanelView {
    model: Entity<DictationModel>,
    shared: Arc<Shared>,
    /// Redraws every so often ([`tick_every`]), with that interval.
    tick: Option<(Duration, Task<()>)>,
    /// The phase last followed, to drop `confirming` when it changes.
    phase: Phase,
    levels: Levels,
    /// Cancel was clicked on a long recording: the panel asks before discarding it.
    confirming: bool,
    /// The review field, once its text has come.
    field: Option<Field>,
    /// The window can take the keyboard (false once [`toolcrab_platform::focus_overlay`] said it
    /// cannot).
    takes_keys: bool,
    /// The continuation asked for, to put the cursor after its words once they are in.
    continued: Option<Continued>,
    /// The recording in `phase` continues a review.
    continuing: bool,
    /// When ([`now_ms`]) the panel last came back from a continuation's recording ([`guards`]).
    returned_at_ms: Option<u64>,
    /// The last render outside review drew the language suggestion (review does not draw it,
    /// so the value from before review is kept).
    hint_shown: bool,
    _model: Subscription,
}

/// A continuation the panel asked for, of review `id` from the field's `text` at byte `at`.
struct Continued {
    id: String,
    text: String,
    at: usize,
    /// The review was seen [`ReviewState::Continuing`]: a [`ReviewState::Open`] one after that has
    /// the words in.
    began: bool,
}

/// The review field, filled for review `id` ([`fills`]) at `stamp` ([`panel_actions::refills`]).
struct Field {
    id: String,
    stamp: Stamp,
    /// The dictation's text the field last held: filled with it, or typed and then saved.
    agreed: String,
    state: Entity<TextareaState>,
    /// Its cursor is where the user or a continuation put it; a fill puts it at the start.
    placed: bool,
    _changes: Subscription,
}

impl PanelView {
    fn new(model: Entity<DictationModel>, shared: Arc<Shared>, cx: &mut Context<Self>) -> Self {
        let observed = cx.observe(&model, |view, _, cx| {
            view.follow(cx);
            cx.notify();
        });
        let phase = model.read(cx).phase;
        let mut view = Self {
            model,
            shared,
            tick: None,
            levels: Levels::default(),
            phase,
            confirming: false,
            field: None,
            takes_keys: true,
            continued: None,
            continuing: false,
            returned_at_ms: None,
            hint_shown: false,
            _model: observed,
        };
        view.follow(cx);
        view
    }

    /// Decision record: `docs/adr/0084-gpui-window-updates.md`.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let phase = self.model.read(cx).phase;
        if let Some(continued) = &mut self.continued {
            continued.began |= self.model.read(cx).review.as_ref().is_some_and(|r| {
                r.review.id == continued.id && r.review.state == ReviewState::Continuing
            });
        }
        let continuing = self
            .model
            .read(cx)
            .review
            .as_ref()
            .is_some_and(|r| r.review.state == ReviewState::Continuing);
        if phase != self.phase {
            let continued = std::mem::take(&mut self.continuing);
            if continued && matches!(phase, Phase::Review { .. }) {
                self.returned_at_ms = Some(now_ms());
            }
            if phase == Phase::Recording {
                self.levels.clear();
            }
            self.phase = phase;
            self.confirming = false;
            cx.global_mut::<Panel>().auto_open = false;
            cx.global::<Panel>().tips.clone().hide(cx);
        }
        self.continuing |= phase == Phase::Recording && continuing;
        let every = tick_every(phase, self.model.read(cx).review.as_ref());
        if self.tick.as_ref().map(|(at, _)| *at) == every {
            return;
        }
        self.tick = every.map(|every| {
            let task = cx.spawn(async move |view, cx| {
                loop {
                    cx.background_executor().timer(every).await;
                    let ticked = view.update(cx, |view, cx| {
                        if view.phase == Phase::Recording {
                            view.levels.push(view.shared.bands());
                        }
                        cx.notify();
                    });
                    if ticked.is_err() {
                        return;
                    }
                }
            });
            (every, task)
        });
    }

    /// The control row of a recording in a panel box `box_height` tall.
    ///
    /// Decision record: `docs/adr/0080-dictation-panel-layout.md`.
    fn recording(&self, box_height: f64, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        let paused = self.model.read(cx).paused;
        let meter = level_meter(&self.levels, paused, cx);
        let time = div()
            .w(px(52.0))
            .font_features(FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
            .child(elapsed_text(self.shared.elapsed().unwrap_or_default()));
        let (mark, mark_color) = if paused {
            (Lucide::Pause, cx.theme().warning)
        } else {
            (Lucide::MicAudioLines, cx.theme().danger)
        };
        let row = h_flex()
            .flex_1()
            .min_w_0()
            .gap_2()
            .items_center()
            .child(Icon::from(mark).small().text_color(mark_color));
        let sends = sends();
        let in_toolcrab = self
            .shared
            .read_snapshot(|s| s.recording_in_toolcrab)
            .unwrap_or(false);
        let continuing = self
            .model
            .read(cx)
            .review
            .as_ref()
            .is_some_and(|r| r.review.state == ReviewState::Continuing);
        let shows = recording_row(
            dictation_settings(cx).after_stop(),
            sends,
            in_toolcrab,
            continuing,
        );
        let (question, cancel_tooltip) = if shows.continuing {
            (
                t!("dictation.panel.continue_delete_question"),
                t!("dictation.panel.continue_cancel_tooltip"),
            )
        } else {
            (
                t!("dictation.panel.delete_question"),
                t!("dictation.panel.cancel_tooltip"),
            )
        };
        if self.confirming {
            let tips = &cx.global::<Panel>().tips;
            let question = SharedString::from(question);
            let shown = div().truncate().child(question.clone());
            return row
                .child(time)
                .child(h_flex().flex_1().min_w_0().child(tips.tipped_line(
                    DELETE_QUESTION_TIP,
                    Some(question),
                    shown,
                )))
                .child(
                    Button::new("dictation-panel-delete")
                        .danger()
                        .small()
                        .label(t!("dictation.panel.delete"))
                        .debug_selector(|| "dictation-panel-delete".into())
                        .on_first_click(|_, _, cx| dispatch(DISCARD, cx)),
                )
                .child(
                    Button::new("dictation-panel-keep")
                        .ghost()
                        .small()
                        .label(t!("dictation.panel.keep"))
                        .debug_selector(|| "dictation-panel-keep".into())
                        .on_first_click(cx.listener(|view, _, _, cx| {
                            view.confirming = false;
                            cx.notify();
                        })),
                );
        }
        let next = t!(stop_tooltip(shows.ending, sends));
        let stop_tooltip = match hotkey(cx) {
            Some(keys) => format!("{next} ({keys})"),
            None => next,
        };
        let paused_line = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_color(cx.theme().warning)
            .children(
                paused
                    .then(|| self.shared.paused_for())
                    .flatten()
                    .map(paused_text),
            );
        let mut row = row.child(meter).child(time).child(paused_line);
        let tips = cx.global::<Panel>().tips.clone();
        for control in row_controls(&shows) {
            row = match control {
                RowControl::Auto => row.children(self.auto_control(
                    "dictation-panel-auto",
                    gpui::Anchor::BottomRight,
                    Some(box_height),
                    Some(AUTO_MAX_WIDTH),
                    window,
                    cx,
                )),
                RowControl::Choices => {
                    row.children(self.after_stop_control(shows.choices.clone(), sends, cx))
                }
                RowControl::Pause => {
                    let (icon, tooltip, command) = pause_control(paused);
                    let tooltip: SharedString = t!(tooltip).into();
                    let button = Button::new("dictation-panel-pause")
                        .ghost()
                        .small()
                        .icon(icon)
                        .accessibility_label(tooltip.clone())
                        .on_first_click(move |_, _, cx| dispatch(command, cx));
                    row.child(tips.tipped("dictation-panel-pause-tip", Some(tooltip), button))
                }
                RowControl::Stop => {
                    let label = t!("dictation.panel.stop");
                    let button = Button::new("dictation-panel-stop")
                        .primary()
                        .small()
                        .accessibility_label(named(&label, &stop_tooltip))
                        .label(label)
                        .on_first_click(|_, _, cx| dispatch(STOP, cx));
                    let tip = Some(stop_tooltip.clone().into());
                    row.child(tips.tipped("dictation-panel-stop-tip", tip, button))
                }
                RowControl::Cancel => {
                    let label = t!("dictation.panel.cancel");
                    let button = Button::new("dictation-panel-cancel")
                        .ghost()
                        .small()
                        .accessibility_label(named(&label, &cancel_tooltip))
                        .label(label)
                        .on_first_click(cx.listener(|view, _, _, cx| {
                            if asks_before_discard(view.shared.elapsed().unwrap_or_default()) {
                                view.confirming = true;
                                cx.notify();
                            } else {
                                dispatch(DISCARD, cx);
                            }
                        }));
                    let tip = Some(cancel_tooltip.clone().into());
                    row.child(tips.tipped("dictation-panel-cancel-tip", tip, button))
                }
            };
        }
        row
    }

    /// The "After stopping" `choices`, the one in force selected; a click stores it like the
    /// Settings page, so it holds for the recording under way and the next ones. `None` for no
    /// choice.
    fn after_stop_control(
        &self,
        choices: Vec<AfterStop>,
        sends: bool,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        if choices.is_empty() {
            return None;
        }
        let current = after_stop_shown(dictation_settings(cx).after_stop(), sends);
        let tips = cx.global::<Panel>().tips.clone();
        let control = h_flex()
            .flex_none()
            .p(px(1.0))
            .gap(px(1.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(cx.theme().border)
            .children(choices.into_iter().map(|after| {
                let (id, icon, tooltip) = match after {
                    AfterStop::Review => (
                        "dictation-after-review",
                        Lucide::SquarePen,
                        t!("dictation.panel.after_review"),
                    ),
                    AfterStop::Paste => (
                        "dictation-after-paste",
                        Lucide::ClipboardPaste,
                        t!("dictation.panel.after_paste"),
                    ),
                    AfterStop::PasteAndSend => (
                        "dictation-after-send",
                        Lucide::SendHorizontal,
                        t!("dictation.panel.after_send"),
                    ),
                };
                let button = labelled_icon_button(id, icon, tooltip.clone())
                    .selected(after == current)
                    .on_first_click(cx.listener(move |_, _, _, cx| {
                        host::store(AFTER_STOP, json!(after.as_config()), cx);
                        cx.notify();
                    }));
                tips.tipped(format!("{id}-tip"), Some(tooltip.into()), button)
            }));
        Some(control)
    }

    /// The button of the automatic actions (`[dictation] auto_actions`), its menu of check items
    /// opening from its `anchor` corner — over the whole panel box when `above_box` gives that
    /// box's height ([`auto_menu_offset`]) — at most `max_w` points wide; `None` where there is
    /// nothing to switch ([`text_actions::auto_menu`]). It stores the setting as the Settings page
    /// does. No tooltip while the menu is open: it would cover the menu.
    ///
    /// Decision record: `docs/adr/0080-dictation-panel-layout.md`.
    /// Decision record: `docs/adr/0083-gpui-component-workarounds.md`.
    fn auto_control(
        &self,
        id: &'static str,
        anchor: gpui::Anchor,
        above_box: Option<f64>,
        max_w: Option<f64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let rewriter = self.model.read(cx).rewriter;
        let offered = text_actions::offered(cx);
        let chosen = dictation_settings(cx).auto_actions;
        let menu = text_actions::auto_menu(rewriter, &offered, &chosen);
        let locale = toolcrab_ui::i18n::locale();
        let label = text_actions::auto_label(&menu);
        let items: Option<Vec<(String, String, bool)>> = match &menu {
            AutoMenu::Hidden => return None,
            AutoMenu::GetModel => None,
            AutoMenu::Switches(switches) => Some(
                switches
                    .iter()
                    .map(|(a, on)| (a.id.clone(), text_actions::shown_name(&locale, a), *on))
                    .collect(),
            ),
        };
        let model = self.model.clone();
        let panel = cx.global::<Panel>();
        let (open, tips) = (panel.auto_open, panel.tips.clone());
        let shown = text_actions::auto_text(&locale, label);
        let tooltip: SharedString = t!("dictation.panel.auto_tooltip").into();
        let button = Button::new(id)
            .small()
            .ghost()
            .min_w_0()
            .icon(Icon::from(Lucide::WandSparkles))
            .accessibility_label(named(&shown, &tooltip))
            .label(shown)
            .selected(label != AutoLabel::Off)
            .when_some(max_w, |button, max_w| button.max_w(px(max_w as f32)));
        let build = move |menu: PopupMenu, window: &mut Window| {
            let room = match above_box {
                Some(_) => AUTO_MENU_ROOM - AUTO_MENU_GAP,
                None => f64::from(f32::from(window.viewport_size().height)) - SIZE.1,
            };
            let menu = menu.max_h(px(room as f32)).scrollable(true);
            match &items {
                None => {
                    let item = PopupMenuItem::new(t!(GET_MODEL));
                    menu.item(item.on_first_click(|_, _, cx| panel_actions::open_text_settings(cx)))
                }
                Some(items) => {
                    items.iter().fold(menu, |menu, (id, name, on)| {
                        let (id, on) = (id.clone(), *on);
                        let item = PopupMenuItem::new(name.clone()).checked(on);
                        menu.item(item.on_first_click(move |_, _, cx| {
                            text_actions::switch_auto(&id, !on, cx)
                        }))
                    })
                }
            }
        };
        let held = window.use_keyed_state(SharedString::from(format!("{id}-menu")), cx, |_, _| {
            None::<Entity<PopupMenu>>
        });
        let popover = Popover::new(SharedString::from(format!("{id}-popover")))
            .appearance(false)
            .overlay_closable(false)
            .anchor(anchor)
            .trigger_style(gpui::StyleRefinement::default().min_w_0())
            .when_some(above_box, |popover, height| {
                popover.offset(px(auto_menu_offset(height) as f32))
            })
            .trigger_on_first_click(button)
            .on_open_change(move |open, _, cx| {
                cx.global_mut::<Panel>().auto_open = *open;
                let model = model.clone();
                cx.defer(move |cx| place(&model, cx));
            })
            .content(move |_, window, cx| {
                if let Some(menu) = held.read(cx).clone() {
                    return menu;
                }
                let build = build.clone();
                let menu = PopupMenu::build(window, cx, move |menu, window, _| build(menu, window));
                held.update(cx, |held, _| *held = Some(menu.clone()));
                menu.focus_handle(cx).focus(window, cx);
                let popover = cx.entity().downgrade();
                let held = held.downgrade();
                window
                    .subscribe(&menu, cx, move |_, _: &DismissEvent, window, cx| {
                        if let Some(popover) = popover.upgrade() {
                            popover.update(cx, |popover, cx| popover.dismiss(window, cx));
                        }
                        _ = held.update(cx, |held, _| *held = None);
                    })
                    .detach();
                menu
            });
        let holder = format!("{id}-tip");
        let tip = (!open).then_some(tooltip);
        Some(
            tips.tipped(holder, tip, popover)
                .flex_shrink(1.0)
                .min_w_0()
                .into_any_element(),
        )
    }

    /// The field's text for review `id`, an edit from outside included before the field draws it
    /// ([`panel_actions::edited_outside`]); `None` before it is filled.
    fn text(&self, id: &str, cx: &App) -> Option<String> {
        let field = self.field.as_ref().filter(|field| field.id == id)?;
        let value = field.state.read(cx).value();
        let review = self.model.read(cx).review.as_ref();
        let edited = review
            .filter(|r| r.review.id == id)
            .and_then(|r| panel_actions::edited_outside(&field.agreed, &value, r));
        Some(edited.unwrap_or(&value).to_string())
    }

    /// Drops the field of a review that ended and fills the field of the one open ([`fills`]).
    ///
    /// Decision record: `docs/adr/0081-dictation-review-and-continuation.md`.
    fn sync_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reviewed = self.model.read(cx).review.clone();
        let id = reviewed.as_ref().map(|r| r.review.id.as_str());
        if self
            .field
            .as_ref()
            .is_some_and(|f| Some(f.id.as_str()) != id)
        {
            self.field = None;
        }
        let Some(reviewed) = reviewed else {
            return;
        };
        let continued = self.continued.take_if(|c| {
            c.began && reviewed.text.is_some() && reviewed.review.state != ReviewState::Continuing
        });
        let stamp = reviewed.actions.stamp();
        if let Some(field) = &mut self.field
            && let Some(text) = &reviewed.text
            && field.state.read(cx).value().trim() == text
        {
            field.agreed.clone_from(text);
        }
        if let Some(field) = self.field.as_mut().filter(|f| {
            let value = f.state.read(cx).value();
            panel_actions::refills(f.stamp, &reviewed)
                || panel_actions::edited_outside(&f.agreed, &value, &reviewed).is_some()
        }) {
            field.stamp = stamp;
            let text = reviewed.text.unwrap_or_default();
            field.agreed.clone_from(&text);
            let cursor = continued
                .filter(|c| c.id == reviewed.review.id)
                .map(|c| caret_after(&c.text, c.at, &text));
            field.placed = cursor.is_some();
            field.state.update(cx, |input, cx| {
                input.set_value(text, window, cx);
                if let Some(cursor) = cursor {
                    input.set_selected_range(cursor..cursor, cx);
                    if window.is_window_active() {
                        input.focus(window, cx);
                    }
                }
            });
            return;
        }
        if !fills(self.field.as_ref().map(|f| f.id.as_str()), &reviewed) {
            return;
        }
        let text = reviewed.text.unwrap_or_default();
        let state = cx.new(|cx| TextareaState::new(window, cx));
        state.update(cx, |input, cx| input.set_value(text.clone(), window, cx));
        let changes = cx.subscribe(&state, |view, state, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let field = state.read(cx).value().to_string();
                if let Some(reviewed) = view.model.read(cx).review.as_ref()
                    && holds_on_edit(reviewed, &field)
                    && let Some(hold) = hold_command(&reviewed.review)
                {
                    host::dispatch(hold, cx);
                }
                cx.notify();
            }
        });
        self.field = Some(Field {
            id: reviewed.review.id,
            stamp,
            agreed: text,
            state,
            placed: false,
            _changes: changes,
        });
    }

    /// Stops the countdown of the review open, if it has one.
    fn hold(&self, cx: &mut Context<Self>) {
        let hold = self
            .model
            .read(cx)
            .review
            .as_ref()
            .and_then(|r| hold_command(&r.review));
        if let Some(hold) = hold {
            host::dispatch(hold, cx);
        }
    }

    /// A click into the field: the countdown stops and the window takes the keyboard, never
    /// before.
    fn take_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.hold(cx);
        if let Some(field) = &mut self.field {
            field.placed = true;
        }
        if !self.takes_keys {
            return;
        }
        if !window.is_window_active() {
            match toolcrab_platform::focus_overlay(window) {
                Err(error) if toolcrab_platform::is_unsupported(&error) => {
                    self.takes_keys = false;
                    cx.notify();
                    return;
                }
                Err(error) => log::error!("{error:#}"),
                Ok(()) => {}
            }
        }
        if let Some(field) = &self.field {
            field.state.update(cx, |input, cx| input.focus(window, cx));
        }
    }

    /// Sends review command `name` with the field's text, after giving the keyboard back so a paste
    /// reaches the app; does nothing while [`guards`] says so.
    fn clicked(
        &mut self,
        name: &'static str,
        send: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !guards(now_ms(), self.returned_at_ms) {
            self.review_command(name, send, window, cx);
        }
    }

    fn review_command(
        &mut self,
        name: &'static str,
        send: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let review = self.model.read(cx).review.as_ref();
        let Some((id, acting)) = review.map(|r| (r.review.id.clone(), r.actions.acting())) else {
            return;
        };
        let text = self.text(&id, cx);
        give_keys_back(window);
        if name == REVIEW_CLOSE {
            for command in panel_actions::close_commands(&id, text.as_deref(), acting) {
                host::dispatch(command, cx);
            }
            return;
        }
        let args = review_args(&id, text.as_deref(), send);
        host::dispatch(Command::new(name, args), cx);
    }

    /// Records more words into the review open, to go in at the field's cursor.
    fn continue_recording(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self
            .model
            .read(cx)
            .review
            .as_ref()
            .map(|r| r.review.id.clone())
        else {
            return;
        };
        let field = self.field.as_ref().filter(|f| f.id == id).map(|f| {
            let input = f.state.read(cx);
            let text = input.value().to_string();
            let at = continue_at(&text, input.cursor(), f.placed);
            (text, at)
        });
        let command = continue_command(&id, field.as_ref().map(|(t, at)| (t.as_str(), *at)));
        self.continued = field.map(|(text, at)| Continued {
            id,
            text,
            at,
            began: false,
        });
        host::dispatch(command, cx);
    }

    /// Escape pressed, in the field or anywhere while the panel takes it ([`escape_does`]).
    ///
    /// Decision record: `docs/adr/0083-gpui-component-workarounds.md`.
    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cancel = cx.build_action(MENU_CANCEL, None).ok();
        let menu_open = cancel
            .as_ref()
            .is_some_and(|cancel| window.is_action_available(cancel.as_ref(), cx));
        let model = self.model.read(cx);
        match escape_does(
            model.phase,
            model.review.as_ref(),
            menu_open,
            self.confirming,
        ) {
            EscapeDoes::Nothing => {}
            EscapeDoes::CloseMenu => {
                if let Some(cancel) = cancel {
                    window.dispatch_action(cancel, cx);
                }
            }
            EscapeDoes::KeepRecording => {
                self.confirming = false;
                cx.notify();
            }
            EscapeDoes::StopQuietly => {
                host::dispatch(Command::new(STOP, json!({ "quiet": true })), cx);
            }
            EscapeDoes::Hold => self.hold(cx),
            EscapeDoes::CancelAction => {
                host::dispatch(cancel_command(), cx);
            }
            EscapeDoes::Close => self.review_command(REVIEW_CLOSE, None, window, cx),
            EscapeDoes::CloseNote => dispatch(NOTE_CLOSE, cx),
        }
    }

    /// Sends a text action command for the review open, made by `command` from its id and the
    /// field's text.
    fn action_command(
        &mut self,
        command: impl FnOnce(&str, Option<&str>) -> Command,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self
            .model
            .read(cx)
            .review
            .as_ref()
            .map(|r| r.review.id.clone())
        else {
            return;
        };
        let text = self.text(&id, cx);
        self.hold(cx);
        host::dispatch(command(&id, text.as_deref()), cx);
    }

    /// Decision record: `docs/adr/0080-dictation-panel-layout.md`.
    /// Decision record: `docs/adr/0081-dictation-review-and-continuation.md`.
    /// Decision record: `docs/adr/0084-gpui-window-updates.md`.
    fn review(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        self.sync_field(window, cx);
        let reviewed = self.model.read(cx).review.clone();
        let tall = cx.global::<Panel>().tall;
        let sends = sends();
        let field = reviewed.as_ref().and_then(|r| self.text(&r.review.id, cx));
        let acting = reviewed.as_ref().is_some_and(|r| r.actions.acting());
        let buttons = reviewed
            .as_ref()
            .map(|r| review_buttons(&r.review, field.as_deref(), sends))
            .unwrap_or(ReviewButtons {
                paste: false,
                send: false,
                enabled: false,
                pasting: None,
                sending: false,
            })
            .acting(acting);
        let size_tooltip = if tall {
            t!("dictation.panel.shorter_tooltip")
        } else {
            t!("dictation.panel.taller_tooltip")
        };
        let tips = cx.global::<Panel>().tips.clone();
        let size_button = labelled_icon_button(
            "dictation-review-size",
            IconName::ChevronsUpDown,
            size_tooltip.clone(),
        )
        .on_first_click(cx.listener(|view, _, _, cx| {
            let panel = cx.global_mut::<Panel>();
            panel.tall = !panel.tall;
            let model = view.model.clone();
            cx.defer(move |cx| place(&model, cx));
        }));
        let close_tooltip: SharedString = t!("dictation.panel.close_tooltip").into();
        let close_button =
            toolcrab_ui::panel_close_button("dictation-review-close", close_tooltip.clone())
                .on_first_click(cx.listener(|view, _, window, cx| {
                    view.review_command(REVIEW_CLOSE, None, window, cx)
                }));
        let top = toolcrab_ui::panel_top_row()
            .children(
                self.after_stop_control(
                    ending_choices(
                        sends,
                        reviewed
                            .as_ref()
                            .is_some_and(|r| no_paste_target(&r.review)),
                    ),
                    sends,
                    cx,
                ),
            )
            .children(self.auto_control(
                "dictation-review-auto",
                gpui::Anchor::TopLeft,
                None,
                None,
                window,
                cx,
            ))
            .child(div().flex_1())
            .child(tips.tipped(
                "dictation-review-size-tip",
                Some(size_tooltip.into()),
                size_button,
            ))
            .child(tips.tipped(
                "dictation-review-close-tip",
                Some(close_tooltip),
                close_button,
            ));
        let shows = reviewed.as_ref().map_or(FieldShows::Field, |r| {
            panel_actions::field_shows(&r.actions)
        });
        let continuing = reviewed
            .as_ref()
            .is_some_and(|r| r.review.state == ReviewState::Continuing);
        let body = div()
            .debug_selector(|| "dictation-review-body".into())
            .flex_1()
            .min_h_0()
            .mx_3();
        let body = match self.field.as_ref().filter(|_| !continuing) {
            Some(field) => body
                .relative()
                .capture_any_mouse_down(
                    cx.listener(|view, _, window, cx| view.take_keys(window, cx)),
                )
                .on_action(cx.listener(|view, _: &Escape, window, cx| view.escape(window, cx)))
                .child(
                    Textarea::new(&field.state)
                        .small()
                        .h(gpui::relative(1.0))
                        .readonly(!self.takes_keys || shows != FieldShows::Field),
                )
                .children(self.answer(
                    &shows,
                    field.state.read(cx).value().to_string(),
                    window,
                    cx,
                )),
            None => body.flex().items_center().child(self.transcribing(cx)),
        };
        let muted = cx.theme().muted_foreground;
        let line_box = |is_failure: bool| {
            h_flex()
                .flex_none()
                .map(|line| match is_failure {
                    true => line.py(px(FAILURE_PADDING)),
                    false => line.h(px(LINE_OVER_HEIGHT as f32)),
                })
                .px_3()
                .gap_2()
                .items_center()
                .text_color(muted)
        };
        let action_line = reviewed
            .as_ref()
            .and_then(|r| panel_actions::action_line(&r.actions))
            .map(|line| {
                line_box(matches!(line, Line::Failed(_))).children(line_content(
                    &line,
                    "dictation-review-get-model",
                    panel_actions::open_text_settings,
                    (ACTION_LINE_TIP.into(), &|id, tip, element| {
                        tips.tipped_line(id, tip, element)
                    }),
                ))
            });
        let line = reviewed.as_ref().and_then(|r| {
            let now = now_ms();
            let text = SharedString::from(review_line_text(&r.review, now)?);
            if matches!(r.review.state, ReviewState::Failed(_)) {
                let failure = failure_line(REVIEW_FAILURE, Tone::Error, text, cx);
                return Some(line_box(true).child(failure.flex_1().min_w_0()));
            }
            let whole = countdown(&r.review, now).is_none().then(|| text.clone());
            let shown = div().truncate().child(text);
            Some(line_box(false).child(tips.tipped_line(REVIEW_LINE_TIP, whole, shown)))
        });
        let pasting = |send| buttons.pasting == Some(send);
        let right = buttons
            .groups()
            .into_iter()
            .map(|group| {
                group
                    .into_iter()
                    .map(|action| {
                        label_width(&t!(right_label(action)), window) + panel_actions::BUTTON_PAD
                    })
                    .collect::<Vec<f64>>()
            })
            .max_by(|a, b| panel_actions::spread(a).total_cmp(&panel_actions::spread(b)))
            .unwrap_or_default();
        let more = more_width(&t!("dictation.panel.more"), window);
        let continue_label = t!("dictation.panel.continue");
        let labelled = label_width(&continue_label, window) + panel_actions::BUTTON_PAD + ICON_GAP;
        let translate = match reviewed
            .as_ref()
            .is_some_and(|r| r.actions.translate && r.actions.rewriter == RewriterState::Ready)
        {
            true => translate_width(Some(label_width("MM", window))),
            false => 0.0,
        };
        let labelled = continue_labelled(labelled, &right, more, translate).then_some(labelled);
        let mut fixed = right.clone();
        if reviewed.as_ref().is_some_and(|r| r.audio) {
            fixed.push(labelled.unwrap_or(panel_actions::ICON_BUTTON));
        }
        let continue_button = reviewed.as_ref().filter(|r| continues(r)).map(|_| {
            let tooltip: SharedString = t!("dictation.panel.continue_tooltip").into();
            let button = match labelled {
                Some(_) => Button::new("dictation-review-continue")
                    .small()
                    .icon(Icon::from(Lucide::Mic))
                    .accessibility_label(named(&continue_label, &tooltip))
                    .label(continue_label),
                None => {
                    labelled_icon_button("dictation-review-continue", Lucide::Mic, tooltip.clone())
                }
            };
            let button =
                button.on_first_click(cx.listener(|view, _, _, cx| view.continue_recording(cx)));
            tips.tipped("dictation-review-continue-tip", Some(tooltip), button)
                .into_any_element()
        });
        let left = reviewed
            .as_ref()
            .map(|r| self.actions_group(r, field.as_deref(), &fixed, window, cx));
        let row = h_flex()
            .flex_none()
            .h(px(SIZE.1 as f32))
            .px_3()
            .gap_2()
            .items_center()
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .overflow_hidden()
                    .children(continue_button)
                    .children(left.into_iter().flatten()),
            )
            .children(buttons.order().into_iter().map(|action| {
                let (id, tooltip) = match action {
                    ReviewAction::Send => (
                        "dictation-review-send",
                        t!("dictation.panel.paste_send_tooltip"),
                    ),
                    ReviewAction::Paste => (
                        "dictation-review-paste",
                        t!("dictation.panel.paste_tooltip"),
                    ),
                    ReviewAction::Copy => {
                        ("dictation-review-copy", t!("dictation.panel.copy_tooltip"))
                    }
                    ReviewAction::DontSend => (
                        "dictation-review-dont-send",
                        t!("dictation.panel.dont_send_tooltip"),
                    ),
                    ReviewAction::SendNow => (
                        "dictation-review-send-now",
                        t!("dictation.panel.send_now_tooltip"),
                    ),
                };
                let label = t!(right_label(action));
                let button = Button::new(id)
                    .small()
                    .accessibility_label(named(&label, &tooltip))
                    .label(label)
                    .disabled(!buttons.enabled && action != ReviewAction::DontSend);
                let button = match action {
                    ReviewAction::DontSend | ReviewAction::Copy => button.ghost(),
                    ReviewAction::SendNow => button.primary(),
                    ReviewAction::Send => button.loading(pasting(true)),
                    ReviewAction::Paste => button.primary().loading(pasting(false)),
                };
                let click = cx.listener(move |view, _, window, cx| match action {
                    ReviewAction::DontSend => view.hold(cx),
                    ReviewAction::SendNow => {
                        view.review_command(REVIEW_PASTE, Some(true), window, cx)
                    }
                    ReviewAction::Send => view.clicked(REVIEW_PASTE, Some(true), window, cx),
                    ReviewAction::Paste => view.clicked(REVIEW_PASTE, Some(false), window, cx),
                    ReviewAction::Copy => view.clicked(REVIEW_COPY, None, window, cx),
                });
                let button = button.on_first_click(click);
                tips.tipped(format!("{id}-tip"), Some(tooltip.into()), button)
            }));
        toolcrab_ui::popup_surface(
            v_flex().size_full().overflow_hidden(),
            px(toolcrab_ui::tokens::RADIUS_PANEL),
            cx,
        )
        .text_sm()
        .child(top)
        .child(body)
        .children(action_line)
        .children(line)
        .child(row)
    }

    /// The answer of the action at work over the field, from the top while it fits, else with the
    /// newest words in view ([`answer_pinned`]); the field's `text` muted until the answer starts.
    /// `None` while the field is to edit.
    fn answer(
        &self,
        shows: &FieldShows,
        text: String,
        window: &Window,
        cx: &App,
    ) -> Option<gpui::Div> {
        let theme = cx.theme();
        let (text, color) = match shows {
            FieldShows::Field => return None,
            FieldShows::Answer(answer) => (answer.clone(), theme.foreground),
            FieldShows::Waiting => (text, theme.muted_foreground),
        };
        let room = if cx.global::<Panel>().tall {
            REVIEW_TALL_LINES
        } else {
            REVIEW_LINES
        };
        let width = f32::from(window.viewport_size().width) - ANSWER_INSET;
        let placed = if answer_pinned(wrapped_lines(&text, width, window), room) {
            div().absolute().bottom_0()
        } else {
            div().absolute().top_0()
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .overflow_hidden()
                .rounded(px(6.0))
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .child(
                    placed
                        .left_0()
                        .right_0()
                        .px_2()
                        .py(px((FIELD_PADDING / 2.0) as f32))
                        .line_height(px(LINE_HEIGHT as f32))
                        .text_color(color)
                        .child(text),
                ),
        )
    }

    /// The left group of the button row for `reviewed` ([`panel_actions::left`]): the action
    /// buttons that fit beside the `right` group, "More", Undo; or Cancel while one runs.
    fn actions_group(
        &self,
        reviewed: &Reviewed,
        field: Option<&str>,
        right: &[f64],
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let actions = &reviewed.actions;
        let settings = dictation_settings(cx);
        let translate = panel_actions::translate(
            actions.source.as_deref(),
            actions.tagged.as_deref(),
            &settings,
        );
        let measured = Measured::of(&actions.row(), &translate, window);
        let width = match actions.rewriter {
            RewriterState::Absent => panel_actions::review_width(&[], 0, 0.0, right, 0.0),
            RewriterState::Ready => {
                let builtins = actions.actions.iter().filter(|a| a.builtin).count();
                let (widths, more) = (measured.widths(), measured.more());
                panel_actions::review_width(widths, builtins, more, right, measured.translate())
            }
        };
        if cx.global::<Panel>().review_width != Some(width as u32) {
            cx.global_mut::<Panel>().review_width = Some(width as u32);
            let model = self.model.clone();
            cx.defer(move |cx| place(&model, cx));
        }
        let fit = measured.fit(panel_actions::left_room(width, right, measured.translate()));
        let busy = matches!(
            reviewed.review.state,
            ReviewState::Pasting { .. } | ReviewState::Continuing
        );
        let left = panel_actions::left(actions, field, busy, fit);
        let view = cx.entity().downgrade();
        let painted = translate.clone();
        let on_click = Rc::new(move |click: GroupClick, _: &mut Window, cx: &mut App| {
            if click == GroupClick::Cancel {
                host::dispatch(cancel_command(), cx);
                return;
            }
            let _ = view.update(cx, |view, cx| match click {
                GroupClick::Run(id) => view.action_command(|d, text| run_command(d, &id, text), cx),
                GroupClick::Translate(code) => {
                    view.action_command(|d, text| translate_command(d, &code, text), cx)
                }
                GroupClick::TranslateTo(code) => {
                    translate_to(&painted, &code, cx);
                    view.action_command(|d, text| translate_command(d, &code, text), cx)
                }
                GroupClick::Undo => view.action_command(|d, _| undo_command(d), cx),
                GroupClick::Cancel => {}
            });
        });
        let room = f32::from(window.viewport_size().height) - SIZE.1 as f32;
        let tips = cx.global::<Panel>().tips.clone();
        action_group(
            &left,
            &actions.actions,
            measured,
            &translate,
            "dictation-action",
            (gpui::Anchor::BottomLeft, room),
            on_click,
            &|id, tip, element| tips.tipped(id, tip, element).into_any_element(),
        )
    }

    /// The note after a quiet stop: its line, then Open where it offers it and ✕ at the edge.
    fn note(&self, state: NoteState, cx: &mut Context<Self>) -> gpui::Div {
        let (key, open) = note_line(state);
        let muted = cx.theme().muted_foreground;
        let glyph = match state {
            NoteState::Saving => Spinner::new().small().color(muted).into_any_element(),
            NoteState::Saved { .. } => Icon::from(IconName::Check)
                .small()
                .text_color(muted)
                .into_any_element(),
            NoteState::NothingHeard { .. } => Icon::from(Lucide::MicOff)
                .small()
                .text_color(muted)
                .into_any_element(),
        };
        let tips = cx.global::<Panel>().tips.clone();
        let open = open.then(|| {
            let (label, tooltip) = (
                t!("dictation.panel.open"),
                t!("dictation.panel.open_tooltip"),
            );
            let button = Button::new("dictation-note-open")
                .small()
                .ghost()
                .accessibility_label(named(&label, &tooltip))
                .label(label)
                .on_first_click(|_, _, cx| {
                    dispatch(NOTE_CLOSE, cx);
                    host::show_tool(ID, cx);
                });
            tips.tipped("dictation-note-open-tip", Some(tooltip.into()), button)
        });
        let close_tooltip: SharedString = t!("dictation.panel.note_close_tooltip").into();
        let close = labelled_icon_button(
            "dictation-note-close",
            IconName::Close,
            close_tooltip.clone(),
        )
        .on_first_click(|_, _, cx| dispatch(NOTE_CLOSE, cx));
        h_flex()
            .flex_1()
            .gap_2()
            .items_center()
            .child(glyph)
            .child(div().flex_1().child(t!(key)))
            .children(open)
            .child(tips.tipped("dictation-note-close-tip", Some(close_tooltip), close))
    }

    fn transcribing(&self, cx: &mut Context<Self>) -> gpui::Div {
        let muted = cx.theme().muted_foreground;
        h_flex()
            .flex_1()
            .gap_2()
            .items_center()
            .child(Spinner::new().small().color(muted))
            .child(
                div()
                    .text_color(muted)
                    .child(t!("dictation.panel.transcribing")),
            )
    }
}

impl Render for PanelView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tips = cx.global::<Panel>().tips.clone();
        div()
            .id("dictation-panel")
            .size_full()
            .on_hover(move |over, _, cx| {
                if !over {
                    tips.hide(cx);
                }
            })
            .child(self.content(window, cx))
    }
}

impl PanelView {
    /// Decision record: `docs/adr/0080-dictation-panel-layout.md`.
    fn content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let model = self.model.read(cx);
        let draft = model.draft.clone();
        let phase = model.phase;
        let hint = language_hint(cx);
        let (_, height) = panel_size(Above {
            menu: false,
            hint: hint.is_some(),
            draft: draft.is_some(),
        });
        let content = match phase {
            Phase::Review { .. } => return self.review(window, cx).into_any_element(),
            Phase::Recording => self.recording(height, window, cx),
            Phase::Transcribing | Phase::Idle => self.transcribing(cx),
            Phase::Note { state, .. } => self.note(state, cx),
        };
        self.hint_shown = hint.is_some();
        let theme = cx.theme();
        let text = draft.map(|(draft, muted_from)| {
            let muted = gpui::HighlightStyle {
                color: Some(theme.muted_foreground),
                ..gpui::HighlightStyle::default()
            };
            let draft = gpui::StyledText::new(draft.clone())
                .with_highlights([(muted_from..draft.len(), muted)]);
            div()
                .relative()
                .flex_none()
                .mt(px(TEXT_GAP as f32))
                .mx_3()
                .h(px((LINE_HEIGHT * TEXT_LINES as f64) as f32))
                .overflow_hidden()
                .child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .line_height(px(LINE_HEIGHT as f32))
                        .child(draft),
                )
        });
        let hint = hint.map(|hint| {
            h_flex()
                .flex_none()
                .h(px(HINT_HEIGHT as f32))
                .px_3()
                .items_center()
                .border_b_1()
                .border_color(theme.border)
                .child(language_hint_view(
                    &hint,
                    Some(&cx.global::<Panel>().tips),
                    cx,
                ))
        });
        let panel = toolcrab_ui::popup_surface(
            v_flex()
                .flex_none()
                .h(px(height as f32))
                .justify_end()
                .overflow_hidden(),
            px(toolcrab_ui::tokens::RADIUS_PANEL),
            cx,
        )
        .text_sm()
        .children(hint)
        .children(text)
        .child(
            h_flex()
                .flex_none()
                .h(px(SIZE.1 as f32))
                .px_3()
                .items_center()
                .child(content),
        );
        v_flex()
            .size_full()
            .justify_end()
            .overflow_hidden()
            .child(panel)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::super::sending::testing::{click_at, middle};
    use super::*;
    use crate::service::{RewriteError, Running, Waiting, dictation};
    use toolcrab_platform::{Caret, CaretSide, Display, ScreenRect};
    use toolcrab_speech::LangCode;
    use toolcrab_speech::recorder::BAND_RANGE_HZ;
    use toolcrab_ui::panel::{CARET_GAP, MARGIN, WindowStep, window_step};

    fn caret_anchor(caret: Option<Caret>, displays: &[Display]) -> Option<Anchor> {
        toolcrab_ui::panel::caret_anchor(caret, displays, caret_height())
    }

    /// The panel's frame by `anchor`, sized for `shape`.
    fn frame(anchor: Anchor, shape: impl Into<Shape>) -> ScreenRect {
        toolcrab_ui::panel::frame(anchor, shape_size(shape.into()))
    }

    fn with(state: State, waiting: Option<Waiting>, recovered: bool) -> Snapshot {
        let mut one = dictation::start(&[], "a".into(), 0, None).unwrap();
        (one.state, one.waiting, one.recovered) = (state, waiting, recovered);
        Snapshot {
            recording: (state == State::Recording).then(|| "a".into()),
            dictations: vec![one],
            ..Snapshot::default()
        }
    }

    #[test]
    fn the_review_buttons_ignore_clicks_for_a_moment_after_a_continuation_only() {
        let at = 1_000_000;
        assert!(!guards(at, None), "no continuation, no guard");
        assert!(guards(at, Some(at)), "at once");
        assert!(guards(at + RETURN_GUARD_MS / 2, Some(at)));
        assert!(
            guards(at + RETURN_GUARD_MS - 1, Some(at)),
            "last guarded ms"
        );
        assert!(!guards(at + RETURN_GUARD_MS, Some(at)), "over");
        assert!(!guards(at + 60_000, Some(at)));
        assert!(!guards(at - 1, Some(at)), "a clock set back guards nothing");
        assert!(!guards(0, Some(u64::MAX)));
    }

    #[test]
    fn the_phase_follows_the_recording_and_the_decoding_of_this_session() {
        assert_eq!(phase(&Snapshot::default()), Phase::Idle, "nothing");
        assert_eq!(
            phase(&with(State::Recording, None, false)),
            Phase::Recording
        );
        assert_eq!(
            phase(&with(State::Pending, None, false)),
            Phase::Transcribing
        );
        assert_eq!(
            phase(&with(State::Transcribing, None, false)),
            Phase::Transcribing
        );
        assert_eq!(phase(&with(State::Done, None, false)), Phase::Idle);
        assert_eq!(phase(&with(State::Failed, None, false)), Phase::Idle);
        assert_eq!(
            phase(&with(State::Pending, Some(Waiting::NoModel), false)),
            Phase::Idle,
            "waits for a model"
        );
        assert_eq!(
            phase(&with(State::Pending, Some(Waiting::Downloading), false)),
            Phase::Idle
        );
        assert_eq!(
            phase(&with(State::Transcribing, None, true)),
            Phase::Idle,
            "from an earlier run"
        );
    }

    #[test]
    fn a_recording_wins_over_an_earlier_dictation_still_decoding() {
        let mut snapshot = with(State::Transcribing, None, false);
        let mut next = dictation::start(&[], "b".into(), 1, None).unwrap();
        next.state = State::Recording;
        snapshot.dictations.insert(0, next);
        snapshot.recording = Some("b".into());
        assert_eq!(phase(&snapshot), Phase::Recording);
    }

    #[test]
    fn the_panel_shows_only_while_busy_where_an_overlay_can_be_placed() {
        assert!(shown(Phase::Recording, true, true));
        assert!(shown(Phase::Transcribing, true, true));
        assert!(!shown(Phase::Idle, true, true));
        for phase in [Phase::Recording, Phase::Transcribing] {
            assert!(!shown(phase, false, true), "no overlay windows");
            assert!(!shown(phase, true, false), "no display known");
            assert!(!shown(phase, false, false));
        }
    }

    #[test]
    fn a_review_yields_the_panel_place_and_a_dictation_at_work_takes_it() {
        for decoding in [false, true] {
            assert_eq!(firmness(Phase::Review { decoding }), Firmness::Yields);
            let note = Phase::Note {
                state: NoteState::Saving,
                decoding,
            };
            assert_eq!(firmness(note), Firmness::Takes);
        }
        assert_eq!(firmness(Phase::Recording), Firmness::Takes);
        assert_eq!(firmness(Phase::Transcribing), Firmness::Takes);
        let mut claims = toolcrab_ui::panel::Claims::default();
        claims.set(
            Occupant::Dictation,
            Some(firmness(Phase::Review { decoding: false })),
        );
        claims.set(Occupant::Player, Some(Firmness::Holds));
        assert_eq!(claims.holder(), Some(Occupant::Player), "the reading shows");
        claims.set(Occupant::Dictation, Some(firmness(Phase::Recording)));
        assert_eq!(
            claims.holder(),
            Some(Occupant::Dictation),
            "a recording shows"
        );
    }

    #[test]
    fn the_panel_claims_the_place_only_while_its_window_would_show() {
        let (origin, other) = (AppId::bundle("a"), AppId::bundle("b"));
        let mut claims = toolcrab_ui::panel::Claims::default();
        claims.set(Occupant::Player, Some(Firmness::Holds));
        for phase in [
            Phase::Transcribing,
            Phase::Recording,
            Phase::Note {
                state: NoteState::Saving,
                decoding: false,
            },
        ] {
            let away = claim(phase, Some(&origin), Some(&other), false);
            assert_eq!(away, None, "{phase:?}: another app in front");
            claims.set(Occupant::Dictation, away);
            assert_eq!(claims.holder(), Some(Occupant::Player), "the player shows");
            let back = claim(phase, Some(&origin), Some(&origin), false);
            assert_eq!(back, Some(Firmness::Takes), "{phase:?}: the origin is back");
            claims.set(Occupant::Dictation, back);
            assert_eq!(claims.holder(), Some(Occupant::Dictation));
            claims.set(Occupant::Dictation, None);
        }
        assert_eq!(claim(Phase::Idle, None, None, true), None);
        let review = Phase::Review { decoding: false };
        let elsewhere = claim(review, Some(&origin), Some(&other), false);
        assert_eq!(elsewhere, Some(Firmness::Yields), "a review stays up");
    }

    #[test]
    fn a_hidden_review_takes_no_action_from_the_hotkey() {
        for decoding in [false, true] {
            let review = Phase::Review { decoding };
            assert!(review_hidden(review, false), "the player holds the place");
            assert!(!review_hidden(review, true), "shown: the press as before");
        }
        for phase in [Phase::Idle, Phase::Recording, Phase::Transcribing] {
            assert!(!review_hidden(phase, false), "{phase:?}: no review to hide");
        }
    }

    #[test]
    fn the_panel_hides_only_while_a_third_app_is_in_front() {
        let (a, b) = (AppId::bundle("a"), AppId::bundle("b"));
        let note = Phase::Note {
            state: NoteState::Saving,
            decoding: true,
        };
        for phase in [Phase::Recording, Phase::Transcribing, note] {
            assert!(panel_visible(phase, Some(&a), Some(&a), false), "{phase:?}");
            assert!(
                !panel_visible(phase, Some(&a), Some(&b), false),
                "another app"
            );
            assert!(
                panel_visible(phase, Some(&a), Some(&a), true),
                "Toolcrab active over the origin: the user clicked into the panel"
            );
            assert!(
                panel_visible(phase, Some(&a), Some(&b), true),
                "Toolcrab active, named by its own id as the front app (macOS)"
            );
            assert!(
                panel_visible(phase, Some(&a), None, false),
                "an unknown front app hides nothing"
            );
            for front in [None, Some(&a), Some(&b)] {
                for active in [false, true] {
                    assert!(
                        panel_visible(phase, None, front, active),
                        "an unknown origin or one in Toolcrab: always up"
                    );
                }
            }
        }
        for origin in [None, Some(&a)] {
            for front in [None, Some(&a), Some(&b)] {
                for active in [false, true] {
                    assert!(!panel_visible(Phase::Idle, origin, front, active));
                }
            }
        }
    }

    #[test]
    fn the_origin_is_the_recording_dictations_app_else_the_newest_decoding_one() {
        let (a, b) = (AppId::bundle("a"), AppId::bundle("b"));
        assert_eq!(origin(&Snapshot::default()), None);
        let mut snapshot = with(State::Transcribing, None, false);
        snapshot.dictations[0].app = Some(a.clone());
        assert_eq!(origin(&snapshot), Some(a.clone()), "decoding");
        let mut next = dictation::start(&[], "b".into(), 1, Some(b.clone())).unwrap();
        next.state = State::Recording;
        snapshot.dictations.insert(0, next);
        snapshot.recording = Some("b".into());
        assert_eq!(origin(&snapshot), Some(b), "the recording wins");
        let mut done = with(State::Done, None, false);
        done.dictations[0].app = Some(a);
        assert_eq!(origin(&done), None, "nothing busy");
        let mut unknown = with(State::Recording, None, false);
        unknown.dictations[0].app = None;
        assert_eq!(origin(&unknown), None);
    }

    fn with_text(state: State, recovered: bool, text: &str) -> Snapshot {
        let mut snapshot = with(state, None, recovered);
        snapshot.dictations[0].text = text.into();
        snapshot
    }

    #[test]
    fn the_draft_is_the_text_of_the_dictation_the_panel_is_about() {
        assert_eq!(draft(&Snapshot::default()), None, "no dictation");
        assert_eq!(
            draft(&with_text(State::Recording, false, "")),
            None,
            "no words yet"
        );
        assert_eq!(
            draft(&with_text(State::Recording, false, " \n ")),
            None,
            "only spaces"
        );
        assert_eq!(
            draft(&with_text(State::Recording, false, "Hello")),
            Some(("Hello", "".into())),
            "the first chunk arrived"
        );
        assert_eq!(
            draft(&with_text(State::Transcribing, false, "Hello there")),
            Some(("Hello there", "".into())),
            "after Done, while the rest is decoded"
        );
        assert_eq!(
            draft(&with_text(State::Pending, false, "Hello")),
            Some(("Hello", "".into()))
        );
        assert_eq!(
            draft(&with_text(State::Done, false, "Hello")),
            None,
            "delivered"
        );
        assert_eq!(draft(&with_text(State::Failed, false, "Hello")), None);
        assert_eq!(
            draft(&with_text(State::Transcribing, true, "Hello")),
            None,
            "from an earlier run"
        );
        let mut waiting = with_text(State::Pending, false, "Hello");
        waiting.dictations[0].waiting = Some(Waiting::NoModel);
        assert_eq!(draft(&waiting), None, "waits for a model");
    }

    #[test]
    fn a_new_recording_shows_its_own_text_not_that_of_an_earlier_one_still_decoding() {
        let mut snapshot = with_text(State::Transcribing, false, "earlier words");
        let mut next = dictation::start(&[], "b".into(), 1, None).unwrap();
        next.state = State::Recording;
        snapshot.dictations.insert(0, next);
        snapshot.recording = Some("b".into());
        assert_eq!(draft(&snapshot), None);
        snapshot.dictations[0].text = "new words".into();
        assert_eq!(draft(&snapshot), Some(("new words", "".into())));
    }

    #[test]
    fn the_preview_belongs_to_the_recording_dictation_only() {
        let mut snapshot = with_text(State::Recording, false, "");
        snapshot.recording = Some(snapshot.dictations[0].id.clone());
        snapshot.preview = " draft words ".into();
        assert_eq!(
            draft(&snapshot),
            Some(("", "draft words".into())),
            "no final text yet"
        );
        snapshot.dictations[0].text = "Final.".into();
        assert_eq!(draft(&snapshot), Some(("Final.", "draft words".into())));
        snapshot.preview = " \n".into();
        assert_eq!(draft(&snapshot), Some(("Final.", "".into())));
        let mut decoding = with_text(State::Transcribing, false, "Final.");
        decoding.preview = "stale".into();
        assert_eq!(
            draft(&decoding),
            Some(("Final.", "".into())),
            "not recording"
        );
    }

    #[test]
    fn the_joined_text_joins_final_and_preview_and_marks_where_the_preview_starts() {
        assert_eq!(joined("", "", 10), (String::new(), 0));
        assert_eq!(joined("ab cd", "", 10), ("ab cd".into(), 5), "no preview");
        assert_eq!(joined("", "ef gh", 10), ("ef gh".into(), 0), "only preview");
        assert_eq!(joined("ab", "cd", 10), ("ab cd".into(), 3));
        assert_eq!(joined(" ab ", " cd ", 10), ("ab cd".into(), 3), "trimmed");
        assert_eq!(
            joined("ab cd", "ef", 7),
            ("cd ef".into(), 3),
            "the cut in the final text"
        );
        assert_eq!(
            joined("ab cd", "ef", 5),
            ("cd ef".into(), 3),
            "exactly at the limit"
        );
        assert_eq!(
            joined("ab cd", "ef gh", 5),
            ("ef gh".into(), 0),
            "the cut at the join"
        );
        assert_eq!(
            joined("ab", "cd ef gh", 6),
            ("ef gh".into(), 0),
            "the cut in the preview"
        );
        assert_eq!(
            joined("привет", "мир", 20),
            ("привет мир".into(), "привет ".len())
        );
        assert_eq!(joined("ab", "cd", 0), (String::new(), 0));
    }

    #[test]
    fn the_tail_keeps_the_newest_whole_words() {
        assert_eq!(tail("abc def", 7), "abc def", "exactly at the limit");
        assert_eq!(tail("abc defg", 7), "defg", "one over: the cut word goes");
        assert_eq!(
            tail("abc def ghi", 7),
            "def ghi",
            "the cut falls on a space"
        );
        assert_eq!(tail("abc def ghi", 8), "def ghi", "the cut keeps a space");
        assert_eq!(tail("abc def", 100), "abc def", "far under");
        assert_eq!(tail("  abc def \n", 7), "abc def", "trimmed first");
        assert_eq!(tail("abcdefgh", 3), "fgh", "one long word: cut inside it");
        assert_eq!(
            tail("こんにちは世界", 3),
            "は世界",
            "no spaces, several bytes a char"
        );
        assert_eq!(tail("ab cdéf", 3), "déf");
        assert_eq!(tail("", 5), "");
        assert_eq!(tail("abc", 0), "");
    }

    #[test]
    fn the_long_draft_still_fills_its_lines() {
        let words = "word ".repeat(1_000);
        let end = tail(&words, TAIL_CHARS);
        assert!(end.chars().count() <= TAIL_CHARS);
        assert!(end.chars().count() > TAIL_CHARS - "word ".len());
        assert!(end.starts_with("word") && end.ends_with("word"), "{end:?}");
    }

    #[test]
    fn a_draft_and_a_suggestion_grow_the_panel_upward_only() {
        assert_eq!(panel_size(Above::NOTHING), SIZE, "nothing above: as before");
        let draft = TEXT_GAP + LINE_HEIGHT * TEXT_LINES as f64;
        let hint = Above::HINT;
        assert_eq!(panel_size(Above::DRAFT).1, SIZE.1 + draft);
        assert_eq!(panel_size(hint).1, SIZE.1 + HINT_HEIGHT);
        assert_eq!(panel_size(Above::ALL).1, SIZE.1 + draft + HINT_HEIGHT);
        let visible = toolcrab_platform::ScreenRect {
            x: 0.0,
            y: 25.0,
            width: 1280.0,
            height: 775.0,
        };
        let at = Anchor::BottomCentre(visible);
        let short = frame(at, Above::NOTHING);
        for above in Above::EVERY {
            let (width, height) = panel_size(above);
            assert_eq!(width, SIZE.0, "the control row keeps its place sideways");
            let tall = frame(at, above);
            assert_eq!(
                short.y + short.height,
                tall.y + tall.height,
                "same bottom edge, {above:?}"
            );
            assert_eq!(short.x, tall.x, "same centre, {above:?}");
            assert_eq!(tall.height, height, "{above:?}");
        }
        assert!(frame(at, Above::ALL).y < frame(at, Above::DRAFT).y);
        for above in Above::EVERY {
            let open = Above {
                menu: true,
                ..above
            };
            assert_eq!(
                panel_size(open),
                (SIZE.0, panel_size(above).1 + AUTO_MENU_ROOM),
                "the open menu adds its room on top, {above:?}"
            );
            let (shut, opened) = (frame(at, above), frame(at, open));
            assert_eq!(
                shut.y + shut.height,
                opened.y + opened.height,
                "the control row stays put, {above:?}"
            );
        }
        const { assert!(!Above::ALL.menu, "the caret side is chosen for what stays") };
    }

    #[test]
    fn the_open_menu_of_the_automatic_actions_stands_over_the_whole_box() {
        let button_top = SIZE.1 / 2.0 + SMALL_BUTTON / 2.0;
        assert_eq!(
            auto_menu_offset(SIZE.1),
            AUTO_MENU_GAP + SIZE.1 - button_top
        );
        for above in Above::EVERY {
            let box_height = panel_size(above).1;
            let menu_bottom = button_top + auto_menu_offset(box_height);
            assert_eq!(
                menu_bottom,
                box_height + AUTO_MENU_GAP,
                "clear of the draft and the suggestion, {above:?}"
            );
            let window = panel_size(Above {
                menu: true,
                ..above
            })
            .1;
            assert!(
                menu_bottom + (AUTO_MENU_ROOM - AUTO_MENU_GAP) <= window,
                "the menu's most height fits the room, {above:?}"
            );
        }
    }

    fn rect(x: f64, y: f64, width: f64, height: f64) -> ScreenRect {
        ScreenRect {
            x,
            y,
            width,
            height,
        }
    }

    fn display(id: u64, frame: ScreenRect) -> Display {
        Display {
            id: toolcrab_platform::DisplayId(id),
            frame,
            visible: ScreenRect {
                y: frame.y + 25.0,
                height: frame.height - 25.0,
                ..frame
            },
            scale: 2.0,
        }
    }

    /// A caret the app gives without its field.
    fn line(caret: ScreenRect) -> Option<Caret> {
        Some(Caret { caret, field: None })
    }

    #[test]
    fn the_panel_clears_a_one_line_field_below_it_or_above_it_at_the_screen_bottom() {
        let desk = [display(1, rect(0.0, 0.0, 1280.0, 800.0))];
        let tall = panel_size(Above::ALL).1;
        let caret = rect(400.0, 508.0, 2.0, 18.0);
        let field = rect(380.0, 500.0, 600.0, 36.0);
        let anchor = caret_anchor(
            Some(Caret {
                caret,
                field: Some(field),
            }),
            &desk,
        )
        .unwrap();
        for above in Above::EVERY {
            let frame = frame(anchor, above);
            assert_eq!(frame.y, field.y + field.height + CARET_GAP, "{above:?}");
            assert_eq!(frame.x, caret.x, "left edge at the caret");
        }
        let caret = rect(400.0, 770.0, 2.0, 18.0);
        let field = rect(380.0, 760.0, 600.0, 36.0);
        let anchor = caret_anchor(
            Some(Caret {
                caret,
                field: Some(field),
            }),
            &desk,
        )
        .unwrap();
        for above in Above::EVERY {
            let frame = frame(anchor, above);
            assert_eq!(
                frame.y + frame.height,
                field.y - CARET_GAP,
                "above the field, {above:?}"
            );
            assert_eq!(frame.height, panel_size(above).1);
        }
        assert!(field.y - CARET_GAP - tall > desk[0].visible.y);
    }

    fn side_by(caret: ScreenRect, desk: &[Display]) -> CaretSide {
        match caret_anchor(line(caret), desk) {
            Some(Anchor::Caret { side, .. }) => side,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_caret_side_is_chosen_for_the_panel_with_a_draft_and_a_suggestion() {
        let desk = [display(1, rect(0.0, 0.0, 1280.0, 800.0))];
        let tall = panel_size(Above::ALL).1;
        let at = |bottom: f64| rect(100.0, bottom - 18.0, 2.0, 18.0);
        let fits_tall = 800.0 - CARET_GAP - tall;
        assert_eq!(
            side_by(at(fits_tall), &desk),
            CaretSide::Below,
            "exactly fits"
        );
        assert_eq!(
            side_by(at(fits_tall + 1.0), &desk),
            CaretSide::Above,
            "one point short for both, though the bare panel fits"
        );
        assert_eq!(
            side_by(at(800.0 - CARET_GAP - SIZE.1), &desk),
            CaretSide::Above,
            "room for the bare panel only"
        );
    }

    #[test]
    fn a_draft_or_a_suggestion_never_grows_the_panel_over_the_caret_line() {
        let desk = [display(1, rect(0.0, 0.0, 1280.0, 800.0))];
        for bottom in [43.0, 133.0, 300.0, 700.0, 726.0, 760.0, 790.0] {
            let caret = rect(100.0, bottom - 18.0, 2.0, 18.0);
            let anchor = caret_anchor(line(caret), &desk).unwrap();
            for above in Above::EVERY {
                let frame = frame(anchor, above);
                let clear = frame.y >= caret.y + caret.height + CARET_GAP
                    || frame.y + frame.height <= caret.y - CARET_GAP;
                assert!(clear, "caret line ending at {bottom}, {above:?}: {frame:?}");
                assert_eq!(frame.height, panel_size(above).1, "whole, not squeezed");
            }
        }
    }

    #[test]
    fn the_draft_box_holds_whole_lines_above_a_full_control_row() {
        let (_, tall) = panel_size(Above::DRAFT);
        let text = tall - SIZE.1 - TEXT_GAP;
        assert_eq!(text, LINE_HEIGHT * TEXT_LINES as f64);
        assert_eq!(text % LINE_HEIGHT, 0.0, "no line cut in half");
        assert!(SIZE.1 >= 36.0, "the small buttons fit the row");
        let hint = Above::HINT;
        assert!(
            panel_size(hint).1 - SIZE.1 >= 32.0,
            "the suggestion's small button fits its line"
        );
    }

    #[test]
    fn the_window_opens_and_resizes_with_the_draft_and_the_suggestion() {
        use WindowStep::*;
        let step = |visible, open: Option<Above>, caret_pending, above: Above| {
            window_step(visible, open.map(Shape::from), caret_pending, above.into())
        };
        let (none, draft, all) = (Above::NOTHING, Above::DRAFT, Above::ALL);
        let hint = Above::HINT;
        assert_eq!(step(true, None, false, none), Open, "nothing above yet");
        assert_eq!(
            step(true, None, false, all),
            Open,
            "the text and the suggestion came before the window: it opens sized for them"
        );
        assert_eq!(step(true, None, true, draft), Keep, "waits for the caret");
        assert_eq!(step(true, Some(none), false, draft), Resize, "first text");
        assert_eq!(step(true, Some(draft), false, draft), Keep, "more text");
        assert_eq!(step(true, Some(draft), false, none), Resize, "text gone");
        assert_eq!(
            step(true, Some(draft), false, all),
            Resize,
            "a suggestion came"
        );
        assert_eq!(
            step(true, Some(all), false, draft),
            Resize,
            "added or dismissed"
        );
        assert_eq!(step(true, Some(hint), false, all), Resize, "text under it");
        for open in Above::EVERY {
            for above in Above::EVERY {
                assert_eq!(step(false, Some(open), false, above), Close);
                assert_eq!(step(false, Some(open), true, above), Close);
                let same = if open == above { Keep } else { Resize };
                assert_eq!(
                    step(true, Some(open), false, above),
                    same,
                    "{open:?} {above:?}"
                );
            }
        }
        assert_eq!(step(false, None, false, all), Keep, "nothing to close");
    }

    #[test]
    fn what_comes_and_goes_above_brings_the_panel_back_to_the_same_frame() {
        let visible = rect(0.0, 25.0, 1280.0, 775.0);
        let caret = rect(100.0, 300.0, 2.0, 18.0);
        for anchor in [
            Anchor::BottomCentre(visible),
            Anchor::Caret {
                caret,
                visible,
                side: CaretSide::Below,
            },
            Anchor::Caret {
                caret,
                visible,
                side: CaretSide::Above,
            },
        ] {
            let steps = [
                Above::NOTHING,
                Above::DRAFT,
                Above::ALL,
                Above::DRAFT,
                Above::NOTHING,
            ]
            .map(|above| frame(anchor, above));
            assert_eq!(steps[0], steps[4], "{anchor:?}");
            assert_eq!(steps[1], steps[3], "the suggestion gone: {anchor:?}");
            assert_eq!(steps[1].height, panel_size(Above::DRAFT).1);
            assert_eq!(steps[2].height, panel_size(Above::ALL).1);
            assert!(
                steps.iter().all(|step| step.x == steps[0].x),
                "never sideways"
            );
        }
    }

    /// On macOS a frame drawn for the old size is held to the bottom edge, centred, until the new
    /// one is drawn (`set_panel_frame`): at the bottom centre that is where the row stays.
    #[test]
    fn at_the_bottom_centre_every_resize_keeps_the_bottom_edge_and_the_centre() {
        let visible = rect(0.0, 25.0, 1280.0, 775.0);
        let at = Anchor::BottomCentre(visible);
        let mut shapes: Vec<Shape> = Above::EVERY
            .into_iter()
            .flat_map(|above| {
                [
                    above,
                    Above {
                        menu: true,
                        ..above
                    },
                ]
            })
            .map(Shape::from)
            .collect();
        for tall in [false, true] {
            for over in [0, LINE_OVER_HEIGHT, 2 * LINE_OVER_HEIGHT, 95] {
                for width in [REVIEW_WIDTH as u32, REVIEW_WIDTH as u32 + 137] {
                    shapes.push(Shape::Review { tall, over, width });
                }
            }
        }
        let centre = |frame: ScreenRect| frame.x + frame.width / 2.0;
        let bottom = |frame: ScreenRect| frame.y + frame.height;
        let first = frame(at, shapes[0]);
        for shape in &shapes {
            let next = frame(at, *shape);
            assert_eq!(bottom(next), bottom(first), "{shape:?}");
            assert_eq!(centre(next), centre(first), "{shape:?}");
            assert_eq!(
                (next.width, next.height),
                shape_size(*shape),
                "whole: {shape:?}"
            );
        }
        let heights: std::collections::BTreeSet<u64> = shapes
            .iter()
            .map(|shape| shape_size(*shape).1 as u64)
            .collect();
        assert!(heights.len() > 4, "the shapes do change the height");
    }

    #[test]
    fn a_draft_and_a_suggestion_grow_the_panel_away_from_the_caret() {
        let visible = rect(0.0, 25.0, 1280.0, 775.0);
        let caret = rect(100.0, 300.0, 2.0, 18.0);
        let by = |side| Anchor::Caret {
            caret,
            visible,
            side,
        };
        let (short, tall) = (
            frame(by(CaretSide::Below), Above::NOTHING),
            frame(by(CaretSide::Below), Above::ALL),
        );
        assert_eq!(short, rect(100.0, 326.0, SIZE.0, SIZE.1));
        assert_eq!(tall.y, short.y, "below: the top edge stays");
        assert_eq!(tall.height, panel_size(Above::ALL).1);
        let (short, tall) = (
            frame(by(CaretSide::Above), Above::NOTHING),
            frame(by(CaretSide::Above), Above::ALL),
        );
        assert_eq!(short.y + short.height, 292.0);
        assert_eq!(tall.y + tall.height, 292.0, "above: the bottom edge stays");
        assert_eq!((short.x, tall.x), (100.0, 100.0));
    }

    #[test]
    fn the_elapsed_time_rounds_down_and_grows_an_hour_field() {
        let text = |ms: u64| elapsed_text(Duration::from_millis(ms));
        assert_eq!(text(0), "0:00");
        assert_eq!(text(999), "0:00", "rounded down");
        assert_eq!(text(1_000), "0:01");
        assert_eq!(text(59_999), "0:59");
        assert_eq!(text(60_000), "1:00");
        assert_eq!(text(605_000), "10:05");
        assert_eq!(text(3_599_999), "59:59");
        assert_eq!(text(3_600_000), "1:00:00");
        assert_eq!(text(3_661_000), "1:01:01");
        assert_eq!(text(36_000_000 + 59_000), "10:00:59");
    }

    /// Every band at the same `db`.
    fn flat(db: f32) -> Option<[f32; BARS]> {
        Some([db; BARS])
    }

    fn only(band: usize, db: f32) -> Option<[f32; BARS]> {
        let mut bands = [f32::NEG_INFINITY; BARS];
        bands[band] = db;
        Some(bands)
    }

    fn bars_of(meter: &Levels) -> Vec<f32> {
        meter.shown().collect()
    }

    #[test]
    fn silence_shows_only_empty_bars() {
        assert_eq!(bars_of(&Levels::default()), [0.0; BARS]);
        let mut meter = Levels::default();
        meter.push(flat(f32::NEG_INFINITY));
        assert_eq!(bars_of(&meter), [0.0; BARS]);
    }

    #[test]
    fn one_loud_band_shows_only_its_bar() {
        let mut meter = Levels::default();
        meter.push(only(5, 0.0));
        let bars = bars_of(&meter);
        assert_eq!(bars[5], 1.0);
        assert!(bars.iter().enumerate().all(|(i, v)| i == 5 || *v == 0.0));
        meter.push(only(0, 10.0));
        assert_eq!(
            bars_of(&meter)[0],
            1.0,
            "more than full scale is a full bar"
        );
    }

    #[test]
    fn a_quieter_band_falls_by_the_fall_per_push() {
        let mut meter = Levels::default();
        meter.push(only(5, 0.0));
        meter.push(None);
        assert_eq!(bars_of(&meter)[5], FALL);
        meter.push(only(5, f32::NEG_INFINITY));
        assert_eq!(bars_of(&meter)[5], FALL * FALL);
        assert_eq!(bars_of(&meter)[4], 0.0);
    }

    #[test]
    fn a_louder_band_rises_at_once() {
        let mut meter = Levels::default();
        meter.push(only(2, -60.0));
        meter.push(only(2, 0.0));
        assert_eq!(bars_of(&meter)[2], 1.0);
    }

    #[test]
    fn a_broken_band_counts_as_silence() {
        for level in [f32::NAN, f32::NEG_INFINITY] {
            let mut meter = Levels::default();
            meter.push(flat(level));
            assert_eq!(bars_of(&meter), [0.0; BARS], "{level}");
        }
    }

    #[test]
    fn missing_bands_count_as_silence() {
        let mut meter = Levels::default();
        meter.push(flat(0.0));
        meter.push(None);
        assert_eq!(bars_of(&meter), [FALL; BARS]);
    }

    #[test]
    fn the_high_bands_are_raised_over_the_low_ones() {
        let mut meter = Levels::default();
        meter.push(flat((FLOOR_DB + TOP_DB) / 2.0));
        let bars = bars_of(&meter);
        assert!(
            (bars[0] - 0.5).abs() < 1e-4,
            "the midpoint of the floor and the top"
        );
        assert!(bars.windows(2).all(|pair| pair[0] < pair[1]));
        let gain_db = (bars[BARS - 1] - bars[0]) * (TOP_DB - FLOOR_DB);
        assert!((gain_db - TILT_DB_PER_BAR * (BARS - 1) as f32).abs() < 1e-3);
        assert!(
            (TILT_DB_PER_BAR * BARS as f32 - 3.0 * (BAND_RANGE_HZ.1 / BAND_RANGE_HZ.0).log2())
                .abs()
                < 1.0,
            "about 3 dB an octave"
        );
    }

    #[test]
    fn the_scale_runs_from_the_floor_to_the_top() {
        for (db, shown) in [
            ((FLOOR_DB + TOP_DB) / 2.0, 0.5),
            (TOP_DB, 1.0),
            (TOP_DB + 10.0, 1.0),
            (FLOOR_DB, 0.0),
            (FLOOR_DB - 20.0, 0.0),
        ] {
            let mut meter = Levels::default();
            meter.push(only(0, db));
            assert!((bars_of(&meter)[0] - shown).abs() < 1e-4, "{db} dB");
        }
    }

    #[test]
    fn only_a_hint_the_view_drew_is_dismissed() {
        assert!(dismisses_hint(Some(true), true));
        assert!(!dismisses_hint(Some(false), true), "raised, never drawn");
        assert!(!dismisses_hint(None, true));
        assert!(!dismisses_hint(Some(true), false));
    }

    #[test]
    fn clear_zeroes_the_bars() {
        let mut meter = Levels::default();
        meter.push(flat(0.0));
        meter.clear();
        assert_eq!(bars_of(&meter), [0.0; BARS]);
        meter.push(flat(f32::NEG_INFINITY));
        assert_eq!(
            bars_of(&meter),
            [0.0; BARS],
            "nothing falls from before the clear"
        );
    }

    #[test]
    fn escape_closes_a_menu_first_then_acts_by_phase() {
        let review = Phase::Review { decoding: false };
        let open = reviewed(ReviewState::Open, true, Some("words"));
        let running = |cancelling| Reviewed {
            actions: ReviewActions {
                running: Some(Running {
                    id: "a".into(),
                    action: "clean_up".into(),
                    partial: String::new(),
                    chain_left: 0,
                    cancelling,
                }),
                ..open.actions.clone()
            },
            ..open.clone()
        };
        let counting = reviewed(sending(10_000), true, Some("words"));
        use EscapeDoes::*;
        for (phase, r, confirming, want) in [
            (Phase::Recording, None, false, StopQuietly),
            (Phase::Recording, Some(&open), false, StopQuietly),
            (Phase::Recording, None, true, KeepRecording),
            (Phase::Transcribing, None, false, Nothing),
            (Phase::Transcribing, None, true, Nothing),
            (Phase::Idle, None, false, Nothing),
            (review, Some(&open), false, Close),
            (Phase::Review { decoding: true }, None, false, Close),
            (review, Some(&counting), false, Hold),
            (review, Some(&running(false)), false, CancelAction),
            (review, Some(&running(true)), false, Close),
        ] {
            assert_eq!(escape_does(phase, r, false, confirming), want, "{phase:?}");
            assert_eq!(
                escape_does(phase, r, true, confirming),
                CloseMenu,
                "{phase:?}: an open menu goes first"
            );
        }
    }

    #[test]
    fn escape_is_taken_only_while_the_window_is_up_and_escape_acts() {
        for phase in [Phase::Recording, Phase::Review { decoding: true }] {
            assert!(takes_escape(phase, true), "{phase:?}");
            assert!(!takes_escape(phase, false), "{phase:?}: hidden");
        }
        let notes = [
            NoteState::Saving,
            NoteState::Saved { until_ms: 1 },
            NoteState::NothingHeard { until_ms: 1 },
        ]
        .map(|state| Phase::Note {
            state,
            decoding: false,
        });
        for phase in [Phase::Transcribing, Phase::Idle].into_iter().chain(notes) {
            assert!(!takes_escape(phase, true), "{phase:?}");
            assert!(!takes_escape(phase, false), "{phase:?}");
        }
        for phase in notes {
            assert_eq!(
                escape_does(phase, None, false, false),
                EscapeDoes::CloseNote,
                "only an Escape that reaches the panel itself closes the note"
            );
            assert_eq!(escape_does(phase, None, true, false), EscapeDoes::CloseMenu);
        }
    }

    fn noted(state: NoteState, decoding: State) -> Snapshot {
        Snapshot {
            saved_note: Some(crate::service::SavedNote {
                id: "a".into(),
                state,
            }),
            ..with(decoding, None, false)
        }
    }

    #[test]
    fn the_note_after_a_quiet_stop_says_what_is_true_and_hides_the_draft() {
        let saved = NoteState::Saved { until_ms: 5 };
        let empty = NoteState::NothingHeard { until_ms: 5 };
        assert_eq!(note_line(NoteState::Saving), (SAVING, false), "no Open yet");
        assert_eq!(note_line(saved), (SAVED_NOTE, true), "Open once kept");
        assert_eq!(note_line(empty), (EMPTY, false), "nothing to open");
        let mut snapshot = noted(NoteState::Saving, State::Transcribing);
        snapshot.dictations[0].text = "Heard so far".into();
        assert_eq!(
            phase(&snapshot),
            Phase::Note {
                state: NoteState::Saving,
                decoding: true,
            },
            "the note, not the transcribing look"
        );
        assert_eq!(draft(&snapshot), None, "one line, no draft");
        assert_eq!(
            phase(&noted(saved, State::Done)),
            Phase::Note {
                state: saved,
                decoding: false,
            }
        );
        assert!(shown(phase(&noted(empty, State::Done)), true, true));
        let mut recording = noted(saved, State::Recording);
        recording.saved_note = None;
        assert_eq!(phase(&recording), Phase::Recording, "a new start ends it");
        assert_eq!(phase(&with(State::Done, None, false)), Phase::Idle, "gone");
    }

    #[test]
    fn a_continued_review_with_its_app_offers_the_paste_endings() {
        let mut review = Review {
            id: "a".into(),
            app: Some(AppId::bundle("chat")),
            can_paste: true,
            state: ReviewState::Open,
        };
        assert!(!no_paste_target(&review));
        assert_eq!(review_line(&review), None, "no copy-only line");
        assert!(!ending_choices(true, no_paste_target(&review)).is_empty());
        review.app = None;
        review.can_paste = false;
        assert!(ending_choices(true, no_paste_target(&review)).is_empty());
        assert_eq!(review_line(&review), Some(SAVED_IN_LIST));
    }

    #[test]
    fn cancel_asks_only_after_ten_seconds() {
        assert!(!asks_before_discard(Duration::ZERO));
        assert!(!asks_before_discard(Duration::from_millis(9_999)));
        assert!(!asks_before_discard(Duration::from_secs(10)), "exactly ten");
        assert!(asks_before_discard(Duration::from_millis(10_001)));
        assert!(asks_before_discard(Duration::from_secs(3_600)));
    }

    #[test]
    fn the_panel_fits_a_small_screen_above_its_bottom() {
        let visible = toolcrab_platform::ScreenRect {
            x: 0.0,
            y: 25.0,
            width: 1280.0,
            height: 775.0,
        };
        let frame = toolcrab_platform::bottom_centre(visible, SIZE, MARGIN);
        assert_eq!((frame.width, frame.height), SIZE);
        assert_eq!(frame.x, (1280.0 - SIZE.0) / 2.0);
        assert_eq!(frame.y + frame.height, 800.0 - MARGIN);
        assert!((36.0..=40.0).contains(&SIZE.1));
    }

    fn review(state: ReviewState, can_paste: bool) -> Review {
        Review {
            id: "a".into(),
            app: Some(AppId::bundle("term")),
            can_paste,
            state,
        }
    }

    fn reviewed(state: ReviewState, can_paste: bool, text: Option<&str>) -> Reviewed {
        Reviewed {
            text: text.map(Into::into),
            ..as_reviewed(review(state, can_paste))
        }
    }

    /// `review` without its text, where the text actions can run.
    fn as_reviewed(review: Review) -> Reviewed {
        Reviewed {
            review,
            text: None,
            actions: ReviewActions {
                rewriter: RewriterState::Ready,
                ..ReviewActions::default()
            },
            audio: true,
        }
    }

    /// A snapshot with dictation "a" in `state` and, when `in_review`, its review.
    fn in_review(state: State, in_review: bool) -> Snapshot {
        let mut snapshot = with(state, None, false);
        snapshot.dictations[0].text = " the words ".into();
        snapshot.review = in_review.then(|| review(ReviewState::Open, true));
        snapshot
    }

    #[test]
    fn a_review_has_its_own_phase_and_a_recording_still_wins() {
        assert_eq!(phase(&in_review(State::Done, false)), Phase::Idle);
        assert_eq!(
            phase(&in_review(State::Done, true)),
            Phase::Review { decoding: false }
        );
        assert_eq!(
            phase(&in_review(State::Transcribing, true)),
            Phase::Review { decoding: true },
            "stopped, still transcribing"
        );
        assert_eq!(
            phase(&in_review(State::Pending, true)),
            Phase::Review { decoding: true }
        );
        assert_eq!(
            phase(&in_review(State::Transcribing, false)),
            Phase::Transcribing,
            "the review ended: as before"
        );
        let mut recording = in_review(State::Done, true);
        let mut next = dictation::start(&[], "b".into(), 1, None).unwrap();
        next.state = State::Recording;
        recording.dictations.insert(0, next);
        recording.recording = Some("b".into());
        assert_eq!(phase(&recording), Phase::Recording, "a new start");
    }

    #[test]
    fn a_review_stays_up_over_any_app_and_over_toolcrab_until_it_ends() {
        let (a, b) = (AppId::bundle("a"), AppId::bundle("b"));
        for decoding in [false, true] {
            let phase = Phase::Review { decoding };
            assert!(shown(phase, true, true));
            assert!(!shown(phase, false, true), "no overlay windows");
            for origin in [None, Some(&a)] {
                for front in [None, Some(&a), Some(&b)] {
                    for active in [false, true] {
                        assert!(panel_visible(phase, origin, front, active));
                    }
                }
            }
        }
        assert!(
            !panel_visible(Phase::Idle, Some(&a), Some(&a), false),
            "ended"
        );
        assert!(!shown(Phase::Idle, true, true));
    }

    #[test]
    fn the_reviewed_text_comes_only_once_the_dictation_is_done() {
        assert_eq!(reviewed_of(State::Done, false), None, "no review");
        assert_eq!(
            reviewed_of(State::Done, true).and_then(|r| r.text),
            Some("the words".into()),
            "trimmed"
        );
        for state in [State::Pending, State::Transcribing, State::Failed] {
            let shown = reviewed_of(state, true).unwrap();
            assert_eq!(shown.text, None, "{state:?}");
            assert_eq!(shown.review.id, "a");
        }
        let mut gone = in_review(State::Done, true);
        gone.dictations.clear();
        assert_eq!(super::reviewed(&gone).unwrap().text, None, "deleted");
    }

    fn reviewed_of(state: State, open: bool) -> Option<Reviewed> {
        super::reviewed(&in_review(state, open))
    }

    #[test]
    fn the_field_is_filled_once_per_review_and_never_over_an_edit() {
        let waiting = reviewed(ReviewState::Open, true, None);
        let done = reviewed(ReviewState::Open, true, Some("the words"));
        assert!(!fills(None, &waiting), "nothing to fill yet");
        assert!(fills(None, &done), "the text came");
        assert!(!fills(Some("a"), &done), "filled: the user's edit stays");
        let later = reviewed(ReviewState::Open, true, Some("edited elsewhere"));
        assert!(
            !fills(Some("a"), &later),
            "a later update does not overwrite"
        );
        let failed = reviewed(
            ReviewState::Failed(ReviewFailure::NotInFront),
            true,
            Some("x"),
        );
        assert!(!fills(Some("a"), &failed), "a failed paste keeps the field");
        let mut next = done.clone();
        next.review.id = "b".into();
        assert!(fills(Some("a"), &next), "a new review fills afresh");
        assert!(fills(Some(""), &done));
    }

    #[test]
    fn an_answer_that_fits_is_drawn_from_the_top_and_a_taller_one_shows_its_end() {
        for room in [REVIEW_LINES, REVIEW_TALL_LINES] {
            assert!(!answer_pinned(0, room), "nothing yet");
            assert!(!answer_pinned(2, room), "fits");
            assert!(!answer_pinned(room, room), "exactly fits");
            assert!(answer_pinned(room + 1, room), "one line too tall");
        }
        assert!(answer_pinned(usize::MAX, REVIEW_LINES), "unmeasured");
    }

    #[gpui::test]
    fn the_review_size_is_wider_and_tall_doubles_the_lines_not_the_row(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(gpui_component::init);
        let shape = |phase, reviewed: Option<&Reviewed>, tall, above, width| {
            cx.update(|cx| super::shape(phase, reviewed, tall, above, width, cx))
        };
        let recording = shape(Phase::Recording, None, true, Above::DRAFT, None);
        assert_eq!(
            recording,
            Shape::Recording(Above::DRAFT),
            "tall: review only"
        );
        assert_eq!(shape_size(recording), panel_size(Above::DRAFT));
        let open = as_reviewed(review(ReviewState::Open, true));
        let failed = as_reviewed(review(ReviewState::Failed(ReviewFailure::NoAccess), true));
        let phase = Phase::Review { decoding: true };
        let short = shape(phase, Some(&open), false, Above::ALL, None);
        assert_eq!(
            short,
            Shape::Review {
                tall: false,
                over: 0,
                width: 560,
            },
            "the draft and the hint do not count in review"
        );
        assert_eq!(
            shape(phase, None, true, Above::NOTHING, None),
            Shape::Review {
                tall: true,
                over: 0,
                width: 560,
            },
            "the review not read yet"
        );
        let (width, height) = shape_size(short);
        assert_eq!(width, REVIEW_WIDTH);
        assert!(width > SIZE.0);
        let lines = height - REVIEW_TOP - FIELD_PADDING - SIZE.1;
        assert_eq!(
            lines,
            LINE_HEIGHT * REVIEW_LINES as f64,
            "8 lines and the row"
        );
        let tall = shape_size(shape(phase, Some(&open), true, Above::NOTHING, None));
        assert_eq!(tall.0, REVIEW_WIDTH, "taller, not wider");
        assert_eq!(
            tall.1 - height,
            LINE_HEIGHT * (REVIEW_TALL_LINES - REVIEW_LINES) as f64
        );
        let with_line = shape_size(shape(phase, Some(&failed), false, Above::NOTHING, None));
        assert_eq!(with_line.1 - height, f64::from(LINE_OVER_HEIGHT));
        let mut copy_only = as_reviewed(review(ReviewState::Open, false));
        assert_eq!(
            shape(phase, Some(&copy_only), false, Above::NOTHING, None),
            Shape::Review {
                tall: false,
                over: LINE_OVER_HEIGHT,
                width: 560,
            },
            "the line to paste it oneself"
        );
        copy_only.actions.rewriter = RewriterState::Absent;
        let two = shape(phase, Some(&copy_only), false, Above::NOTHING, None);
        assert_eq!(
            two,
            Shape::Review {
                tall: false,
                over: 2 * LINE_OVER_HEIGHT,
                width: 560,
            },
            "and the line to get the text model"
        );
        assert_eq!(shape_size(two).1 - height, f64::from(2 * LINE_OVER_HEIGHT));
        let mut failed_action = open.clone();
        failed_action.actions.failure = Some(RewriteError::Empty);
        assert_eq!(
            shape(phase, Some(&failed_action), false, Above::NOTHING, None),
            Shape::Review {
                tall: false,
                over: LINE_OVER_HEIGHT,
                width: 560,
            },
            "an action that gave no text"
        );
    }

    #[test]
    fn the_review_window_resizes_on_the_toggle_and_stays_on_the_screen() {
        let short = Shape::Review {
            tall: false,
            over: 0,
            width: 560,
        };
        let tall = Shape::Review {
            tall: true,
            over: 0,
            width: 560,
        };
        let recording = Shape::Recording(Above::DRAFT);
        assert_eq!(
            window_step(true, Some(recording), false, short),
            WindowStep::Resize
        );
        assert_eq!(
            window_step(true, Some(short), false, tall),
            WindowStep::Resize
        );
        assert_eq!(window_step(true, Some(tall), false, tall), WindowStep::Keep);
        assert_eq!(window_step(true, None, false, tall), WindowStep::Open);
        assert_eq!(
            window_step(false, Some(tall), false, tall),
            WindowStep::Close
        );
        let visible = rect(0.0, 25.0, 1280.0, 775.0);
        let at = Anchor::BottomCentre(visible);
        let (small, big) = (frame(at, short), frame(at, tall));
        assert_eq!(
            small.y + small.height,
            big.y + big.height,
            "same bottom edge"
        );
        assert_eq!(small.x, (1280.0 - REVIEW_WIDTH) / 2.0);
        let low = rect(0.0, 25.0, 800.0, 300.0);
        let squeezed = frame(Anchor::BottomCentre(low), tall);
        assert!(squeezed.y >= low.y && squeezed.y + squeezed.height <= low.y + low.height);
        let desk = [display(1, rect(0.0, 0.0, 1280.0, 800.0))];
        let near_edge = caret_anchor(line(rect(1200.0, 700.0, 2.0, 18.0)), &desk).unwrap();
        let by_caret = frame(near_edge, tall);
        let screen = desk[0].visible;
        assert!(by_caret.x >= screen.x && by_caret.x + by_caret.width <= screen.x + screen.width);
        assert!(by_caret.y >= screen.y && by_caret.y + by_caret.height <= screen.y + screen.height);
    }

    #[test]
    fn the_buttons_follow_what_the_session_can_do_and_the_review_state() {
        let all = |state, can_paste, text: Option<&str>, sends| {
            review_buttons(&review(state, can_paste), text, sends)
        };
        let text = Some("the words");
        let open = all(ReviewState::Open, true, text, true);
        assert_eq!(
            open,
            ReviewButtons {
                paste: true,
                send: true,
                enabled: true,
                pasting: None,
                sending: false
            }
        );
        let no_send = all(ReviewState::Open, true, text, false);
        assert!(no_send.paste && !no_send.send, "sending not offered here");
        let copy_only = all(ReviewState::Open, false, text, true);
        assert!(!copy_only.paste && !copy_only.send, "Wayland, unknown app");
        assert!(copy_only.enabled, "copy still works");
        let waiting = all(ReviewState::Open, true, None, true);
        assert!(
            !waiting.enabled,
            "transcribing: nothing to paste or copy yet"
        );
        assert!(waiting.paste && waiting.send, "offered, disabled");
        for blank in ["", " ", "\n\t"] {
            let emptied = all(ReviewState::Open, true, Some(blank), true);
            assert!(!emptied.enabled, "the user emptied the field: {blank:?}");
        }
        assert!(
            all(ReviewState::Open, true, Some(" x "), true).enabled,
            "one letter"
        );
        for send in [false, true] {
            let busy = all(ReviewState::Pasting { send }, true, text, true);
            assert!(!busy.enabled, "one paste at a time");
            assert_eq!(busy.pasting, Some(send), "the button that started it");
        }
        for why in [
            ReviewFailure::NoAccess,
            ReviewFailure::AppGone("quit".into()),
            ReviewFailure::NotInFront,
            ReviewFailure::Elevated,
            ReviewFailure::Failed("keys".into()),
        ] {
            let again = all(ReviewState::Failed(why), true, text, true);
            assert!(again.enabled && again.paste, "paste again or copy");
            assert_eq!(again.pasting, None);
        }
    }

    #[test]
    fn the_line_over_the_buttons_says_why_nothing_was_pasted() {
        let failed = |why| review_line(&review(ReviewState::Failed(why), true));
        assert_eq!(failed(ReviewFailure::NoAccess), Some(NOT_PASTED_ACCESS));
        assert_eq!(
            failed(ReviewFailure::AppGone("x".into())),
            Some(NOT_PASTED_GONE)
        );
        assert_eq!(failed(ReviewFailure::NotInFront), Some(NOT_PASTED_APP));
        assert_eq!(failed(ReviewFailure::Elevated), Some(NOT_PASTED_ELEVATED));
        assert_eq!(
            failed(ReviewFailure::Failed("x".into())),
            Some(PASTE_FAILED)
        );
        assert_eq!(review_line(&review(ReviewState::Open, true)), None);
        assert_eq!(
            review_line(&review(ReviewState::Pasting { send: true }, true)),
            None
        );
        assert_eq!(
            review_line(&review(ReviewState::Open, false)),
            Some(PASTE_YOURSELF),
            "copy only: the user pastes"
        );
        let nowhere = |state| {
            review_line(&Review {
                app: None,
                ..review(state, false)
            })
        };
        assert_eq!(
            nowhere(ReviewState::Open),
            Some(SAVED_IN_LIST),
            "started in Toolcrab: kept, Copy takes it"
        );
        assert_eq!(
            nowhere(ReviewState::Pasting { send: false }),
            Some(SAVED_IN_LIST)
        );
        assert_eq!(
            nowhere(ReviewState::Failed(ReviewFailure::NoAccess)),
            Some(NOT_PASTED_ACCESS),
            "a failure still says why"
        );
        for key in [
            NOT_PASTED_ACCESS,
            NOT_PASTED_GONE,
            NOT_PASTED_APP,
            PASTE_FAILED,
        ] {
            assert!(super::super::contract::NOTICE_TEXTS.contains(&key), "{key}");
        }
    }

    #[test]
    fn another_app_in_front_closes_the_review_with_the_fields_text() {
        let open = review(ReviewState::Open, true);
        let (term, chat) = (AppId::bundle("term"), AppId::bundle("chat"));
        assert_eq!(
            close_on_switch(&open, Some(&chat), false, false, Some("edited")),
            Some(json!({ "id": "a", "text": "edited" }))
        );
        assert_eq!(
            close_on_switch(&open, Some(&chat), false, false, None),
            Some(json!({ "id": "a" })),
            "not filled yet: nothing saved"
        );
        assert_eq!(
            close_on_switch(&open, Some(&chat), false, false, Some(" \n ")),
            Some(json!({ "id": "a" })),
            "an emptied field saves nothing: the service refuses a blank edit"
        );
        assert_eq!(
            close_on_switch(&open, Some(&term), false, false, Some("x")),
            None
        );
        assert_eq!(
            close_on_switch(&open, Some(&chat), true, false, Some("x")),
            None,
            "Toolcrab"
        );
        assert_eq!(close_on_switch(&open, None, false, false, Some("x")), None);
        let unknown = Review { app: None, ..open };
        assert_eq!(
            close_on_switch(&unknown, Some(&chat), false, false, None),
            None
        );
        assert_eq!(
            review_args("a", Some("t"), Some(true)),
            json!({ "id": "a", "text": "t", "send": true })
        );
    }

    #[test]
    fn the_stop_tooltip_says_what_follows_the_stop() {
        let cases = [
            (AfterStop::Paste, true, "dictation.panel.stop_paste_tooltip"),
            (
                AfterStop::Paste,
                false,
                "dictation.panel.stop_paste_tooltip",
            ),
            (
                AfterStop::PasteAndSend,
                true,
                "dictation.panel.stop_send_tooltip",
            ),
            (
                AfterStop::PasteAndSend,
                false,
                "dictation.panel.stop_paste_tooltip",
            ),
            (
                AfterStop::Review,
                true,
                "dictation.panel.stop_review_tooltip",
            ),
            (
                AfterStop::Review,
                false,
                "dictation.panel.stop_review_tooltip",
            ),
        ];
        for (after, sends, key) in cases {
            assert_eq!(stop_tooltip(after, sends), key, "{after:?} sends={sends}");
        }
    }

    #[test]
    fn the_after_stop_choices_offer_sending_only_where_the_session_sends() {
        assert_eq!(
            after_stop_choices(true),
            [AfterStop::Review, AfterStop::Paste, AfterStop::PasteAndSend]
        );
        assert_eq!(
            after_stop_choices(false),
            [AfterStop::Review, AfterStop::Paste],
            "no Enter without the paste keys"
        );
        for sends in [false, true] {
            let choices = after_stop_choices(sends);
            for after in AfterStop::ALL {
                let shown = after_stop_shown(after, sends);
                assert!(
                    choices.contains(&shown),
                    "{after:?} sends={sends}: one choice is always selected"
                );
            }
        }
        assert_eq!(
            after_stop_shown(AfterStop::PasteAndSend, true),
            AfterStop::PasteAndSend
        );
        assert_eq!(
            after_stop_shown(AfterStop::PasteAndSend, false),
            AfterStop::Paste
        );
        assert!(
            crate::settings()
                .iter()
                .any(|spec| spec.name() == AFTER_STOP),
            "the control stores the registry's setting"
        );
    }

    #[test]
    fn a_recording_started_in_toolcrab_offers_no_ending_and_its_stop_says_show() {
        for sends in [false, true] {
            assert_eq!(
                ending_choices(sends, false),
                after_stop_choices(sends),
                "with an app to paste into, as set"
            );
            assert_eq!(ending_choices(sends, true), [], "no control at all");
            for (app, can_paste) in [(None, false), (Some(AppId::bundle("term")), false)] {
                let reviewed = Review {
                    app: app.clone(),
                    ..review(ReviewState::Open, can_paste)
                };
                assert_eq!(
                    ending_choices(sends, no_paste_target(&reviewed)).is_empty(),
                    app.is_none(),
                    "in review: hidden only with no app to paste into, {app:?}"
                );
            }
            for after in AfterStop::ALL {
                assert_eq!(
                    stop_tooltip(review::ending(after, true), sends),
                    key!("dictation.panel.stop_review_tooltip"),
                    "{after:?} sends={sends}"
                );
                assert_eq!(
                    stop_tooltip(review::ending(after, false), sends),
                    stop_tooltip(after, sends),
                    "{after:?} sends={sends}"
                );
            }
        }
    }

    #[test]
    fn the_review_buttons_keep_copy_at_the_right_edge() {
        use ReviewAction::{Copy, Paste, Send};
        let order = |can_paste, sends| {
            review_buttons(&review(ReviewState::Open, can_paste), Some("t"), sends).order()
        };
        assert_eq!(order(true, true), [Send, Paste, Copy]);
        assert_eq!(order(true, false), [Paste, Copy], "sending not offered");
        assert_eq!(order(false, true), [Copy], "cannot paste from here");
        assert_eq!(order(false, false), [Copy]);
        for state in [
            ReviewState::Pasting { send: true },
            ReviewState::Failed(ReviewFailure::NotInFront),
        ] {
            let buttons = review_buttons(&review(state, true), None, true);
            assert_eq!(buttons.order(), [Send, Paste, Copy], "never reshuffled");
        }
    }

    fn pressed(
        state: ReviewState,
        can_paste: bool,
        text: Option<&str>,
        field: Option<&str>,
        hotkey: ReviewHotkey,
        sends: bool,
    ) -> Press {
        let reviewed = reviewed(state, can_paste, text);
        let phase = Phase::Review {
            decoding: text.is_none(),
        };
        press(phase, Some(&reviewed), field, hotkey, sends)
    }

    #[test]
    fn the_hotkey_in_review_does_what_review_hotkey_says_once_the_text_is_ready() {
        let (open, text) = (ReviewState::Open, Some("words"));
        let at = |field, hotkey, sends| pressed(open.clone(), true, text, field, hotkey, sends);
        assert_eq!(
            at(Some("words"), ReviewHotkey::Paste, true),
            Press::Paste { send: false }
        );
        assert_eq!(
            at(Some("words"), ReviewHotkey::PasteAndSend, true),
            Press::Paste { send: true }
        );
        assert_eq!(
            at(Some("words"), ReviewHotkey::PasteAndSend, false),
            Press::Paste { send: false },
            "sending not offered: a paste"
        );
        assert_eq!(
            at(Some("words"), ReviewHotkey::NewDictation, true),
            Press::Toggle
        );
        assert_eq!(
            at(None, ReviewHotkey::Paste, true),
            Press::Paste { send: false },
            "no field yet: the dictation's own text"
        );
        for blank in ["", "  ", "\n"] {
            assert_eq!(
                at(Some(blank), ReviewHotkey::Paste, true),
                Press::Ignore,
                "the user emptied the field: {blank:?}"
            );
        }
        assert_eq!(
            at(Some(""), ReviewHotkey::NewDictation, true),
            Press::Toggle,
            "a new dictation needs no text"
        );
    }

    #[test]
    fn the_hotkey_in_review_never_pastes_twice_nor_before_the_text() {
        for hotkey in [ReviewHotkey::Paste, ReviewHotkey::PasteAndSend] {
            assert_eq!(
                pressed(ReviewState::Open, true, None, None, hotkey, true),
                Press::Ignore,
                "{hotkey:?}: still decoding, no recording either"
            );
            for send in [false, true] {
                let busy = ReviewState::Pasting { send };
                assert_eq!(
                    pressed(busy, true, Some("w"), Some("w"), hotkey, true),
                    Press::Ignore,
                    "{hotkey:?}: a paste is under way"
                );
            }
            let failed = ReviewState::Failed(ReviewFailure::NotInFront);
            assert!(
                matches!(
                    pressed(failed, true, Some("w"), Some("w"), hotkey, true),
                    Press::Paste { .. }
                ),
                "after a failed paste: again, as the button"
            );
        }
        assert_eq!(
            pressed(
                ReviewState::Open,
                true,
                None,
                None,
                ReviewHotkey::NewDictation,
                true
            ),
            Press::Toggle,
            "the setting asks for a new one even while decoding"
        );
    }

    #[test]
    fn the_hotkey_copies_where_the_review_cannot_paste() {
        for hotkey in [ReviewHotkey::Paste, ReviewHotkey::PasteAndSend] {
            for sends in [false, true] {
                assert_eq!(
                    pressed(
                        ReviewState::Open,
                        false,
                        Some("w"),
                        Some("w"),
                        hotkey,
                        sends
                    ),
                    Press::Copy,
                    "{hotkey:?} sends={sends}"
                );
            }
        }
        assert_eq!(
            pressed(
                ReviewState::Open,
                false,
                None,
                None,
                ReviewHotkey::Paste,
                true
            ),
            Press::Ignore,
            "nothing to copy yet"
        );
    }

    #[test]
    fn outside_review_the_hotkey_toggles() {
        let open = reviewed(ReviewState::Open, true, Some("w"));
        for phase in [Phase::Idle, Phase::Recording, Phase::Transcribing] {
            for hotkey in ReviewHotkey::ALL {
                assert_eq!(press(phase, None, None, hotkey, true), Press::Toggle);
                assert_eq!(
                    press(phase, Some(&open), Some("w"), hotkey, true),
                    Press::Toggle,
                    "{phase:?}: a recording wins"
                );
            }
        }
        let phase = Phase::Review { decoding: false };
        assert_eq!(
            press(phase, None, None, ReviewHotkey::Paste, true),
            Press::Toggle
        );
    }

    #[test]
    fn the_press_sends_the_fields_text_as_the_buttons_do() {
        assert_eq!(
            press_command(Press::Toggle, "", None),
            Some(Command::new(TOGGLE, json!({})))
        );
        assert_eq!(
            press_command(Press::Paste { send: true }, "a", Some("edited")),
            Some(Command::new(
                REVIEW_PASTE,
                json!({ "id": "a", "text": "edited", "send": true })
            ))
        );
        assert_eq!(
            press_command(Press::Paste { send: false }, "a", None),
            Some(Command::new(
                REVIEW_PASTE,
                json!({ "id": "a", "send": false })
            )),
            "the dictation keeps its text"
        );
        assert_eq!(
            press_command(Press::Copy, "a", Some("edited")),
            Some(Command::new(
                REVIEW_COPY,
                json!({ "id": "a", "text": "edited" })
            ))
        );
        assert_eq!(press_command(Press::Ignore, "a", Some("edited")), None);
    }

    #[test]
    fn a_running_text_action_holds_the_paste_buttons_and_the_hotkey_paste() {
        let open = review(ReviewState::Open, true);
        let buttons = review_buttons(&open, Some("w"), true);
        assert!(buttons.enabled);
        assert!(!buttons.acting(true).enabled, "while an action runs");
        assert_eq!(buttons.acting(false), buttons);
        let pasting = review_buttons(
            &review(ReviewState::Pasting { send: false }, true),
            Some("w"),
            true,
        );
        assert!(
            !pasting.acting(false).enabled,
            "a paste under way stays held"
        );
        let mut acting = reviewed(ReviewState::Open, true, Some("w"));
        acting.actions.running = Some(Running {
            id: "a".into(),
            action: "clean_up".into(),
            partial: "W".into(),
            chain_left: 0,
            cancelling: false,
        });
        let phase = Phase::Review { decoding: false };
        for hotkey in [ReviewHotkey::Paste, ReviewHotkey::PasteAndSend] {
            assert_eq!(
                press(phase, Some(&acting), Some("w"), hotkey, true),
                Press::Ignore,
                "{hotkey:?}"
            );
        }
        let mut copy_only = acting.clone();
        copy_only.review.can_paste = false;
        assert_eq!(
            press(
                phase,
                Some(&copy_only),
                Some("w"),
                ReviewHotkey::Paste,
                true
            ),
            Press::Ignore,
            "nor a copy"
        );
        assert_eq!(
            press(
                phase,
                Some(&acting),
                Some("w"),
                ReviewHotkey::NewDictation,
                true
            ),
            Press::Toggle,
            "a new dictation as ever"
        );
        acting.actions.running = None;
        assert_eq!(
            press(phase, Some(&acting), Some("w"), ReviewHotkey::Paste, true),
            Press::Paste { send: false },
            "once it ended"
        );
    }

    fn sending(until_ms: u64) -> ReviewState {
        ReviewState::Sending { until_ms }
    }

    #[test]
    fn the_countdown_rounds_the_seconds_left_up_and_says_now_once_it_is_up() {
        let at = |now| countdown(&review(sending(10_000), true), now);
        assert_eq!(at(8_000), Some(2), "2000 ms left");
        assert_eq!(at(8_001), Some(2), "1999 ms left");
        assert_eq!(at(9_000), Some(1), "1000 ms left");
        assert_eq!(at(9_999), Some(1), "1 ms left");
        assert_eq!(at(10_000), Some(0), "0 ms left");
        assert_eq!(at(12_000), Some(0), "after until_ms: the service sends");
        assert_eq!(at(0), Some(10), "a clock behind");
        assert_eq!(countdown(&review(ReviewState::Open, true), 0), None);
        let text = |now| review_line_text(&review(sending(10_000), true), now);
        assert_eq!(text(8_000).as_deref(), Some("Sending in 2 s…"));
        assert_eq!(text(9_999).as_deref(), Some("Sending in 1 s…"));
        assert_eq!(text(10_000).as_deref(), Some("Sending…"));
        assert_eq!(text(10_001).as_deref(), Some("Sending…"));
        assert_eq!(
            review_line(&review(sending(1), false)),
            Some(SENDING_IN),
            "the countdown wins over the copy line"
        );
        let open = review_line_text(&review(ReviewState::Open, false), 0);
        assert_eq!(open, Some(t!(PASTE_YOURSELF)), "as before otherwise");
        assert_eq!(review_line_text(&review(ReviewState::Open, true), 0), None);
    }

    #[gpui::test]
    fn the_countdown_is_one_line_over_the_buttons_and_redrawn_every_200_ms(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(gpui_component::init);
        let phase = Phase::Review { decoding: false };
        let counting = reviewed(sending(5), true, Some("w"));
        assert_eq!(
            cx.update(|cx| shape(phase, Some(&counting), false, Above::NOTHING, None, cx)),
            Shape::Review {
                tall: false,
                over: LINE_OVER_HEIGHT,
                width: 560,
            }
        );
        assert_eq!(tick_every(phase, Some(&counting)), Some(COUNTDOWN_TICK));
        assert_eq!(COUNTDOWN_TICK, Duration::from_millis(200));
        let open = reviewed(ReviewState::Open, true, Some("w"));
        assert_eq!(tick_every(phase, Some(&open)), None, "held: no redraws");
        assert_eq!(tick_every(phase, None), None);
        assert_eq!(tick_every(Phase::Recording, Some(&counting)), Some(TICK));
        assert_eq!(tick_every(Phase::Transcribing, None), None);
        assert_eq!(tick_every(Phase::Idle, None), None);
    }

    #[test]
    fn during_the_countdown_the_right_group_is_dont_send_and_send_now_at_the_edge() {
        use ReviewAction::{Copy, DontSend, Paste, Send, SendNow};
        let buttons = review_buttons(&review(sending(5), true), Some("w"), true);
        assert!(buttons.sending && buttons.enabled);
        assert_eq!(buttons.order(), [DontSend, SendNow]);
        assert_eq!(
            buttons.groups(),
            [vec![Send, Paste, Copy], vec![DontSend, SendNow]],
            "the left group is fitted beside both"
        );
        let held = review_buttons(&review(ReviewState::Open, true), Some("w"), true);
        assert_eq!(held.order(), [Send, Paste, Copy], "held: the normal review");
        assert_eq!(held.groups(), buttons.groups(), "the same slots either way");
        let no_send = review_buttons(&review(ReviewState::Open, true), Some("w"), false);
        assert_eq!(
            no_send.groups(),
            [vec![Paste, Copy]],
            "no countdown can come"
        );
        let blank = review_buttons(&review(sending(5), true), Some(" "), true);
        assert!(!blank.enabled, "Send now needs text; Don't send never does");
        let copy_only = review_buttons(&review(sending(5), false), Some("w"), true);
        assert_eq!(copy_only.order(), [Copy], "nothing to send from here");
    }

    #[test]
    fn typing_a_click_or_an_action_holds_the_countdown_first() {
        let counting = reviewed(sending(5), true, Some("the words"));
        assert!(
            !holds_on_edit(&counting, "the words"),
            "filled: nothing typed"
        );
        assert!(holds_on_edit(&counting, "the words!"), "typed");
        assert!(holds_on_edit(&counting, ""), "emptied");
        let open = reviewed(ReviewState::Open, true, Some("the words"));
        assert!(!holds_on_edit(&open, "typed"), "no countdown to hold");
        let hold = hold_command(&counting.review).unwrap();
        assert_eq!(
            (hold.name.as_str(), hold.args),
            (REVIEW_HOLD, json!({ "id": "a" }))
        );
        assert_eq!(hold_command(&open.review), None);
        for state in [
            ReviewState::Pasting { send: true },
            ReviewState::Failed(ReviewFailure::NotInFront),
        ] {
            assert_eq!(hold_command(&review(state, true)), None);
        }
    }

    #[test]
    fn the_hotkey_during_the_countdown_sends_at_once_whatever_the_setting() {
        let text = Some("words");
        for hotkey in [
            ReviewHotkey::Paste,
            ReviewHotkey::PasteAndSend,
            ReviewHotkey::NewDictation,
        ] {
            assert_eq!(
                pressed(sending(5), true, text, Some("words"), hotkey, true),
                Press::Paste { send: true },
                "{hotkey:?}"
            );
            assert_eq!(
                pressed(sending(5), true, text, Some(" "), hotkey, true),
                Press::Ignore,
                "an emptied field is never sent: {hotkey:?}"
            );
        }
        assert_eq!(
            pressed(sending(5), true, text, None, ReviewHotkey::Paste, true),
            Press::Paste { send: true },
            "no field yet: the dictation's own text"
        );
        let command = press_command(Press::Paste { send: true }, "a", Some("edited")).unwrap();
        assert_eq!(
            (command.name.as_str(), command.args),
            (
                REVIEW_PASTE,
                json!({ "id": "a", "text": "edited", "send": true })
            )
        );
    }

    #[test]
    fn a_chain_running_holds_the_paste_buttons_in_every_after_stop_mode() {
        let running = Running {
            id: "a".into(),
            action: "clean_up".into(),
            partial: String::new(),
            chain_left: 1,
            cancelling: false,
        };
        for state in [ReviewState::Open, sending(5)] {
            let mut snapshot = in_review(State::Done, true);
            snapshot.review.as_mut().unwrap().state = state.clone();
            snapshot.action = Some(running.clone());
            let reviewed = super::reviewed(&snapshot).unwrap();
            assert!(reviewed.actions.acting());
            let buttons = review_buttons(&reviewed.review, Some("the words"), true)
                .acting(reviewed.actions.acting());
            assert!(!buttons.enabled, "{state:?}");
            let phase = Phase::Review { decoding: false };
            assert_eq!(
                press(
                    phase,
                    Some(&reviewed),
                    Some("the words"),
                    ReviewHotkey::Paste,
                    true
                ),
                Press::Ignore,
                "{state:?}"
            );
        }
    }

    #[gpui::test]
    fn the_automatic_chain_of_a_paste_shows_the_action_at_work_and_takes_no_paste(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(gpui_component::init);
        let mut snapshot = in_review(State::Done, true);
        snapshot.action = Some(Running {
            id: "a".into(),
            action: "clean_up".into(),
            partial: String::new(),
            chain_left: 1,
            cancelling: false,
        });
        let phase = phase(&snapshot);
        assert_eq!(phase, Phase::Review { decoding: false });
        let (term, chat) = (AppId::bundle("term"), AppId::bundle("chat"));
        for (front, active) in [(&term, false), (&chat, false), (&term, true)] {
            assert!(panel_visible(phase, Some(&term), Some(front), active));
        }
        let reviewed = super::reviewed(&snapshot).unwrap();
        assert_eq!(
            cx.update(|cx| shape(phase, Some(&reviewed), false, Above::NOTHING, None, cx)),
            Shape::Review {
                tall: false,
                over: 0,
                width: 560,
            },
            "no line over the buttons while it runs"
        );
        assert!(matches!(
            panel_actions::left(&reviewed.actions, Some("the words"), false, 3),
            panel_actions::Left::Running {
                cancelling: false,
                ..
            }
        ));
        assert_eq!(
            panel_actions::field_shows(&reviewed.actions),
            panel_actions::FieldShows::Waiting
        );
        for sends in [false, true] {
            let buttons = review_buttons(&reviewed.review, Some("the words"), sends)
                .acting(reviewed.actions.acting());
            assert!(!buttons.enabled && buttons.pasting.is_none() && !buttons.sending);
        }
        for hotkey in [ReviewHotkey::Paste, ReviewHotkey::PasteAndSend] {
            for sends in [false, true] {
                assert_eq!(
                    press(phase, Some(&reviewed), Some("the words"), hotkey, sends),
                    Press::Ignore,
                    "{hotkey:?} {sends}"
                );
            }
        }
        assert_eq!(
            press(
                phase,
                Some(&reviewed),
                Some("the words"),
                ReviewHotkey::NewDictation,
                true
            ),
            Press::Toggle,
            "a new dictation cancels the chain"
        );
        let names: Vec<_> = panel_actions::close_commands("a", Some("the words"), true)
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(
            names,
            [
                panel_actions::cancel_command().name,
                REVIEW_CLOSE.to_string()
            ]
        );
        let answer = Running {
            partial: "The wor".into(),
            ..snapshot.action.clone().unwrap()
        };
        snapshot.action = Some(answer);
        let reviewed = super::reviewed(&snapshot).unwrap();
        assert_eq!(
            panel_actions::field_shows(&reviewed.actions),
            panel_actions::FieldShows::Answer("The wor".into())
        );
        let mut none = in_review(State::Done, false);
        none.action = snapshot.action.clone();
        assert_eq!(
            super::phase(&none),
            Phase::Idle,
            "an action outside review shows nothing"
        );
    }

    /// Dictation "a" with `text`, done, continued from `field` at byte `at` (after 100
    /// samples), recording, with `added` decoded and `preview` drafted.
    fn continuing(text: &str, field: &str, at: usize, added: &str, preview: &str) -> Snapshot {
        let mut snapshot = with(State::Done, None, false);
        let d = &mut snapshot.dictations[0];
        d.text = text.into();
        d.resume(field, at, 100).unwrap();
        if !added.is_empty() {
            d.append(crate::service::testing::chunk(100, 200, added))
                .unwrap();
        }
        snapshot.recording = Some("a".into());
        snapshot.preview = preview.into();
        snapshot.review = Some(review(ReviewState::Continuing, true));
        snapshot
    }

    #[test]
    fn a_continuation_drafts_its_new_words_after_the_kept_text_before_the_caret() {
        let at = |s: &Snapshot| draft(s).map(|(t, new)| (t.to_string(), new));
        let pair = |t: &str, new: &str| Some((t.to_string(), new.to_string()));
        assert_eq!(
            at(&continuing("One two.", "One two.", 3, "", "")),
            pair("One", ""),
            "no words yet: the text up to the caret"
        );
        assert_eq!(
            at(&continuing("One two.", "One two.", 3, "", "and")),
            pair("One", "and")
        );
        assert_eq!(
            at(&continuing("One two.", "One two.", 3, "and a", " half ")),
            pair("One", "and a half"),
            "the decoded and the drafted words, all new"
        );
        assert_eq!(
            at(&continuing("One two.", "One two.", 8, "Three.", "")),
            pair("One two.", "Three."),
            "at the end"
        );
        assert_eq!(
            at(&continuing("One two.", "One two.", 0, "", "")),
            None,
            "at the start, nothing yet"
        );
        assert_eq!(
            at(&continuing("One two.", "One two.", 0, "Zero.", "")),
            pair("", "Zero.")
        );
        assert_eq!(
            at(&continuing("One two.", "  Мир 👋 тут ", 13, "", "и")),
            pair("Мир 👋", "и"),
            "the field's text trimmed, the caret moved with it"
        );
        assert_eq!(
            at(&continuing("Old.", "", 0, "", "fresh")),
            pair("", "fresh"),
            "an emptied field: the dictation's text is not shown"
        );
        let mut decoding = continuing("One two.", "One two.", 3, "and", "late");
        decoding.recording = None;
        decoding.dictations[0].state = State::Transcribing;
        assert_eq!(at(&decoding), pair("One", "and"), "no draft once stopped");
    }

    #[test]
    fn pause_turns_into_resume_with_only_its_icon_tooltip_and_command() {
        assert_eq!(
            pause_control(false),
            (Lucide::Pause, "dictation.panel.pause_tooltip", PAUSE)
        );
        assert_eq!(
            pause_control(true),
            (Lucide::Play, "dictation.panel.resume_tooltip", RESUME)
        );
        assert_eq!(
            t!(pause_control(false).1),
            "Pause recording; the microphone stays on"
        );
    }

    #[test]
    fn pause_sits_left_of_stop_and_cancel_after_the_optional_controls() {
        use RowControl::*;
        let fixed = [Pause, Stop, Cancel];
        for after in [AfterStop::Review, AfterStop::Paste, AfterStop::PasteAndSend] {
            for sends in [false, true] {
                for in_toolcrab in [false, true] {
                    for continuing in [false, true] {
                        let row = recording_row(after, sends, in_toolcrab, continuing);
                        let controls = row_controls(&row);
                        let case = format!("{after:?} {sends} {in_toolcrab} {continuing}");
                        assert!(controls.ends_with(&fixed), "{case}: {controls:?}");
                        let optional = &controls[..controls.len() - fixed.len()];
                        let wanted: Vec<_> = [
                            row.auto.then_some(Auto),
                            (!row.choices.is_empty()).then_some(Choices),
                        ]
                        .into_iter()
                        .flatten()
                        .collect();
                        assert_eq!(optional, wanted, "{case}");
                    }
                }
            }
        }
        let full = recording_row(AfterStop::Paste, true, false, false);
        assert_eq!(
            row_controls(&full),
            [Auto, Choices, Pause, Stop, Cancel],
            "everything"
        );
        let bare = recording_row(AfterStop::Paste, true, false, true);
        assert_eq!(
            row_controls(&bare),
            fixed,
            "a continuation: only the fixed ones"
        );
    }

    #[test]
    fn the_paused_line_writes_its_time_like_the_recording_time() {
        let text = |seconds| paused_text(Duration::from_secs(seconds));
        assert_eq!(text(0), "Paused · 0:00");
        assert_eq!(text(59), "Paused · 0:59");
        assert_eq!(text(60), "Paused · 1:00");
        assert_eq!(text(3599), "Paused · 59:59");
        assert_eq!(text(3600), "Paused · 1:00:00");
        assert_eq!(
            paused_text(Duration::from_millis(59_999)),
            "Paused · 0:59",
            "rounded down"
        );
    }

    #[test]
    fn a_paused_recording_is_still_recording_so_the_hotkey_and_escape_stop_it() {
        let mut snapshot = with(State::Recording, None, false);
        snapshot.paused = Some(crate::service::PausedView {
            since_ms: 1_000,
            heard: true,
        });
        let phase = phase(&snapshot);
        assert_eq!(phase, Phase::Recording);
        assert_eq!(
            tick_every(phase, None),
            Some(TICK),
            "the paused time keeps going"
        );
        for hotkey in [
            ReviewHotkey::NewDictation,
            ReviewHotkey::Paste,
            ReviewHotkey::PasteAndSend,
        ] {
            let pressed = press(phase, None, None, hotkey, true);
            assert_eq!(pressed, Press::Toggle, "{hotkey:?}");
            assert_eq!(
                press_command(pressed, "", None).map(|c| c.name.to_string()),
                Some(TOGGLE.to_string())
            );
        }
        assert_eq!(
            escape_does(phase, None, false, false),
            EscapeDoes::StopQuietly
        );
        assert_eq!(
            escape_does(phase, None, false, true),
            EscapeDoes::KeepRecording,
            "while asking before a discard, as when it writes"
        );
    }

    #[test]
    fn a_continuation_records_with_the_recording_row_but_neither_choice() {
        for sends in [false, true] {
            for in_toolcrab in [false, true] {
                for after in AfterStop::ALL {
                    let row = recording_row(after, sends, in_toolcrab, true);
                    assert_eq!(
                        row,
                        RecordingRow {
                            ending: AfterStop::Review,
                            choices: Vec::new(),
                            auto: false,
                            continuing: true,
                        },
                        "{after:?} sends={sends} in_toolcrab={in_toolcrab}"
                    );
                    assert_eq!(
                        stop_tooltip(row.ending, sends),
                        key!("dictation.panel.stop_review_tooltip")
                    );
                    let first = recording_row(after, sends, in_toolcrab, false);
                    assert_eq!(
                        first,
                        RecordingRow {
                            ending: review::ending(after, in_toolcrab),
                            choices: ending_choices(sends, in_toolcrab),
                            auto: true,
                            continuing: false,
                        },
                        "a first recording as before"
                    );
                }
            }
        }
    }

    #[test]
    fn a_continuation_is_a_recording_until_stopped_and_the_hotkey_stops_it() {
        let snapshot = continuing("w.", "w.", 2, "", "");
        assert_eq!(phase(&snapshot), Phase::Recording);
        let shown = super::reviewed(&snapshot).unwrap();
        for hotkey in ReviewHotkey::ALL {
            let pressed = press(phase(&snapshot), Some(&shown), Some("w."), hotkey, true);
            assert_eq!(pressed, Press::Toggle, "{hotkey:?}: a stop");
        }
        let mut decoding = snapshot;
        decoding.recording = None;
        decoding.dictations[0].state = State::Transcribing;
        assert_eq!(phase(&decoding), Phase::Review { decoding: true });
        let shown = super::reviewed(&decoding).unwrap();
        assert_eq!(shown.text, None);
        assert_eq!(
            press(
                phase(&decoding),
                Some(&shown),
                Some("w."),
                ReviewHotkey::Paste,
                true
            ),
            Press::Ignore,
            "nothing to paste while its words are decoded"
        );
        let buttons = review_buttons(&shown.review, Some("w."), true);
        assert!(!buttons.enabled, "every review call is refused meanwhile");
        assert!(!continues(&shown));
    }

    #[test]
    fn continue_recording_shows_only_where_the_service_takes_it() {
        let open = || reviewed(ReviewState::Open, true, Some("w"));
        assert!(continues(&open()));
        assert!(
            continues(&reviewed(ReviewState::Open, false, Some("w"))),
            "nothing to paste into: still more to say"
        );
        assert!(
            continues(&reviewed(
                ReviewState::Failed(ReviewFailure::NotInFront),
                true,
                Some("w")
            )),
            "a failed paste leaves the review open"
        );
        let refused = [
            (ReviewState::Pasting { send: false }, "Error::Pasting"),
            (ReviewState::Pasting { send: true }, "Error::Pasting"),
            (sending(10_000), "Error::Sending"),
            (ReviewState::Continuing, "Error::Continuing"),
        ];
        for (state, why) in refused {
            let shown = reviewed(state.clone(), true, Some("w"));
            assert!(!continues(&shown), "{state:?}: {why}");
        }
        assert!(
            !continues(&reviewed(ReviewState::Open, true, None)),
            "not done yet: Refusal::Wrong"
        );
        let no_audio = Reviewed {
            audio: false,
            ..open()
        };
        assert!(!continues(&no_audio), "Refusal::NoAudio");
        let mut acting = open();
        acting.actions.running = Some(Running {
            id: "a".into(),
            action: "clean_up".into(),
            partial: String::new(),
            chain_left: 0,
            cancelling: false,
        });
        assert!(!continues(&acting), "Error::ActionRunning");
        let mut elsewhere = open();
        elsewhere.actions.busy_elsewhere = true;
        assert!(
            continues(&elsewhere),
            "an action on another dictation is no bar"
        );
        assert!(
            continues(&reviewed(ReviewState::Open, true, Some(""))),
            "an emptied field: the new words become the text"
        );
    }

    #[test]
    fn the_audio_of_the_reviewed_dictation_decides_whether_it_can_go_on() {
        let mut snapshot = in_review(State::Done, true);
        assert!(super::reviewed(&snapshot).unwrap().audio);
        snapshot.dictations[0].audio = Audio::Expired;
        assert!(!super::reviewed(&snapshot).unwrap().audio);
        snapshot.dictations.clear();
        assert!(
            !super::reviewed(&snapshot).unwrap().audio,
            "an unknown dictation"
        );
    }

    #[test]
    fn the_new_words_go_at_the_cursor_once_placed_else_at_the_end() {
        let text = "Мир 👋 ok";
        assert_eq!(text.len(), 14);
        assert_eq!(continue_at(text, 0, true), 0, "the start");
        assert_eq!(
            continue_at(text, 7, true),
            7,
            "between Cyrillic and the emoji"
        );
        assert_eq!(continue_at(text, 11, true), 11, "after the emoji");
        assert_eq!(continue_at(text, 14, true), 14, "the end");
        for inside in [1, 3, 8, 10] {
            assert_eq!(
                continue_at(text, inside, true),
                14,
                "inside a char: {inside}"
            );
        }
        assert_eq!(continue_at(text, 15, true), 14, "past the end");
        assert_eq!(continue_at(text, usize::MAX, true), 14);
        for cursor in [0, 7, 14] {
            assert_eq!(
                continue_at(text, cursor, false),
                14,
                "never clicked into: the end, not the fill's start"
            );
        }
        assert_eq!(continue_at("", 0, true), 0);
        assert_eq!(continue_at("", 0, false), 0);
    }

    #[test]
    fn the_continue_command_carries_the_field_and_its_insert_place() {
        let command = continue_command("a", Some(("Мир 👋", 7)));
        assert_eq!(command.name, REVIEW_CONTINUE);
        assert_eq!(
            command.args,
            json!({ "id": "a", "text": "Мир 👋", "at": 7 })
        );
        assert_eq!(
            continue_command("a", Some(("", 0))).args,
            json!({ "id": "a", "text": "", "at": 0 }),
            "an emptied field is sent too: the new words become the text"
        );
        assert_eq!(
            continue_command("a", None).args,
            json!({ "id": "a" }),
            "no field: the dictation's text and its end"
        );
    }

    #[test]
    fn after_a_continuation_the_cursor_stands_right_after_the_new_words() {
        let after = |text: &str, at: usize, words: &str| {
            let (kept, from) = dictation::caret(text, at);
            let merged = dictation::insert(kept, from, words);
            let cursor = caret_after(text, at, &merged);
            (merged.clone(), merged[..cursor].to_string())
        };
        let pair = |m: &str, head: &str| (m.to_string(), head.to_string());
        assert_eq!(
            after("One three.", 3, "two"),
            pair("One two three.", "One two")
        );
        assert_eq!(
            after("One two.", 8, "Three."),
            pair("One two. Three.", "One two. Three.")
        );
        assert_eq!(after("two.", 0, "One"), pair("One two.", "One"));
        assert_eq!(
            after("One, two", 3, "and."),
            pair("One and, two", "One and")
        );
        assert_eq!(
            after("  Мир 👋 тут ", 13, "и"),
            pair("Мир 👋 и тут", "Мир 👋 и")
        );
        assert_eq!(after("", 0, "Fresh."), pair("Fresh.", "Fresh."));
        assert_eq!(
            after("One two.", 3, ""),
            pair("One two.", "One"),
            "nothing heard: the cursor stays"
        );
        assert_eq!(
            caret_after("One two.", 3, "Changed"),
            7,
            "a text that no longer ends with the rest: the end"
        );
    }

    #[test]
    fn the_continue_label_gives_way_to_its_icon_only_where_the_row_is_full() {
        let right = [120.0, 60.0, 60.0];
        let more = 70.0;
        assert!(continue_labelled(160.0, &right, more, 0.0));
        assert!(continue_labelled(362.0, &right, more, 0.0), "the boundary");
        assert!(!continue_labelled(363.0, &right, more, 0.0));
        assert!(!continue_labelled(600.0, &right, more, 0.0));
        assert!(continue_labelled(160.0, &[], more, 0.0), "no right group");
        assert!(
            continue_labelled(362.0 - 70.0 - 8.0, &right, more, 70.0),
            "the Translate button and its gap take their room"
        );
        assert!(!continue_labelled(362.0 - 70.0 - 7.0, &right, more, 70.0));
    }

    #[test]
    fn a_review_hidden_by_the_player_is_never_closed_by_a_switch_of_apps() {
        let open = review(ReviewState::Open, true);
        let (term, chat) = (AppId::bundle("term"), AppId::bundle("chat"));
        assert_eq!(
            close_on_switch(&open, Some(&chat), false, true, Some("kept")),
            None,
            "hidden: another app in front changes nothing"
        );
        assert_eq!(
            close_on_switch(&open, Some(&term), false, false, Some("kept")),
            None,
            "given back with its app in front: shown"
        );
        assert_eq!(
            close_on_switch(&open, Some(&chat), false, false, Some("kept")),
            Some(json!({ "id": "a", "text": "kept" })),
            "given back with another app in front: closed as today"
        );
    }

    use std::cell::{Cell, RefCell};

    type OnEscape = Box<dyn Fn() + Send>;

    thread_local! {
        /// `(opened, live, failing)` of the fake Escape grab.
        static GRABS: Cell<(usize, usize, bool)> = const { Cell::new((0, 0, false)) };
        static PRESSES: RefCell<Vec<OnEscape>> = RefCell::default();
        static HANDLED: Cell<usize> = const { Cell::new(0) };
    }

    struct FakeGrab;

    impl toolcrab_platform::HotkeyRegistration for FakeGrab {}

    impl Drop for FakeGrab {
        fn drop(&mut self) {
            GRABS.with(|grabs| {
                let (opened, live, failing) = grabs.get();
                grabs.set((opened, live - 1, failing));
            });
        }
    }

    fn grab_fake(
        on_press: OnEscape,
    ) -> anyhow::Result<Box<dyn toolcrab_platform::HotkeyRegistration>> {
        let (opened, live, failing) = GRABS.with(|grabs| grabs.get());
        if failing {
            GRABS.with(|grabs| grabs.set((opened + 1, live, failing)));
            anyhow::bail!("held by another app");
        }
        GRABS.with(|grabs| grabs.set((opened + 1, live + 1, failing)));
        PRESSES.with(|presses| presses.borrow_mut().push(on_press));
        Ok(Box::new(FakeGrab))
    }

    /// `(tries to take Escape, takes held)` so far.
    fn grabs() -> (usize, usize) {
        let (opened, live, _) = GRABS.with(|grabs| grabs.get());
        (opened, live)
    }

    /// A panel whose Escape is the fake grab, taken as `follow_escape` takes it.
    fn panel_with_fake_escape(failing: bool, cx: &mut gpui::TestAppContext) {
        GRABS.with(|grabs| grabs.set((0, 0, failing)));
        HANDLED.with(|handled| handled.set(0));
        cx.update(|cx| {
            let escape = EscapeHold::new(
                grab_fake,
                "Escape does not reach the dictation panel",
                |_| HANDLED.with(|handled| handled.set(handled.get() + 1)),
                cx,
            );
            cx.set_global(Panel {
                escape: Some(escape),
                ..Panel::default()
            })
        });
    }

    fn hold(wanted: bool, cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            cx.global_mut::<Panel>()
                .escape
                .as_mut()
                .unwrap()
                .set(wanted)
        });
    }

    #[gpui::test]
    fn escape_is_taken_once_while_wanted_and_given_back_when_not(cx: &mut gpui::TestAppContext) {
        panel_with_fake_escape(false, cx);
        hold(false, cx);
        assert_eq!(grabs(), (0, 0), "not wanted: not taken");
        for _ in 0..3 {
            hold(true, cx);
        }
        assert_eq!(grabs(), (1, 1), "taken once");
        PRESSES.with(|presses| presses.borrow().iter().for_each(|press| press()));
        cx.run_until_parked();
        assert_eq!(
            HANDLED.with(|handled| handled.get()),
            1,
            "a press reaches the panel"
        );
        hold(false, cx);
        assert_eq!(grabs(), (1, 0), "given back");
        hold(true, cx);
        assert_eq!(grabs(), (2, 1), "taken again");
    }

    #[gpui::test]
    fn a_take_of_escape_that_fails_is_logged_once_and_tried_again(cx: &mut gpui::TestAppContext) {
        panel_with_fake_escape(true, cx);
        hold(true, cx);
        assert!(
            cx.update(|cx| cx.global::<Panel>().escape.as_ref().unwrap().warned),
            "logged"
        );
        hold(true, cx);
        assert_eq!(grabs(), (2, 0), "tried again while wanted");
        GRABS.with(|grabs| grabs.set((2, 0, false)));
        hold(true, cx);
        assert_eq!(grabs(), (3, 1), "taken once it can be");
    }

    #[gpui::test]
    fn placing_tells_the_service_when_the_review_hides_and_shows(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            cx.set_global(Panel::default());
            let told = |cx: &App| cx.global::<Panel>().on_screen;
            assert!(claim_and_tell(Some(Firmness::Yields), cx));
            assert_eq!(told(cx), Some(true), "shown");
            toolcrab_ui::panel::claim(Occupant::Player, Some(Firmness::Holds), cx);
            assert!(!claim_and_tell(Some(Firmness::Yields), cx));
            assert_eq!(told(cx), Some(false), "hidden by the player");
            toolcrab_ui::panel::claim(Occupant::Player, None, cx);
            assert!(claim_and_tell(Some(Firmness::Yields), cx));
            assert_eq!(told(cx), Some(true), "given back");
            assert!(!claim_and_tell(None, cx));
            assert_eq!(told(cx), Some(false), "no claim");
        });
    }

    #[test]
    fn the_panel_stays_aside_until_the_main_window_had_the_front_and_lost_it() {
        let clicked = Aside {
            at_ms: 1_000,
            main_seen: false,
        };
        for at in [1_000, 1_250, 1_000 + ASIDE_GRACE_MS - 1] {
            assert_eq!(
                aside_after(clicked, false, at),
                Some(clicked),
                "{at}: the main window not active yet, inside the grace"
            );
        }
        assert_eq!(
            aside_after(clicked, false, 1_000 + ASIDE_GRACE_MS),
            None,
            "the main window never became active"
        );
        let seen = aside_after(clicked, true, 1_500).unwrap();
        assert!(seen.main_seen);
        assert_eq!(
            aside_after(seen, true, 1_000 + 10 * ASIDE_GRACE_MS),
            Some(seen),
            "while the main window stays active, past the grace"
        );
        assert_eq!(
            aside_after(seen, false, 1_750),
            None,
            "the main window lost the front after it had it"
        );
    }

    #[test]
    fn aside_hides_the_panel_in_every_phase_and_takes_no_escape() {
        let a = AppId::bundle("a");
        let note = Phase::Note {
            state: NoteState::Saving,
            decoding: false,
        };
        let phases = [
            Phase::Recording,
            Phase::Transcribing,
            note,
            Phase::Review { decoding: false },
            Phase::Review { decoding: true },
        ];
        for phase in phases {
            for active in [false, true] {
                let claimed = claim(phase, Some(&a), Some(&a), active);
                assert!(claimed.is_some(), "{phase:?}: up with its app in front");
                assert_eq!(
                    claim_now(phase, Some(&a), Some(&a), active, false),
                    claimed,
                    "{phase:?}: not aside, as before"
                );
                let aside = claim_now(phase, Some(&a), Some(&a), active, true);
                assert_eq!(aside, None, "{phase:?}: aside, hidden");
                assert!(
                    !takes_escape(phase, aside.is_some()),
                    "{phase:?}: its window gone, Escape stays with the app in front"
                );
            }
        }
        assert_eq!(claim_now(Phase::Idle, None, None, true, true), None);
    }

    #[test]
    fn a_review_aside_takes_no_action_from_the_hotkey_and_no_close_from_a_switch() {
        let open = review(ReviewState::Open, true);
        let chat = AppId::bundle("chat");
        for decoding in [false, true] {
            let phase = Phase::Review { decoding };
            assert!(
                review_hidden(phase, may_show(true, true)),
                "aside: the hotkey only brings the panel back"
            );
            assert!(
                !review_hidden(phase, may_show(true, false)),
                "back: as before"
            );
        }
        for phase in [Phase::Recording, Phase::Transcribing] {
            assert!(
                !review_hidden(phase, may_show(true, true)),
                "{phase:?}: the hotkey as today"
            );
        }
        for active in [false, true] {
            assert_eq!(
                close_on_switch(
                    &open,
                    Some(&chat),
                    active,
                    !may_show(true, true),
                    Some("kept")
                ),
                None,
                "aside: another app in front changes nothing"
            );
        }
        assert_eq!(
            close_on_switch(
                &open,
                Some(&chat),
                false,
                !may_show(true, false),
                Some("kept")
            ),
            Some(json!({ "id": "a", "text": "kept" })),
            "back with another app in front: closed with its text, as today"
        );
    }

    /// The settings pages the test host opened, in order.
    #[derive(Default)]
    struct Opened(Vec<&'static str>);

    impl gpui::Global for Opened {}

    fn opening_host() -> host::Host {
        host::Host {
            show_settings: |page, cx| cx.default_global::<Opened>().0.push(page),
            ..toolcrab_ui::testing::quiet_host()
        }
    }

    fn aside(cx: &App) -> Option<Aside> {
        cx.global::<Panel>().aside
    }

    #[gpui::test]
    fn get_the_model_puts_the_panel_aside_only_while_a_session_runs(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            cx.set_global(opening_host());
            cx.set_global(Panel::default());
            panel_actions::open_text_settings(cx);
            assert_eq!(cx.global::<Opened>().0, [toolcrab_text_service::MODULE_ID]);
            assert_eq!(aside(cx), None, "no session: only the page opens");

            cx.global_mut::<Panel>().watch = Some(Task::ready(()));
            panel_actions::open_text_settings(cx);
            let first = aside(cx).expect("a session: aside");
            assert!(!first.main_seen, "the main window comes to the front later");
            cx.global_mut::<Panel>().aside = aside_after(first, true, first.at_ms);
            panel_actions::open_text_settings(cx);
            assert!(aside(cx).is_some(), "a second click keeps it aside");
            assert_eq!(cx.global::<Opened>().0.len(), 3);
        });
    }

    #[gpui::test]
    fn a_review_aside_is_told_off_screen_so_a_sending_countdown_holds(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            cx.set_global(opening_host());
            cx.set_global(Panel {
                watch: Some(Task::ready(())),
                ..Panel::default()
            });
            let review = Phase::Review { decoding: false };
            let told = |cx: &App| cx.global::<Panel>().on_screen;
            let placed = |cx: &mut App| {
                let aside = aside(cx).is_some();
                claim_and_tell(claim_now(review, None, None, false, aside), cx)
            };
            assert!(placed(cx));
            assert_eq!(told(cx), Some(true), "shown");
            panel_actions::open_text_settings(cx);
            assert!(!placed(cx));
            assert_eq!(told(cx), Some(false), "aside: off screen");
            cx.global_mut::<Panel>().aside = None;
            assert!(placed(cx));
            assert_eq!(told(cx), Some(true), "back");
        });
    }

    #[test]
    fn a_failed_close_on_switch_is_asked_again_by_the_next_switch_only() {
        let (chat, mail) = (AppId::bundle("chat"), AppId::bundle("mail"));
        let asked = || Some(Closing::Asked("a".into()));
        let failed = || {
            Some(Closing::Failed {
                id: "a".into(),
                front: chat.clone(),
            })
        };
        assert_eq!(closing_holds(None, "a", Some(&chat)), None, "never asked");
        assert_eq!(
            closing_holds(asked(), "a", Some(&mail)),
            asked(),
            "taken: once"
        );
        assert_eq!(closing_holds(asked(), "a", None), asked());
        assert_eq!(
            closing_holds(asked(), "b", Some(&chat)),
            None,
            "another review asks"
        );
        assert_eq!(
            closing_holds(failed(), "a", Some(&chat)),
            failed(),
            "the same app still in front: no ask on every read"
        );
        assert_eq!(
            closing_holds(failed(), "a", Some(&mail)),
            None,
            "the next switch asks"
        );
        assert_eq!(
            closing_holds(failed(), "a", None),
            None,
            "an unknown front is no longer that app"
        );
        assert_eq!(closing_holds(failed(), "b", Some(&chat)), None);
    }

    #[test]
    fn a_switch_of_apps_never_closes_a_review_that_records_more() {
        let chat = AppId::bundle("chat");
        let continuing = review(ReviewState::Continuing, true);
        assert_eq!(
            close_on_switch(&continuing, Some(&chat), false, false, Some("x")),
            None
        );
        let open = Review {
            state: ReviewState::Open,
            ..continuing
        };
        assert!(close_on_switch(&open, Some(&chat), false, false, Some("x")).is_some());
    }

    /// The review of `snapshot` as the panel shows it once its continuation of `words` was
    /// merged, none when empty (`None`: cancelled).
    fn back_in_review(mut snapshot: Snapshot, words: Option<&str>) -> Reviewed {
        let d = &mut snapshot.dictations[0];
        match words {
            Some(words) => {
                if !words.is_empty() {
                    d.append(crate::service::testing::chunk(100, 200, words))
                        .unwrap();
                }
                d.stop(2_000, None).unwrap();
                d.take("model").unwrap();
                d.done(5).unwrap();
            }
            None => d.cancel().unwrap(),
        }
        snapshot.recording = None;
        snapshot.review = Some(review(ReviewState::Open, true));
        super::reviewed(&snapshot).unwrap()
    }

    #[test]
    fn the_field_takes_the_merged_text_and_keeps_its_own_after_a_cancel() {
        let before = super::reviewed(&in_review(State::Done, true)).unwrap();
        let filled = before.actions.stamp();
        let start = || continuing(" the words ", "the words", 3, "", "");

        let merged = back_in_review(start(), Some("new"));
        assert_eq!(merged.text.as_deref(), Some("the new words"));
        assert!(panel_actions::refills(filled, &merged), "the merged text");

        let cancelled = back_in_review(start(), None);
        assert_eq!(cancelled.text.as_deref(), Some("the words"));
        assert!(
            !panel_actions::refills(filled, &cancelled),
            "the field already holds the text it sent"
        );
        let nothing = back_in_review(start(), Some(""));
        assert!(!panel_actions::refills(filled, &nothing), "nothing heard");
        assert!(
            !fills(Some("a"), &merged),
            "the same review: a refill, never a new field"
        );
    }

    /// One display with a 25-point menu bar.
    fn desk() -> Vec<Display> {
        let rect = |x, y, width, height| ScreenRect {
            x,
            y,
            width,
            height,
        };
        vec![Display {
            id: toolcrab_platform::DisplayId(1),
            frame: rect(0.0, 0.0, 1280.0, 800.0),
            visible: rect(0.0, 25.0, 1280.0, 775.0),
            scale: 2.0,
        }]
    }

    /// The real panel's view drawn in `phase` with `review`, its window's frame at the bottom of
    /// `desk`'s display as the body of the panel's tips.
    fn drawn_panel(
        phase: Phase,
        review: Option<Reviewed>,
        cx: &mut gpui::TestAppContext,
    ) -> (&mut gpui::VisualTestContext, PopupTips, ScreenRect) {
        cx.update(|cx| {
            gpui_component::init(cx);
            cx.set_global(toolcrab_ui::testing::quiet_host());
            cx.set_global(toolcrab_ui::testing::TestSettings(
                toolcrab_core::Settings::default(),
            ));
            cx.set_global(Panel {
                tips: PopupTips::with_displays(desk),
                ..Panel::default()
            });
        });
        let shared = Arc::new(Shared::default());
        let model = cx.update(|cx| DictationModel::new(shared.clone(), cx));
        cx.update(|cx| {
            let review = review.clone();
            model.update(cx, |model, _| (model.phase, model.review) = (phase, review));
        });
        let above = Above {
            menu: false,
            hint: false,
            draft: false,
        };
        let (_, window) = cx.add_window_view(|_, cx| PanelView::new(model, shared, cx));
        for _ in 0..2 {
            let (width, height) = window.update(|_, cx| {
                let measured = cx.global::<Panel>().review_width;
                shape_size(shape(phase, review.as_ref(), false, above, measured, cx))
            });
            window.simulate_resize(gpui::size(gpui::px(width as f32), gpui::px(height as f32)));
            window.run_until_parked();
        }
        let size = window.update(|window, _| window.viewport_size());
        let (width, height) = (
            f64::from(f32::from(size.width)),
            f64::from(f32::from(size.height)),
        );
        let body = ScreenRect {
            x: 100.0,
            y: 800.0 - height,
            width,
            height,
        };
        let tips = window.update(|_, cx| cx.global::<Panel>().tips.clone());
        window.update(|_, cx| tips.set_body(Some((body, CaretSide::Above)), cx));
        (window, tips, body)
    }

    /// Where the holder `selector` is drawn: its centre in the window and its frame on screen.
    fn holder(
        window: &mut gpui::VisualTestContext,
        selector: &'static str,
        body: ScreenRect,
    ) -> (gpui::Point<gpui::Pixels>, ScreenRect) {
        let bounds = window.debug_bounds(selector).expect(selector);
        let points = |pixels: gpui::Pixels| f64::from(f32::from(pixels));
        let at = ScreenRect {
            x: body.x + points(bounds.origin.x),
            y: body.y + points(bounds.origin.y),
            width: points(bounds.size.width),
            height: points(bounds.size.height),
        };
        (bounds.center(), at)
    }

    fn wait(window: &mut gpui::VisualTestContext, ms: u64) {
        window.executor().advance_clock(Duration::from_millis(ms));
        window.run_until_parked();
    }

    /// Hovers the holder `selector` past the delay, coming from the window's corner; the tip
    /// shown and the holder's frame.
    fn hover_tip(
        window: &mut gpui::VisualTestContext,
        tips: &PopupTips,
        selector: &'static str,
        body: ScreenRect,
    ) -> (SharedString, ScreenRect, ScreenRect) {
        let (at, element) = holder(window, selector, body);
        let corner = gpui::point(gpui::px(1.0), gpui::px(1.0));
        window.simulate_mouse_move(corner, None, gpui::Modifiers::none());
        window.run_until_parked();
        window.simulate_mouse_move(at, None, gpui::Modifiers::none());
        wait(window, 499);
        assert_eq!(tips.shown(), None, "{selector}: the delay is not over");
        wait(window, 1);
        let (text, tip) = tips.shown().expect(selector);
        (text, tip, element)
    }

    /// The tip is centred on `element` and right above it.
    fn right_above(tip: ScreenRect, element: ScreenRect) {
        let centre = |r: ScreenRect| r.x + r.width / 2.0;
        assert!(
            (centre(tip) - centre(element)).abs() < 0.01,
            "{tip:?} {element:?}"
        );
        assert!(
            (tip.y + tip.height - element.y).abs() < 0.01,
            "{tip:?} {element:?}"
        );
    }

    #[gpui::test]
    fn hovering_stop_shows_its_tip_above_it_until_a_press_or_the_pointer_leaves_the_panel(
        cx: &mut gpui::TestAppContext,
    ) {
        let (window, tips, body) = drawn_panel(Phase::Recording, None, cx);
        let stop = "dictation-panel-stop-tip";
        let (text, tip, element) = hover_tip(window, &tips, stop, body);
        let expected = window.update(|_, cx| {
            let shows = recording_row(dictation_settings(cx).after_stop(), sends(), false, false);
            let next = t!(stop_tooltip(shows.ending, sends()));
            match hotkey(cx) {
                Some(keys) => format!("{next} ({keys})"),
                None => next,
            }
        });
        assert_eq!(text, toolcrab_ui::tooltip::text(expected));
        right_above(tip, element);

        let (at, _) = holder(window, stop, body);
        window.simulate_mouse_down(at, gpui::MouseButton::Left, gpui::Modifiers::none());
        window.run_until_parked();
        assert_eq!(tips.shown(), None, "gone on a press");
        window.simulate_mouse_up(at, gpui::MouseButton::Left, gpui::Modifiers::none());
        wait(window, 1000);

        hover_tip(window, &tips, stop, body);
        window.simulate_event(gpui::MouseExitEvent {
            position: gpui::point(gpui::px(-1.0), gpui::px(-1.0)),
            pressed_button: None,
            modifiers: gpui::Modifiers::none(),
        });
        window.run_until_parked();
        assert_eq!(tips.shown(), None, "gone with the pointer out of the panel");
    }

    #[gpui::test]
    fn in_a_review_a_top_row_and_a_bottom_row_button_each_get_their_tip_against_themselves(
        cx: &mut gpui::TestAppContext,
    ) {
        let review = reviewed(ReviewState::Open, true, Some("the words"));
        let (window, tips, body) = drawn_panel(Phase::Review { decoding: false }, Some(review), cx);
        let (text, tip, close) = hover_tip(window, &tips, "dictation-review-close-tip", body);
        assert_eq!(
            text,
            toolcrab_ui::tooltip::text(t!("dictation.panel.close_tooltip"))
        );
        right_above(tip, close);
        assert!(close.y < body.y + 40.0, "in the top row: {close:?}");

        window.simulate_mouse_move(
            gpui::point(gpui::px(200.0), gpui::px(100.0)),
            None,
            gpui::Modifiers::none(),
        );
        window.run_until_parked();
        assert_eq!(tips.shown(), None, "gone as the pointer left the button");
        wait(window, 1000);

        let paste = "dictation-review-paste-tip";
        let (text, tip, element) = hover_tip(window, &tips, paste, body);
        assert_eq!(
            text,
            toolcrab_ui::tooltip::text(t!("dictation.panel.paste_tooltip"))
        );
        right_above(tip, element);
        assert!(
            element.y > body.y + body.height - 60.0 && tip.y > body.y,
            "in the bottom row, the tip right above it, not above the panel: {tip:?} {element:?}"
        );
        let (at, _) = holder(window, paste, body);
        window.simulate_mouse_down(at, gpui::MouseButton::Left, gpui::Modifiers::none());
        window.run_until_parked();
        assert_eq!(tips.shown(), None, "gone on a press");
    }

    #[gpui::test]
    fn the_line_to_get_the_text_model_gives_its_whole_sentence_in_a_tip(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut review = reviewed(ReviewState::Open, true, Some("the words"));
        review.actions.rewriter = RewriterState::Absent;
        let phase = Phase::Review { decoding: false };
        let (window, tips, body) = drawn_panel(phase, Some(review), cx);
        let (text, tip, line) = hover_tip(window, &tips, ACTION_LINE_TIP, body);
        assert_eq!(text, toolcrab_ui::tooltip::text(t!(GET_MODEL)));
        right_above(tip, line);
        assert!(
            line.width > 0.0 && line.x + line.width <= body.x + body.width - 12.0,
            "inside the panel's padding, so the text is cut: {line:?}"
        );
    }

    #[gpui::test]
    fn a_failure_over_the_buttons_of_a_review_is_whole_and_the_panel_grows_with_it(
        cx: &mut gpui::TestAppContext,
    ) {
        use toolcrab_ui::action_row::FAILED_LINE;
        const FIELD: &str = "dictation-review-body";
        let phase = Phase::Review { decoding: false };
        let open = || reviewed(ReviewState::Open, true, Some("the words"));
        let height = |window: &mut gpui::VisualTestContext, selector: &'static str| {
            f32::from(window.debug_bounds(selector).expect(selector).size.height)
        };
        let (window, _, plain) = drawn_panel(phase, Some(open()), cx);
        let field = height(window, FIELD);

        let no_memory = || Some(RewriteError::OutOfMemory);
        let mut wrapped = Vec::new();
        for (action, pasted, narrow) in [
            (Some(RewriteError::Empty), None, None),
            (no_memory(), None, None),
            (no_memory(), None, Some(300)),
            (None, Some(ReviewFailure::Elevated), None),
            (None, Some(ReviewFailure::Elevated), Some(200)),
            (no_memory(), Some(ReviewFailure::NoAccess), Some(200)),
        ] {
            let mut review = open();
            review.actions.failure = action.clone();
            if let Some(why) = pasted {
                review.review.state = ReviewState::Failed(why);
            }
            let action = action.and_then(|error| action_failure_text("en", &error));
            let paste = review_line(&review.review).map(|key| t!(key));
            let (window, _, _) = drawn_panel(phase, Some(review.clone()), cx);
            if let Some(width) = narrow {
                let over = window.update(|_, cx| lines_over(&review, width, cx));
                let tall = false;
                let (width, height) = shape_size(Shape::Review { tall, over, width });
                window.simulate_resize(gpui::size(px(width as f32), px(height as f32)));
                window.run_until_parked();
            }
            let size = window.update(|window, _| window.viewport_size());
            let mut over = 0.0;
            for (selector, text) in [(FAILED_LINE, action), (REVIEW_FAILURE, paste)] {
                let Some(text) = text else {
                    assert!(window.debug_bounds(selector).is_none(), "{selector}");
                    continue;
                };
                let width = f32::from(size.width) - LINE_OVER_INSET;
                let whole = window.update(|_, cx| failure_height(&text, width, cx));
                let line = window.debug_bounds(selector).expect(selector);
                assert_eq!(line.size, gpui::size(px(width), px(whole)), "{text}");
                over += whole + 2.0 * FAILURE_PADDING;
                wrapped.push(whole > FAILURE_LINE_HEIGHT);
            }
            assert_eq!(f32::from(size.height) - plain.height as f32, over);
            assert_eq!(height(window, FIELD), field, "the field keeps its room");
        }
        assert!(wrapped.contains(&true) && wrapped.contains(&false));
    }

    #[gpui::test]
    fn the_other_line_of_a_review_gives_its_whole_sentence_in_a_tip_but_a_countdown_none(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut unaimed = reviewed(ReviewState::Open, true, Some("the words"));
        unaimed.review.app = None;
        let phase = Phase::Review { decoding: false };
        for review in [
            reviewed(ReviewState::Open, false, Some("the words")),
            unaimed,
        ] {
            let whole = review_line_text(&review.review, 0).expect("a line");
            let (window, tips, body) = drawn_panel(phase, Some(review), cx);
            let (text, tip, line) = hover_tip(window, &tips, REVIEW_LINE_TIP, body);
            assert_eq!(text, toolcrab_ui::tooltip::text(whole));
            right_above(tip, line);
            assert!(
                line.width > 0.0 && line.x + line.width <= body.x + body.width - 12.0,
                "inside the panel's padding: {line:?}"
            );
        }

        let until_ms = now_ms() + 60_000;
        let counting = reviewed(ReviewState::Sending { until_ms }, true, Some("the words"));
        let (window, tips, body) = drawn_panel(phase, Some(counting), cx);
        let (at, _) = holder(window, REVIEW_LINE_TIP, body);
        window.simulate_mouse_move(at, None, gpui::Modifiers::none());
        wait(window, 1000);
        assert_eq!(tips.shown(), None, "its seconds would stand still in a tip");
    }

    #[gpui::test]
    fn the_question_before_a_discard_and_the_language_line_give_their_whole_text_in_a_tip(
        cx: &mut gpui::TestAppContext,
    ) {
        let (window, tips, body) = drawn_panel(Phase::Recording, None, cx);
        window.update(|window, cx| {
            let view = window.root::<PanelView>().flatten().expect("the panel");
            view.update(cx, |view, cx| {
                view.confirming = true;
                cx.notify();
            });
        });
        window.run_until_parked();
        let (text, tip, line) = hover_tip(window, &tips, DELETE_QUESTION_TIP, body);
        let question = t!("dictation.panel.delete_question");
        assert_eq!(text, toolcrab_ui::tooltip::text(question));
        right_above(tip, line);

        window.update(|window, cx| {
            let model = DictationModel::new(Arc::new(Shared::default()), cx);
            model.update(cx, |model, _| {
                model.language_hint = Some(LangCode("fr".into()))
            });
            cx.set_global(super::super::contract::DictationUi(model));
            window.refresh();
        });
        window.simulate_resize(gpui::size(gpui::px(SIZE.0 as f32), gpui::px(200.0)));
        let corner = gpui::point(gpui::px(1.0), gpui::px(1.0));
        window.simulate_mouse_move(corner, None, gpui::Modifiers::none());
        wait(window, 1000);
        let hint = window
            .update(|_, cx| language_hint(cx))
            .expect("a suggestion");
        let (text, ..) = hover_tip(window, &tips, HINT_TIP, body);
        assert_eq!(text, toolcrab_ui::tooltip::text(hint.short));
    }

    /// A review of "the words" in Ukrainian with a ready rewriter, Summarize, Translate and an
    /// undo of an edit.
    fn with_actions() -> Reviewed {
        let mut review = reviewed(ReviewState::Open, true, Some("the words"));
        review.actions = ReviewActions {
            actions: vec![toolcrab_ui::action_row::Named {
                id: "summarize".into(),
                name: "Summarize".into(),
                builtin: true,
            }],
            translate: true,
            source: Some("uk".into()),
            tagged: Some("uk".into()),
            undo: Some(panel_actions::UndoStep {
                action: None,
                depth: 1,
                at: 0,
            }),
            ..review.actions
        };
        review
    }

    /// The text of the Translate and Undo tooltips of `with_actions`.
    fn action_tips(window: &mut gpui::VisualTestContext) -> (SharedString, SharedString) {
        let target = window.update(|_, cx| {
            panel_actions::translate(Some("uk"), Some("uk"), &dictation_settings(cx)).target
        });
        let target = target.expect("a translate target");
        let translate = t!(
            toolcrab_ui::action_row::TRANSLATE_TOOLTIP,
            language = toolcrab_ui::i18n::speech_language_name(&target)
        );
        (
            toolcrab_ui::tooltip::text(translate),
            toolcrab_ui::tooltip::text(t!("dictation.panel.undo_edit")),
        )
    }

    /// Hovers Translate, then Undo, of `with_actions`' row in `window`: each tip shows right
    /// above its button, in front of the panel.
    fn hover_action_tips(window: &mut gpui::VisualTestContext, tips: &PopupTips, body: ScreenRect) {
        let (translate, undo) = action_tips(window);
        for (selector, expected) in [
            ("dictation-action-translate-tip", translate),
            ("dictation-action-undo-tip", undo),
        ] {
            let (text, tip, element) = hover_tip(window, tips, selector, body);
            assert_eq!(text, expected, "{selector}");
            right_above(tip, element);
            assert!(
                element.y > body.y + body.height - 60.0 && tip.y > body.y,
                "{selector} in the bottom row, the tip over the panel: {tip:?} {element:?}"
            );
            window.simulate_mouse_move(
                gpui::point(gpui::px(200.0), gpui::px(60.0)),
                None,
                gpui::Modifiers::none(),
            );
            window.run_until_parked();
            assert_eq!(
                tips.shown(),
                None,
                "{selector}: gone as the pointer left it"
            );
            wait(window, 1000);
        }
    }

    #[gpui::test]
    fn in_a_review_the_translate_and_undo_buttons_get_their_tips(cx: &mut gpui::TestAppContext) {
        let (window, tips, body) =
            drawn_panel(Phase::Review { decoding: false }, Some(with_actions()), cx);
        hover_action_tips(window, &tips, body);
    }

    #[gpui::test]
    fn the_review_row_keeps_its_tips_over_a_redraw_that_changes_nothing(
        cx: &mut gpui::TestAppContext,
    ) {
        let (window, tips, body) =
            drawn_panel(Phase::Review { decoding: false }, Some(with_actions()), cx);
        window.update(|window, _| window.refresh());
        window.run_until_parked();
        hover_action_tips(window, &tips, body);

        let (at, _) = holder(window, "dictation-action-translate-tip", body);
        window.simulate_mouse_move(at, None, gpui::Modifiers::none());
        wait(window, 250);
        window.update(|window, _| window.refresh());
        window.run_until_parked();
        wait(window, 250);
        assert!(
            tips.shown().is_some(),
            "a redraw in the delay keeps the wait"
        );
    }

    #[gpui::test]
    fn the_tips_know_no_body_once_the_panel_closes(cx: &mut gpui::TestAppContext) {
        let (window, tips, body) = drawn_panel(Phase::Recording, None, cx);
        hover_tip(window, &tips, "dictation-panel-stop-tip", body);
        let model = window.update(|_, cx| {
            cx.global::<Panel>()
                .view
                .clone()
                .map(|view| view.read(cx).model.clone())
        });
        assert!(
            model.is_none(),
            "the rig keeps the view out of the panel's state"
        );
        window.update(|_, cx| {
            let shared = Arc::new(Shared::default());
            let model = DictationModel::new(shared.clone(), cx);
            sync(&model, &shared, cx);
        });
        assert_eq!(tips.shown(), None, "the panel closed: gone");
        let kept = window.update(|_, cx| cx.global::<Panel>().tips.clone());
        window.update(|_, cx| {
            kept.hover(
                toolcrab_ui::popup_tip::Tip {
                    id: "dictation-panel-stop-tip".into(),
                    text: "x".into(),
                    span: (0.0, 10.0),
                    extent: None,
                },
                true,
                cx,
            )
        });
        wait(window, 1000);
        assert_eq!(kept.shown(), None, "the kept tips know no body");
    }

    thread_local! {
        /// What [`sends`] answers on this thread; the system's own answer while `None`.
        pub(super) static SENDS: Cell<Option<bool>> = const { Cell::new(None) };
    }

    /// [`sends`] answers `sends` on this thread until the result is dropped.
    #[must_use]
    fn session_that_sends(sends: bool) -> impl Drop {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                SENDS.set(None);
            }
        }
        SENDS.set(Some(sends));
        Reset
    }

    thread_local! {
        /// What the panel asked its host for, oldest first.
        static ASKED: RefCell<Vec<String>> = RefCell::default();
    }

    fn ask(what: String) {
        ASKED.with(|asked| asked.borrow_mut().push(what));
    }

    /// [`drawn_panel`] over a host that keeps what it is asked for; the panel's own window is
    /// aside, so a new place opens none.
    fn listened_panel(
        phase: Phase,
        review: Option<Reviewed>,
        cx: &mut gpui::TestAppContext,
    ) -> &mut gpui::VisualTestContext {
        let (window, ..) = drawn_panel(phase, review, cx);
        window.update(|_, cx| {
            cx.set_global(host::Host {
                dispatch: |command, _| {
                    ask(match command.args.get("send") {
                        Some(send) => format!("{} send={send}", command.name),
                        None => command.name.to_string(),
                    });
                    true
                },
                store: |name, value, _| ask(format!("{name}={value}")),
                show_tool: |id, _| ask(format!("tool {id}")),
                show_settings: |page, _| ask(format!("settings {page}")),
                ..toolcrab_ui::testing::quiet_host()
            });
            cx.global_mut::<Panel>().aside = Some(Aside {
                at_ms: now_ms(),
                main_seen: false,
            });
        });
        window
    }

    fn view(window: &mut gpui::VisualTestContext) -> Entity<PanelView> {
        window.update(|window, _| window.root::<PanelView>().flatten().unwrap())
    }

    /// Clicks 2 and 3 of a row begun elsewhere, then a row of three clicks, on `selector`: only
    /// its click 1 asks the host, for `expected`.
    fn asks_once(
        window: &mut gpui::VisualTestContext,
        selector: &'static str,
        expected: &[String],
    ) {
        for (click_count, acts) in [(2, false), (3, false), (1, true), (2, false), (3, false)] {
            ASKED.take();
            click_at(middle(selector, window), click_count, window);
            window.run_until_parked();
            let expected = if acts { expected } else { &[] };
            assert_eq!(ASKED.take(), expected, "{selector}: click {click_count}");
        }
    }

    #[gpui::test]
    fn a_double_click_on_a_button_of_the_recording_row_counts_once(cx: &mut gpui::TestAppContext) {
        let window = listened_panel(Phase::Recording, None, cx);
        let after = |after: AfterStop| format!("{AFTER_STOP}={}", json!(after.as_config()));
        asks_once(window, "dictation-panel-pause-tip", &[PAUSE.into()]);
        asks_once(window, "dictation-panel-stop-tip", &[STOP.into()]);
        asks_once(window, "dictation-panel-cancel-tip", &[DISCARD.into()]);
        for (selector, choice) in [
            ("dictation-after-review-tip", AfterStop::Review),
            ("dictation-after-paste-tip", AfterStop::Paste),
        ] {
            asks_once(window, selector, &[after(choice)]);
        }

        let view = view(window);
        window.update(|_, cx| {
            let model = view.read(cx).model.clone();
            model.update(cx, |model, cx| {
                model.paused = true;
                cx.notify();
            });
        });
        window.run_until_parked();
        asks_once(window, "dictation-panel-pause-tip", &[RESUME.into()]);
    }

    #[gpui::test]
    fn a_double_click_on_an_answer_to_the_discard_question_counts_once(
        cx: &mut gpui::TestAppContext,
    ) {
        let window = listened_panel(Phase::Recording, None, cx);
        let view = view(window);
        window.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.confirming = true;
                cx.notify();
            })
        });
        window.run_until_parked();
        asks_once(window, "dictation-panel-delete", &[DISCARD.into()]);

        let keep = middle("dictation-panel-keep", window);
        for (click_count, confirming) in [(2, true), (3, true), (1, false), (2, false), (3, false)]
        {
            click_at(keep, click_count, window);
            window.run_until_parked();
            let now = window.update(|_, cx| view.read(cx).confirming);
            assert_eq!(now, confirming, "keep: click {click_count}");
        }
        assert_eq!(
            ASKED.take(),
            Vec::<String>::new(),
            "clicks 2 and 3 on Keep reach no button of the row that came back"
        );
    }

    /// The panel in review of "a", its field filled with `text`, over a host that keeps the text
    /// each command carries.
    fn panel_that_sends_text<'a>(
        text: &str,
        cx: &'a mut gpui::TestAppContext,
    ) -> &'a mut gpui::VisualTestContext {
        let review = reviewed(ReviewState::Open, true, Some(text));
        let window = listened_panel(Phase::Review { decoding: false }, Some(review), cx);
        window.update(|_, cx| {
            cx.global_mut::<host::Host>().dispatch = |command, _| {
                ask(format!("{} {}", command.name, command.args["text"]));
                true
            };
        });
        assert_eq!(field_text(window).as_deref(), Some(text), "filled");
        window
    }

    /// The text of review "a"'s field as every command of the panel takes it.
    fn field_text(window: &mut gpui::VisualTestContext) -> Option<String> {
        let view = view(window);
        window.update(|_, cx| view.read(cx).text("a", cx))
    }

    /// The text the field of the review draws.
    fn drawn_text(window: &mut gpui::VisualTestContext) -> String {
        let view = view(window);
        window.update(|_, cx| {
            let field = view.read(cx).field.as_ref().expect("a filled field");
            field.state.read(cx).value().to_string()
        })
    }

    /// The user makes the field hold `text`.
    fn type_text(window: &mut gpui::VisualTestContext, text: &str) {
        let view = view(window);
        window.update(|window, cx| {
            let state = view.read(cx).field.as_ref().unwrap().state.clone();
            state.update(cx, |input, cx| {
                input.set_value(text.to_string(), window, cx)
            });
            view.update(cx, |_, cx| cx.notify());
        });
        window.run_until_parked();
    }

    /// A snapshot changes the review the panel shows by `change`.
    fn arrives(window: &mut gpui::VisualTestContext, change: impl FnOnce(&mut Reviewed)) {
        let model = view(window).read_with(window, |view, _| view.model.clone());
        window.update(|_, cx| {
            model.update(cx, |model, cx| {
                change(model.review.as_mut().expect("a review"));
                cx.notify();
            })
        });
        window.run_until_parked();
    }

    #[gpui::test]
    fn an_edit_from_outside_reaches_the_untouched_field_and_what_it_sends(
        cx: &mut gpui::TestAppContext,
    ) {
        let window = panel_that_sends_text("old text", cx);
        arrives(window, |r| r.text = Some("new text".into()));
        for (selector, command) in [
            ("dictation-review-paste-tip", REVIEW_PASTE),
            ("dictation-review-copy-tip", REVIEW_COPY),
            ("dictation-review-close-tip", REVIEW_CLOSE),
        ] {
            ASKED.take();
            click_at(middle(selector, window), 1, window);
            window.run_until_parked();
            assert_eq!(
                ASKED.take(),
                [format!("{command} \"new text\"")],
                "{selector}: the edited text is sent, not the one before it"
            );
        }
        assert_eq!(drawn_text(window), "new text");
        arrives(window, |r| r.text = Some("newer text".into()));
        assert_eq!(drawn_text(window), "newer text", "the next edit too");
    }

    #[gpui::test]
    fn an_edit_from_outside_is_sent_before_the_panel_is_drawn_again(cx: &mut gpui::TestAppContext) {
        let window = panel_that_sends_text("old text", cx);
        let view = view(window);
        let sent = window.update(|_, cx| {
            let model = view.read(cx).model.clone();
            model.update(cx, |model, _| {
                model.review.as_mut().unwrap().text = Some("new text".into());
            });
            view.read(cx).text("a", cx)
        });
        assert_eq!(sent.as_deref(), Some("new text"));
    }

    #[gpui::test]
    fn an_edit_from_outside_never_replaces_what_the_user_typed(cx: &mut gpui::TestAppContext) {
        let window = panel_that_sends_text("old text", cx);
        type_text(window, "typed");
        arrives(window, |r| r.text = Some("new text".into()));
        assert_eq!(drawn_text(window), "typed");
        assert_eq!(field_text(window).as_deref(), Some("typed"), "sent too");
    }

    #[gpui::test]
    fn a_typed_text_once_saved_can_be_typed_back_and_follows_the_next_edit(
        cx: &mut gpui::TestAppContext,
    ) {
        let window = panel_that_sends_text("old text", cx);
        type_text(window, "typed");
        arrives(window, |r| {
            r.text = Some("typed".into());
            r.review.state = ReviewState::Failed(ReviewFailure::NotInFront);
        });
        type_text(window, "old text");
        assert_eq!(
            drawn_text(window),
            "old text",
            "typed back after a paste that saved and failed: not the saved text again"
        );
        type_text(window, "typed");
        arrives(window, |r| r.text = Some("new text".into()));
        assert_eq!(drawn_text(window), "new text", "nothing typed since saved");
    }

    #[gpui::test]
    fn an_edit_from_outside_waits_for_an_action_or_a_continuation_to_end(
        cx: &mut gpui::TestAppContext,
    ) {
        let window = panel_that_sends_text("old text", cx);
        let running = Running {
            id: "a".into(),
            action: "clean-up".into(),
            partial: String::new(),
            chain_left: 0,
            cancelling: false,
        };
        arrives(window, |r| {
            r.actions.running = Some(running);
            r.text = Some("new text".into());
        });
        assert_eq!(drawn_text(window), "old text", "an action runs");
        assert_eq!(field_text(window).as_deref(), Some("old text"));
        arrives(window, |r| r.actions.running = None);
        assert_eq!(drawn_text(window), "new text", "it ended without a text");

        arrives(window, |r| {
            r.review.state = ReviewState::Continuing;
            r.text = Some("newer text".into());
        });
        assert_eq!(drawn_text(window), "new text", "a continuation records");
        assert_eq!(field_text(window).as_deref(), Some("new text"));
        arrives(window, |r| r.review.state = ReviewState::Open);
        assert_eq!(drawn_text(window), "newer text", "it was cancelled");
    }

    #[gpui::test]
    fn a_double_click_on_a_button_of_the_review_counts_once(cx: &mut gpui::TestAppContext) {
        let _session = session_that_sends(true);
        let review = reviewed(ReviewState::Open, true, Some("the words"));
        let window = listened_panel(Phase::Review { decoding: false }, Some(review), cx);
        for (selector, command) in [
            ("dictation-review-close-tip", REVIEW_CLOSE.to_string()),
            ("dictation-review-continue-tip", REVIEW_CONTINUE.into()),
            (
                "dictation-review-paste-tip",
                format!("{REVIEW_PASTE} send=false"),
            ),
            ("dictation-review-copy-tip", REVIEW_COPY.into()),
            (
                "dictation-review-send-tip",
                format!("{REVIEW_PASTE} send=true"),
            ),
        ] {
            asks_once(window, selector, &[command]);
        }

        let size = middle("dictation-review-size-tip", window);
        for (click_count, tall) in [
            (2, false),
            (3, false),
            (1, true),
            (2, true),
            (3, true),
            (1, false),
            (2, false),
        ] {
            click_at(size, click_count, window);
            window.run_until_parked();
            let now = window.update(|_, cx| cx.global::<Panel>().tall);
            assert_eq!(now, tall, "size: click {click_count}");
        }
    }

    #[gpui::test]
    fn a_double_click_on_a_button_of_the_countdown_counts_once(cx: &mut gpui::TestAppContext) {
        let _session = session_that_sends(true);
        let until_ms = now_ms() + 60_000;
        let review = reviewed(ReviewState::Sending { until_ms }, true, Some("the words"));
        let window = listened_panel(Phase::Review { decoding: false }, Some(review), cx);
        for (selector, command) in [
            ("dictation-review-dont-send-tip", REVIEW_HOLD.to_string()),
            (
                "dictation-review-send-now-tip",
                format!("{REVIEW_PASTE} send=true"),
            ),
        ] {
            asks_once(window, selector, &[command]);
        }
    }

    #[gpui::test]
    fn the_countdown_buttons_are_drawn_only_where_the_session_sends(cx: &mut gpui::TestAppContext) {
        let until_ms = now_ms() + 60_000;
        for (sends, can_paste, drawn) in [
            (true, true, ["dont-send", "send-now"].as_slice()),
            (false, true, &["paste", "copy"]),
            (false, false, &["copy"]),
        ] {
            let _session = session_that_sends(sends);
            let review = reviewed(
                ReviewState::Sending { until_ms },
                can_paste,
                Some("the words"),
            );
            let window = listened_panel(Phase::Review { decoding: false }, Some(review), cx);
            for (button, selector) in [
                ("dont-send", "dictation-review-dont-send-tip"),
                ("send-now", "dictation-review-send-now-tip"),
                ("send", "dictation-review-send-tip"),
                ("paste", "dictation-review-paste-tip"),
                ("copy", "dictation-review-copy-tip"),
            ] {
                assert_eq!(
                    window.debug_bounds(selector).is_some(),
                    drawn.contains(&button),
                    "{button}: sends={sends} can_paste={can_paste}"
                );
            }
        }
    }

    #[gpui::test]
    fn a_double_click_on_a_button_of_the_note_counts_once(cx: &mut gpui::TestAppContext) {
        let note = Phase::Note {
            state: NoteState::Saved {
                until_ms: now_ms() + 60_000,
            },
            decoding: false,
        };
        let window = listened_panel(note, None, cx);
        let open = [NOTE_CLOSE.to_string(), format!("tool {ID}")];
        asks_once(window, "dictation-note-open-tip", &open);
        asks_once(window, "dictation-note-close-tip", &[NOTE_CLOSE.into()]);
    }

    #[gpui::test]
    fn a_double_click_on_the_automatic_actions_opens_or_closes_the_menu_once(
        cx: &mut gpui::TestAppContext,
    ) {
        let reviewing = Some(reviewed(ReviewState::Open, true, Some("the words")));
        for (phase, review, selector) in [
            (Phase::Recording, None, "dictation-panel-auto-tip"),
            (
                Phase::Review { decoding: false },
                reviewing,
                "dictation-review-auto-tip",
            ),
        ] {
            let window = listened_panel(phase, review, cx);
            let (width, height) = (REVIEW_WIDTH, SIZE.1 + 2.0 * AUTO_MENU_ROOM);
            window.simulate_resize(gpui::size(gpui::px(width as f32), gpui::px(height as f32)));
            window.run_until_parked();
            let mut open = false;
            for click_count in [2, 3, 1, 2, 3, 1, 2, 3, 1, 2] {
                click_at(middle(selector, window), click_count, window);
                window.run_until_parked();
                open ^= click_count == 1;
                assert_eq!(
                    window.update(|_, cx| cx.global::<Panel>().auto_open),
                    open,
                    "{selector}: click {click_count}"
                );
            }
        }
    }

    #[gpui::test]
    fn a_double_click_on_an_item_of_the_automatic_actions_counts_once(
        cx: &mut gpui::TestAppContext,
    ) {
        let review = reviewed(ReviewState::Open, true, Some("the words"));
        let window = listened_panel(Phase::Review { decoding: false }, Some(review), cx);
        let model = view(window).read_with(window, |view, _| view.model.clone());
        window.update(|_, cx| cx.set_global(super::super::contract::DictationUi(model.clone())));
        let summarize = crate::service::Action {
            id: "summarize".into(),
            name: "Summarize".into(),
            instruction: "Summarize it".into(),
            builtin: true,
            edited: false,
        };
        for (rewriter, asked) in [
            (
                RewriterState::Absent,
                format!("settings {}", toolcrab_text_service::MODULE_ID),
            ),
            (
                RewriterState::Ready,
                r#"dictation.auto_actions=["summarize"]"#.to_string(),
            ),
        ] {
            window.update(|_, cx| {
                model.update(cx, |model, cx| {
                    model.rewriter = rewriter;
                    model.actions = Rc::new(vec![summarize.clone()]);
                    cx.notify();
                })
            });
            window.run_until_parked();
            for (click_count, expected) in [(2, None), (3, None), (1, Some(&asked))] {
                let button = middle("dictation-review-auto-tip", window);
                click_at(button, 1, window);
                window.run_until_parked();
                assert!(
                    window.update(|_, cx| cx.global::<Panel>().auto_open),
                    "{rewriter:?}: the menu is open before click {click_count}"
                );
                ASKED.take();
                let item = button + gpui::point(gpui::px(0.0), gpui::px(32.0));
                click_at(item, click_count, window);
                window.run_until_parked();
                assert_eq!(
                    ASKED.take().first(),
                    expected,
                    "{rewriter:?}: click {click_count} on the item"
                );
            }
        }
    }
}
