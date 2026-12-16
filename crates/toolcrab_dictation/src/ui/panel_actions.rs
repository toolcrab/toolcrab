//! The text actions of the review panel (`panel::Phase::Review`): what its button row's left
//! group, the line over the row and the field show; the list's open row shows the same
//! (`logic::row_actions`). Pure; `panel` measures and paints both (`panel::action_group`).
//!
//! The left group holds one button per action (built-ins first) that fits the row beside the
//! paste buttons, the rest in one "More" menu, the Translate split button (its language and a
//! menu of the others), then Undo in a slot the fit always leaves free, so nothing moves when
//! it appears. While an action runs on the dictation the group is one
//! Cancel button; without the language model it is empty and a line over the row offers it.

use serde_json::json;
use toolcrab_core::Command;
use toolcrab_speech::languages::LANGUAGES;
use toolcrab_ui::{host, key};

use super::panel::{MAX_REVIEW_WIDTH, REVIEW_WIDTH, Reviewed, review_args};
use crate::DictationSettings;
use crate::commands::{ACTION_CANCEL, ACTION_RUN, REVIEW_CLOSE, UNDO};
use crate::service::actions::{AS_PROMPT, CLEAN_UP, SUMMARIZE, TRANSLATE};
use crate::service::rewrite::{source_language, tagged_language};
use crate::service::{ActionFailure, Dictation, RewriteError, RewriterState, Running, Snapshot};

/// Space between the buttons of the row and between its groups, in points (`gap_2`).
pub const GAP: f64 = 8.0;
/// The row's padding, left and right together, in points (`px_3`).
pub const ROW_PADDING: f64 = 24.0;
/// What a small button adds to its label's width: padding and border, in points.
pub const BUTTON_PAD: f64 = 18.0;
/// What the "More" button adds to its label for the menu's caret, in points.
pub const CARET: f64 = 18.0;
/// A small icon button, in points (`size_6`).
pub const ICON_BUTTON: f64 = 24.0;
/// A small button's icon, in points (`size_3p5`), and the gap after it (`gap_1`).
const SMALL_ICON: f64 = 14.0;
const ICON_GAP: f64 = 4.0;
/// The caret half of the Translate split button: a small icon button.
const SPLIT_CARET: f64 = ICON_BUTTON;
/// The Translate button without a target: icon and caret in one small button, in points.
pub const TRANSLATE_CHOOSE_WIDTH: f64 = BUTTON_PAD + SMALL_ICON + ICON_GAP + SMALL_ICON;
/// The widest an action button grows; a longer name is cut short (`is_cut`).
pub const MAX_ACTION_WIDTH: f64 = 160.0;

const CLEAN_UP_LABEL: &str = key!("dictation.panel.clean_up");
const AS_PROMPT_LABEL: &str = key!("dictation.panel.as_prompt");
const SUMMARIZE_LABEL: &str = key!("dictation.panel.summarize");
const TRANSLATE_LABEL: &str = key!("dictation.panel.translate");
/// The tooltip of the Translate button's main half; `%{language}` is the target's name.
pub const TRANSLATE_TOOLTIP: &str = key!("dictation.panel.translate_tooltip");
/// The tooltip of the Translate button's caret.
pub const TRANSLATE_CHOOSE_TOOLTIP: &str = key!("dictation.panel.translate_choose_tooltip");
/// The Translate menu's submenu of the languages that are not the user's own.
pub const TRANSLATE_OTHER: &str = key!("dictation.panel.translate_other");
/// The line over the row without the language model, and its button.
pub const GET_MODEL: &str = key!("dictation.panel.get_model");
pub const GET_MODEL_SETTINGS: &str = key!("dictation.panel.get_model_settings");

/// What `GET_MODEL`'s clicks do: open the settings page of the module that owns the text model,
/// with the dictation panel aside while a session runs (`panel::step_aside`).
pub fn open_text_settings(cx: &mut gpui::App) {
    host::show_settings(toolcrab_text_service::MODULE_ID, cx);
    super::panel::step_aside(cx);
}

/// A text action as the panel offers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    pub id: String,
    /// The user's name; a built-in one is labelled by `id` instead (`label`).
    pub name: String,
    pub builtin: bool,
}

/// The newest step `undo` takes back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoStep {
    /// The action whose result it undoes; `None`: an edit after one.
    pub action: Option<String>,
    /// `Dictation::versions` in all.
    pub depth: usize,
    /// When the step was made, unix ms.
    pub at: u64,
}

/// What changes the text of a reviewed dictation from outside the field: the newest step of its
/// versions; `None` without any.
pub type Stamp = Option<(usize, u64)>;

/// What a snapshot says of the text actions, for any dictation (`ReviewActions::of_dictation`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ActionsState {
    /// Every action, the built-in ones first.
    pub actions: Vec<Named>,
    pub rewriter: RewriterState,
    /// The action at work, on whichever dictation.
    pub running: Option<Running>,
    pub failure: Option<ActionFailure>,
}

impl ActionsState {
    pub fn of(snapshot: &Snapshot) -> Self {
        Self {
            actions: snapshot
                .actions
                .iter()
                .map(|a| Named {
                    id: a.id.clone(),
                    name: a.name.clone(),
                    builtin: a.builtin,
                })
                .collect(),
            rewriter: snapshot.rewriter,
            running: snapshot.action.clone(),
            failure: snapshot.action_failure.clone(),
        }
    }
}

/// The text actions of one dictation: the one in review, or an open row of the list.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReviewActions {
    /// The actions that are buttons or go into "More": every action but `TRANSLATE`, the
    /// built-in ones first.
    pub actions: Vec<Named>,
    /// The service offers `TRANSLATE`: the Translate button shows.
    pub translate: bool,
    /// The language of the dictation's text (`rewrite::source_language`); `None` when the
    /// dictation is not known.
    pub source: Option<String>,
    /// The language the dictation's text is tagged with (`rewrite::tagged_language`), whether
    /// or not the text matches it; `None` when the dictation is not known.
    pub tagged: Option<String>,
    pub rewriter: RewriterState,
    /// The action at work on this dictation.
    pub running: Option<Running>,
    /// An action is at work on another dictation, so none starts here.
    pub busy_elsewhere: bool,
    /// Why the last action on this dictation gave no text, until the next run.
    pub failure: Option<RewriteError>,
    pub undo: Option<UndoStep>,
}

impl ReviewActions {
    /// The text actions of `snapshot` for dictation `id`.
    pub fn of(snapshot: &Snapshot, id: &str) -> Self {
        let dictation = snapshot.dictations.iter().find(|d| d.id == id);
        Self::of_dictation(&ActionsState::of(snapshot), id, dictation)
    }

    /// The text actions of `state` for dictation `id`, `dictation` when it is known.
    pub fn of_dictation(state: &ActionsState, id: &str, dictation: Option<&Dictation>) -> Self {
        let ours = |of: &str| of == id;
        let undo = dictation.and_then(|d| {
            let top = d.versions.last()?;
            Some(UndoStep {
                action: top.action.clone(),
                depth: d.versions.len(),
                at: top.at,
            })
        });
        Self {
            actions: state
                .actions
                .iter()
                .filter(|a| a.id != TRANSLATE)
                .cloned()
                .collect(),
            translate: state.actions.iter().any(|a| a.id == TRANSLATE),
            source: dictation.and_then(source_language).map(Into::into),
            tagged: dictation.and_then(tagged_language).map(Into::into),
            rewriter: state.rewriter,
            running: state.running.clone().filter(|r| ours(&r.id)),
            busy_elsewhere: state.running.as_ref().is_some_and(|r| !ours(&r.id)),
            failure: state
                .failure
                .as_ref()
                .filter(|f| ours(&f.id))
                .map(|f| f.error.clone()),
            undo,
        }
    }

    pub fn stamp(&self) -> Stamp {
        self.undo.as_ref().map(|u| (u.depth, u.at))
    }

    /// An action runs on this dictation.
    pub fn acting(&self) -> bool {
        self.running.is_some()
    }

    fn named(&self, id: &str) -> Label {
        self.actions
            .iter()
            .find(|a| a.id == id)
            .map_or_else(|| builtin_label(id), label)
    }
}

/// How an action is labelled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Label {
    Key(&'static str),
    Name(String),
}

impl Label {
    pub fn text(&self) -> String {
        match self {
            Self::Key(key) => toolcrab_ui::t!(key),
            Self::Name(name) => name.clone(),
        }
    }
}

/// The label of `action`: a built-in one's translated by its id, the user's own name.
pub fn label(action: &Named) -> Label {
    match action.builtin {
        true => builtin_label(&action.id),
        false => Label::Name(action.name.clone()),
    }
}

fn builtin_label(id: &str) -> Label {
    match id {
        CLEAN_UP => Label::Key(CLEAN_UP_LABEL),
        AS_PROMPT => Label::Key(AS_PROMPT_LABEL),
        SUMMARIZE => Label::Key(SUMMARIZE_LABEL),
        TRANSLATE => Label::Key(TRANSLATE_LABEL),
        other => Label::Name(other.to_string()),
    }
}

/// The Translate button of a dictation whose text is in `source` (tagged `tagged`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Translate {
    /// The language a click translates into; `None`: the click opens the menu.
    pub target: Option<String>,
    /// The menu's first group: the dictation languages other than `source`, in the setting's order.
    pub own: Vec<String>,
    /// The submenu: every other offered language but `source`, in `LANGUAGES` order.
    pub other: Vec<String>,
}

/// The Translate button of a dictation whose text is in `source` and tagged `tagged` (see
/// `ReviewActions`), under `settings`: the default target leaves the language `source`, else
/// `tagged`; the menu leaves out `source` only.
pub fn translate(
    source: Option<&str>,
    tagged: Option<&str>,
    settings: &DictationSettings,
) -> Translate {
    let own: Vec<String> = settings
        .languages()
        .into_iter()
        .map(|code| code.0)
        .filter(|code| Some(code.as_str()) != source)
        .collect();
    let other = LANGUAGES
        .iter()
        .map(|language| language.code)
        .filter(|code| Some(*code) != source && !own.iter().any(|o| o == code))
        .map(String::from)
        .collect();
    Translate {
        target: settings
            .translate_target(source.or(tagged))
            .filter(|target| Some(target.as_str()) != source),
        own,
        other,
    }
}

/// Whether picking `picked` in the menu of `translate` makes it the language Translate targets
/// (`translate_to`): not when it is the button's target already, then the pick only translates.
pub fn stores_target(translate: &Translate, picked: &str) -> bool {
    translate.target.as_deref() != Some(picked)
}

/// The label of the Translate button: the target's `code` in upper case.
pub fn translate_label(code: &str) -> String {
    code.to_uppercase()
}

/// The width of the Translate button whose label is `label` wide (`None`: without a target, one
/// button that opens the menu): the main half with its icon, then the caret half.
pub fn translate_width(label: Option<f64>) -> f64 {
    match label {
        Some(text) => BUTTON_PAD + SMALL_ICON + ICON_GAP + text + SPLIT_CARET,
        None => TRANSLATE_CHOOSE_WIDTH,
    }
}

/// The width of a small button with a label `text` wide, cut at `MAX_ACTION_WIDTH`.
pub fn button_width(text: f64) -> f64 {
    (text + BUTTON_PAD).min(MAX_ACTION_WIDTH)
}

/// Whether the label of an action button, `text` wide, is cut short, so its tooltip gives the
/// whole name; a label shown whole has none.
pub fn is_cut(text: f64) -> bool {
    text + BUTTON_PAD > MAX_ACTION_WIDTH
}

/// What the Translate button `translate` wide takes beside the others: itself and a gap; 0 for
/// none (`translate` is 0).
pub fn translate_room(translate: f64) -> f64 {
    if translate > 0.0 {
        translate + GAP
    } else {
        0.0
    }
}

/// The room of the left group: the row `width` wide less its padding, the right group of
/// buttons `right` wide, the gap between the groups, Undo's slot and the Translate button
/// `translate` wide (0: none).
pub fn left_room(width: f64, right: &[f64], translate: f64) -> f64 {
    beside_undo(width - ROW_PADDING - spread(right) - GAP - translate_room(translate))
}

/// The review panel's width in whole points for the action buttons `widths`, the first
/// `builtins` of them built in, "More" `more` wide and the widest right group `right`: room
/// for the built-in ones, Undo's slot, `right` and the Translate button `translate` wide (0:
/// none), and for "More" too when the user's own do not all fit; at least `REVIEW_WIDTH`, at
/// most `MAX_REVIEW_WIDTH`.
pub fn review_width(
    widths: &[f64],
    builtins: usize,
    more: f64,
    right: &[f64],
    translate: f64,
) -> f64 {
    let (built_in, own) = widths.split_at(builtins.min(widths.len()));
    let left = match (built_in.is_empty(), own.is_empty()) {
        (_, true) => spread(built_in),
        (true, false) => spread(own).min(more),
        (false, false) => spread(widths).min(spread(built_in) + GAP + more),
    };
    let needed =
        ROW_PADDING + left + translate_room(translate) + ICON_BUTTON + GAP + GAP + spread(right);
    needed.ceil().clamp(REVIEW_WIDTH, MAX_REVIEW_WIDTH)
}

/// The room for the action buttons and "More" in a group `width` wide, Undo's slot left free.
pub fn beside_undo(width: f64) -> f64 {
    width - (ICON_BUTTON + GAP)
}

/// Buttons `widths` side by side with `GAP` between them.
pub fn spread(widths: &[f64]) -> f64 {
    widths.iter().sum::<f64>() + GAP * widths.len().saturating_sub(1) as f64
}

/// How many of the action buttons `widths` show in `room`: all when all fit, else as many as
/// fit beside the "More" button `more` wide, which takes the rest; at least none.
pub fn fitting(widths: &[f64], more: f64, room: f64) -> usize {
    if spread(widths) <= room {
        return widths.len();
    }
    let with_more = |n: usize| match n {
        0 => more,
        n => spread(&widths[..n]) + GAP + more,
    };
    (1..widths.len())
        .rev()
        .find(|&n| with_more(n) <= room)
        .unwrap_or(0)
}

/// The left group of the row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Left {
    /// Without the language model: nothing (`GET_MODEL` says why).
    Empty,
    Actions {
        /// The first `shown` actions are buttons; the rest go into "More".
        shown: usize,
        more: bool,
        /// The Translate button shows after "More".
        translate: bool,
        /// They and the Translate button take a click: the text is final, nothing is pasted and no action runs.
        enabled: bool,
        undo: Option<UndoButton>,
    },
    /// An action runs on this dictation: one Cancel button, disabled once `cancelling`.
    Running { action: Label, cancelling: bool },
}

/// Undo after the actions, there while the dictation has versions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoButton {
    /// The action it takes back; `None`: an edit after one.
    pub action: Option<Label>,
    pub enabled: bool,
}

/// The left group for `actions` with the field holding `field` (`None` before it is filled),
/// a paste (or a continuation) under way or not, and `fit` action buttons fitting (`fitting`).
pub fn left(actions: &ReviewActions, field: Option<&str>, pasting: bool, fit: usize) -> Left {
    if let Some(running) = &actions.running {
        return Left::Running {
            action: actions.named(&running.action),
            cancelling: running.cancelling,
        };
    }
    if actions.rewriter == RewriterState::Absent {
        return Left::Empty;
    }
    let ready = field.is_some_and(|f| !f.trim().is_empty()) && !pasting;
    let shown = fit.min(actions.actions.len());
    Left::Actions {
        shown,
        more: shown < actions.actions.len(),
        translate: actions.translate,
        enabled: ready && !actions.busy_elsewhere,
        undo: actions.undo.as_ref().map(|step| UndoButton {
            action: step.action.as_deref().map(|id| actions.named(id)),
            enabled: ready,
        }),
    }
}

/// The line over the row about the actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionLine {
    /// `GET_MODEL` with a button to the Settings page.
    GetModel,
    /// The last action gave no text (`commands::action_failure_text`).
    Failed(RewriteError),
}

/// The line for `actions`; `None` while one runs or after a cancel.
pub fn action_line(actions: &ReviewActions) -> Option<ActionLine> {
    if actions.acting() {
        return None;
    }
    if actions.rewriter == RewriterState::Absent {
        return Some(ActionLine::GetModel);
    }
    actions
        .failure
        .clone()
        .filter(|error| *error != RewriteError::Cancelled)
        .map(ActionLine::Failed)
}

/// What the review field shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldShows {
    /// The text, to edit.
    Field,
    /// The answer of the action at work so far, read-only.
    Answer(String),
    /// The text before the action, read-only and muted, until its answer starts.
    Waiting,
}

pub fn field_shows(actions: &ReviewActions) -> FieldShows {
    match &actions.running {
        None => FieldShows::Field,
        Some(r) if r.partial.trim().is_empty() => FieldShows::Waiting,
        Some(r) => FieldShows::Answer(r.partial.clone()),
    }
}

/// Whether the field, filled at `filled`, takes the dictation's text again: an action or an
/// undo changed it, and no action runs.
pub fn refills(filled: Stamp, reviewed: &Reviewed) -> bool {
    reviewed.text.is_some() && refreshed(filled, &reviewed.actions)
}

/// Whether a copy of the text taken at `taken` is stale: an action or an undo changed it since,
/// and no action runs.
pub fn refreshed(taken: Stamp, actions: &ReviewActions) -> bool {
    !actions.acting() && taken != actions.stamp()
}

/// The command that runs `action` on dictation `id` with the field's `field`, saved first.
pub fn run_command(id: &str, action: &str, field: Option<&str>) -> Command {
    let mut args = review_args(id, field, None);
    args["actions"] = json!([action]);
    Command::new(ACTION_RUN, args)
}

/// The command that translates dictation `id` into `to` with the field's `field`, saved first.
pub fn translate_command(id: &str, to: &str, field: Option<&str>) -> Command {
    let mut command = run_command(id, TRANSLATE, field);
    command.args["to"] = json!(to);
    command
}

pub fn undo_command(id: &str) -> Command {
    Command::new(UNDO, json!({ "id": id }))
}

pub fn cancel_command() -> Command {
    Command::new(ACTION_CANCEL, json!({}))
}

/// The commands that close review `id` with the field's `text`: while an action runs on it
/// the action is cancelled first and the field, which shows its answer, is not saved.
pub fn close_commands(id: &str, text: Option<&str>, acting: bool) -> Vec<Command> {
    let close = |text| Command::new(REVIEW_CLOSE, review_args(id, text, None));
    match acting {
        true => vec![cancel_command(), close(None)],
        false => vec![close(text)],
    }
}

#[cfg(test)]
mod tests {
    use gpui::Global;
    use toolcrab_ui::host::Host;
    use toolcrab_ui::testing::quiet_host;

    use super::*;
    use crate::service::{ActionFailure, Dictation, Review, ReviewState, State, Version};

    /// The settings pages the test host opened, in order.
    #[derive(Default)]
    struct Opened(Vec<&'static str>);

    impl Global for Opened {}

    #[gpui::test]
    fn get_the_model_opens_the_text_module_s_page(cx: &mut gpui::TestAppContext) {
        let host = Host {
            show_settings: |page, cx| cx.default_global::<Opened>().0.push(page),
            ..quiet_host()
        };
        cx.update(|cx| {
            cx.set_global(host);
            open_text_settings(cx);
            assert_eq!(cx.global::<Opened>().0, [toolcrab_text_service::MODULE_ID]);
        });
    }

    fn own(n: usize) -> Vec<Named> {
        let builtins = [CLEAN_UP, AS_PROMPT, SUMMARIZE].map(|id| Named {
            id: id.into(),
            name: id.into(),
            builtin: true,
        });
        let mine = (0..n).map(|i| Named {
            id: format!("own-{i}"),
            name: format!("Mine {i}"),
            builtin: false,
        });
        builtins.into_iter().chain(mine).collect()
    }

    fn ready(n: usize) -> ReviewActions {
        ReviewActions {
            actions: own(n),
            rewriter: RewriterState::Ready,
            ..ReviewActions::default()
        }
    }

    fn running(action: &str, partial: &str, cancelling: bool) -> Running {
        Running {
            id: "d".into(),
            action: action.into(),
            partial: partial.into(),
            chain_left: 0,
            cancelling,
        }
    }

    fn step(action: Option<&str>, depth: usize) -> UndoStep {
        UndoStep {
            action: action.map(Into::into),
            depth,
            at: depth as u64 * 10,
        }
    }

    #[test]
    fn the_buttons_that_fit_show_and_the_rest_go_into_more() {
        let three = [70.0, 90.0, 85.0];
        let all = spread(&three);
        assert_eq!(all, 261.0);
        assert_eq!(fitting(&[], 50.0, 0.0), 0, "no actions");
        assert_eq!(
            fitting(&three, 50.0, all),
            3,
            "exactly fitting needs no More"
        );
        assert_eq!(fitting(&three, 50.0, all + 100.0), 3);
        assert_eq!(
            fitting(&three, 50.0, all - 0.5),
            2,
            "one too many: the last goes into More"
        );
        assert!(70.0 + 90.0 + GAP + GAP + 50.0 <= all - 0.5);
        assert_eq!(
            fitting(&three, 60.0, 70.0 + GAP + 90.0 + GAP + 60.0),
            2,
            "two and More exactly"
        );
        assert_eq!(fitting(&three, 60.0, 70.0 + GAP + 90.0 + GAP + 59.0), 1);
        assert_eq!(fitting(&three, 60.0, 70.0 + GAP + 60.0), 1);
        assert_eq!(fitting(&three, 60.0, 60.0), 0, "only More");
        assert_eq!(fitting(&three, 60.0, 10.0), 0, "not even More: still More");
    }

    #[test]
    fn twenty_own_actions_keep_the_built_ins_in_the_row_and_the_rest_in_more() {
        let mut widths = vec![70.0, 90.0, 85.0];
        widths.extend((0..20).map(|_| button_width(60.0)));
        let room = left_room(REVIEW_WIDTH, &[113.0, 56.0, 52.0], 0.0);
        let fit = fitting(&widths, 60.0, room);
        assert_eq!(fit, 2, "{room}");
        let left = left(&ready(20), Some("t"), false, fit);
        assert_eq!(
            left,
            Left::Actions {
                shown: 2,
                more: true,
                translate: false,
                enabled: true,
                undo: None
            }
        );
        let wide = left_room(REVIEW_WIDTH, &[52.0], 0.0);
        let fit = fitting(&widths, 60.0, wide);
        assert_eq!(
            fit, 4,
            "a session that only copies has room for more: {wide}"
        );
    }

    #[test]
    fn a_long_name_is_cut_at_the_widest_button_and_still_fits_its_turn() {
        assert_eq!(button_width(40.0), 58.0);
        assert_eq!(
            button_width(MAX_ACTION_WIDTH - BUTTON_PAD),
            MAX_ACTION_WIDTH
        );
        let forty = button_width(40.0 * 8.0);
        assert_eq!(forty, MAX_ACTION_WIDTH, "40 characters");
        assert!(!is_cut(40.0), "a short name has no tooltip");
        assert!(!is_cut(MAX_ACTION_WIDTH - BUTTON_PAD), "it fits exactly");
        assert!(is_cut(MAX_ACTION_WIDTH - BUTTON_PAD + 0.5));
        assert!(is_cut(40.0 * 8.0));
        let widths = [70.0, forty, 85.0];
        let room = 70.0 + GAP + MAX_ACTION_WIDTH + GAP + 60.0;
        assert_eq!(fitting(&widths, 60.0, room), 2);
        assert_eq!(
            fitting(&widths, 60.0, room - 1.0),
            1,
            "the long one goes too"
        );
    }

    #[test]
    fn the_room_leaves_undo_its_slot_beside_the_right_group() {
        let right = [113.0, 56.0, 52.0];
        let expected = REVIEW_WIDTH - ROW_PADDING - (221.0 + 2.0 * GAP) - GAP - ICON_BUTTON - GAP;
        assert_eq!(left_room(REVIEW_WIDTH, &right, 0.0), expected);
        assert_eq!(
            left_room(REVIEW_WIDTH, &[], 0.0),
            REVIEW_WIDTH - ROW_PADDING - GAP - ICON_BUTTON - GAP
        );
    }

    /// Button widths of the English labels in the system font: Clean up, As a prompt,
    /// Summarize; "More"; Paste and send, Paste, Copy.
    const EN_BUILTINS: [f64; 3] = [75.0, 97.0, 90.0];
    const EN_MORE: f64 = 34.0 + BUTTON_PAD + CARET;
    const EN_RIGHT: [f64; 3] = [117.0, 54.0, 52.0];

    fn with_own(builtins: &[f64], own: usize, width: f64) -> Vec<f64> {
        let mut widths = builtins.to_vec();
        widths.extend(std::iter::repeat_n(width, own));
        widths
    }

    #[test]
    fn the_review_widens_until_the_built_ins_fit_beside_the_right_group() {
        assert!(
            fitting(
                &EN_BUILTINS,
                EN_MORE,
                left_room(REVIEW_WIDTH, &EN_RIGHT, 0.0)
            ) < 3,
            "at the old width As a prompt and Summarize went into More"
        );
        let width = review_width(&EN_BUILTINS, 3, EN_MORE, &EN_RIGHT, 0.0);
        assert_eq!(width, 581.0);
        let room = left_room(width, &EN_RIGHT, 0.0);
        assert_eq!(fitting(&EN_BUILTINS, EN_MORE, room), 3, "no More");
        assert_eq!(
            fitting(&EN_BUILTINS, EN_MORE, room - 1.0),
            2,
            "not a point to spare"
        );
    }

    #[test]
    fn own_actions_that_do_not_fit_go_into_more_beside_every_built_in() {
        let widths = with_own(&EN_BUILTINS, 20, button_width(60.0));
        let width = review_width(&widths, 3, EN_MORE, &EN_RIGHT, 0.0);
        assert_eq!(width, 659.0, "the built-ins and More");
        let fit = fitting(&widths, EN_MORE, left_room(width, &EN_RIGHT, 0.0));
        assert_eq!(fit, 3);
        assert_eq!(
            left(&ready(20), Some("t"), false, fit),
            Left::Actions {
                shown: 3,
                more: true,
                translate: false,
                enabled: true,
                undo: None
            }
        );
        let one = with_own(&EN_BUILTINS, 1, 40.0);
        let width = review_width(&one, 3, EN_MORE, &EN_RIGHT, 0.0);
        assert_eq!(
            fitting(&one, EN_MORE, left_room(width, &EN_RIGHT, 0.0)),
            4,
            "one own action narrower than More shows as a button"
        );
        assert_eq!(width, 581.0 + GAP + 40.0);
    }

    #[test]
    fn without_actions_or_with_a_short_row_the_review_keeps_its_least_width() {
        assert_eq!(review_width(&[], 0, EN_MORE, &EN_RIGHT, 0.0), REVIEW_WIDTH);
        assert_eq!(review_width(&[], 0, EN_MORE, &[], 0.0), REVIEW_WIDTH);
        assert_eq!(
            review_width(&EN_BUILTINS, 3, EN_MORE, &[52.0], 0.0),
            REVIEW_WIDTH,
            "a session that only copies fits at 560"
        );
        let own_only = with_own(&[], 5, 80.0);
        let width = review_width(&own_only, 0, EN_MORE, &EN_RIGHT, 0.0);
        assert_eq!(width, REVIEW_WIDTH, "only More is needed");
        assert!(fitting(&own_only, EN_MORE, left_room(width, &EN_RIGHT, 0.0)) < 5);
    }

    #[test]
    fn long_labels_stop_at_the_widest_review_and_fall_back_to_more() {
        let long = [MAX_ACTION_WIDTH; 3];
        let right = [180.0, 120.0, 110.0];
        let width = review_width(&long, 3, 90.0, &right, 0.0);
        assert_eq!(width, MAX_REVIEW_WIDTH);
        let fit = fitting(&long, 90.0, left_room(width, &right, 0.0));
        assert_eq!(fit, 1, "the rest under More");
        // Russian, with an own action: Почистить, Как промпт, Кратко; Ещё; the right group.
        let ru = with_own(&[90.0, 97.0, 66.0], 1, 80.0);
        let ru_more = 28.0 + BUTTON_PAD + CARET;
        let ru_right = [164.0, 80.0, 98.0];
        assert_eq!(review_width(&ru[..3], 3, ru_more, &ru_right, 0.0), 691.0);
        let width = review_width(&ru, 3, ru_more, &ru_right, 0.0);
        assert_eq!(width, MAX_REVIEW_WIDTH, "763 wanted");
        assert_eq!(fitting(&ru, ru_more, left_room(width, &ru_right, 0.0)), 2);
    }

    #[test]
    fn the_width_holds_through_the_countdown_and_a_running_action() {
        let normal = [117.0, 54.0, 52.0];
        let countdown = [89.0, 82.0];
        assert!(spread(&countdown) < spread(&normal));
        let widest = review_width(&EN_BUILTINS, 3, EN_MORE, &normal, 0.0);
        assert!(
            review_width(&EN_BUILTINS, 3, EN_MORE, &countdown, 0.0) <= widest,
            "fitted beside the widest group, the countdown's fits too"
        );
        let mut busy = ready(0);
        busy.running = Some(running(CLEAN_UP, "", false));
        assert!(matches!(
            left(&busy, Some("t"), false, 3),
            Left::Running { .. }
        ));
        assert_eq!(
            busy.actions,
            ready(0).actions,
            "the width is of the actions, not of what runs"
        );
    }

    #[test]
    fn built_ins_are_labelled_by_id_and_the_users_by_name() {
        let all = own(1);
        assert_eq!(label(&all[0]), Label::Key(CLEAN_UP_LABEL));
        assert_eq!(label(&all[1]), Label::Key(AS_PROMPT_LABEL));
        assert_eq!(label(&all[2]), Label::Key(SUMMARIZE_LABEL));
        assert_eq!(label(&all[3]), Label::Name("Mine 0".into()));
        let translate = Named {
            id: TRANSLATE.into(),
            name: TRANSLATE.into(),
            builtin: true,
        };
        assert_eq!(label(&translate), Label::Key(TRANSLATE_LABEL));
        assert_eq!(Label::Key(CLEAN_UP_LABEL).text(), "Clean up");
        let forty = "x".repeat(40);
        let named = Named {
            id: "own-x".into(),
            name: forty.clone(),
            builtin: false,
        };
        assert_eq!(
            label(&named).text(),
            forty,
            "the whole name; the button cuts it"
        );
    }

    #[test]
    fn the_actions_take_a_click_only_with_a_final_text_and_nothing_under_way() {
        let actions = ready(0);
        let enabled = |field, pasting| match left(&actions, field, pasting, 3) {
            Left::Actions { enabled, .. } => enabled,
            other => panic!("{other:?}"),
        };
        assert!(enabled(Some("words"), false));
        assert!(!enabled(None, false), "still decoding: no text yet");
        assert!(!enabled(Some("  "), false), "a blank field");
        assert!(!enabled(Some("words"), true), "a paste under way");
        let elsewhere = ReviewActions {
            busy_elsewhere: true,
            ..ready(0)
        };
        assert!(matches!(
            left(&elsewhere, Some("w"), false, 3),
            Left::Actions { enabled: false, .. }
        ));
    }

    #[test]
    fn a_running_action_is_one_cancel_button_with_its_name() {
        let mut actions = ready(1);
        actions.running = Some(running("own-0", "", false));
        actions.undo = Some(step(Some(CLEAN_UP), 1));
        assert_eq!(
            left(&actions, Some("w"), false, 4),
            Left::Running {
                action: Label::Name("Mine 0".into()),
                cancelling: false
            },
            "no undo while it runs"
        );
        actions.running = Some(running(CLEAN_UP, "Cle", true));
        assert_eq!(
            left(&actions, Some("w"), false, 4),
            Left::Running {
                action: Label::Key(CLEAN_UP_LABEL),
                cancelling: true
            }
        );
        actions.running = Some(running("gone", "", false));
        assert!(
            matches!(left(&actions, Some("w"), false, 4), Left::Running { action: Label::Name(n), .. } if n == "gone"),
            "an action deleted meanwhile keeps a label"
        );
    }

    #[test]
    fn without_the_language_model_there_are_no_buttons_but_a_line_to_get_it() {
        let absent = ReviewActions {
            actions: own(2),
            ..ReviewActions::default()
        };
        assert_eq!(absent.rewriter, RewriterState::Absent);
        assert_eq!(left(&absent, Some("w"), false, 5), Left::Empty);
        assert_eq!(left(&absent, None, false, 5), Left::Empty, "decoding too");
        assert_eq!(action_line(&absent), Some(ActionLine::GetModel));
        assert_eq!(action_line(&ready(2)), None);
    }

    #[test]
    fn a_failure_is_one_line_until_the_next_run_and_a_cancel_none() {
        let mut actions = ready(0);
        actions.failure = Some(RewriteError::TooLong);
        assert_eq!(
            action_line(&actions),
            Some(ActionLine::Failed(RewriteError::TooLong))
        );
        actions.running = Some(running(CLEAN_UP, "", false));
        assert_eq!(action_line(&actions), None, "gone once one runs");
        actions.running = None;
        actions.failure = Some(RewriteError::Cancelled);
        assert_eq!(action_line(&actions), None);
    }

    #[test]
    fn undo_follows_the_versions_and_names_the_step_it_takes_back() {
        let mut actions = ready(0);
        let undo = |actions: &ReviewActions, field| match left(actions, field, false, 3) {
            Left::Actions { undo, .. } => undo,
            other => panic!("{other:?}"),
        };
        assert_eq!(undo(&actions, Some("w")), None, "no versions");
        actions.undo = Some(step(Some(SUMMARIZE), 1));
        assert_eq!(
            undo(&actions, Some("w")),
            Some(UndoButton {
                action: Some(Label::Key(SUMMARIZE_LABEL)),
                enabled: true
            })
        );
        actions.undo = Some(step(None, 2));
        assert_eq!(
            undo(&actions, Some("w")),
            Some(UndoButton {
                action: None,
                enabled: true
            }),
            "an edit after an action"
        );
        assert!(!undo(&actions, Some(" ")).unwrap().enabled);
        actions.busy_elsewhere = true;
        assert!(
            undo(&actions, Some("w")).unwrap().enabled,
            "an action on another dictation does not stop this undo"
        );
    }

    #[test]
    fn the_field_shows_the_answer_growing_and_the_old_text_until_it_starts() {
        let mut actions = ready(0);
        assert_eq!(field_shows(&actions), FieldShows::Field);
        actions.running = Some(running(CLEAN_UP, " ", false));
        assert_eq!(field_shows(&actions), FieldShows::Waiting);
        actions.running = Some(running(CLEAN_UP, "Hel", false));
        assert_eq!(field_shows(&actions), FieldShows::Answer("Hel".into()));
        actions.running = Some(running(CLEAN_UP, "Hello", true));
        assert_eq!(field_shows(&actions), FieldShows::Answer("Hello".into()));
    }

    fn reviewed(actions: ReviewActions, text: Option<&str>) -> Reviewed {
        Reviewed {
            review: Review {
                id: "d".into(),
                app: None,
                can_paste: true,
                state: ReviewState::Open,
            },
            text: text.map(Into::into),
            actions,
            audio: true,
        }
    }

    #[test]
    fn the_field_takes_the_text_again_after_an_action_or_an_undo_only() {
        let none = reviewed(ready(0), Some("t"));
        assert!(!refills(None, &none), "nothing changed");
        let mut one = ready(0);
        one.undo = Some(step(Some(CLEAN_UP), 1));
        let after = reviewed(one.clone(), Some("Clean."));
        assert!(refills(None, &after), "the action's result");
        assert!(!refills(after.actions.stamp(), &after), "once");
        let mut two = one.clone();
        two.undo = Some(step(Some(SUMMARIZE), 2));
        assert!(refills(
            after.actions.stamp(),
            &reviewed(two.clone(), Some("S."))
        ));
        assert!(refills(two.stamp(), &after), "an undo back to one version");
        assert!(
            refills(after.actions.stamp(), &none),
            "an undo back to the original"
        );
        let mut busy = two.clone();
        busy.running = Some(running(CLEAN_UP, "x", false));
        assert!(
            !refills(after.actions.stamp(), &reviewed(busy, Some("S."))),
            "not while a chain runs"
        );
        assert!(!refills(None, &reviewed(one, None)), "no text");
    }

    #[test]
    fn the_snapshot_gives_this_dictations_run_failure_and_undo_only() {
        let mut d: Dictation = crate::service::dictation::tests::in_state(State::Done);
        d.id = "d".into();
        let mut snapshot = Snapshot {
            rewriter: RewriterState::Ready,
            dictations: vec![d.clone()],
            ..Snapshot::default()
        };
        let plain = ReviewActions::of(&snapshot, "d");
        assert_eq!((plain.stamp(), plain.undo), (None, None));
        d.versions = vec![
            Version {
                text: "Was.".into(),
                edited_at: None,
                lang: None,
                action: Some(CLEAN_UP.into()),
                at: 5,
            },
            Version {
                text: "Then.".into(),
                edited_at: Some(5),
                lang: None,
                action: None,
                at: 9,
            },
        ];
        snapshot.dictations = vec![d];
        snapshot.action = Some(running(CLEAN_UP, "p", false));
        snapshot.action_failure = Some(ActionFailure {
            id: "d".into(),
            action: CLEAN_UP.into(),
            error: RewriteError::Empty,
        });
        let ours = ReviewActions::of(&snapshot, "d");
        assert_eq!(
            ours.undo,
            Some(UndoStep {
                action: None,
                depth: 2,
                at: 9
            })
        );
        assert_eq!(ours.stamp(), Some((2, 9)));
        assert!(ours.acting() && !ours.busy_elsewhere);
        assert_eq!(ours.failure, Some(RewriteError::Empty));
        let other = ReviewActions::of(&snapshot, "e");
        assert!(!other.acting() && other.busy_elsewhere);
        assert_eq!((other.failure, other.undo), (None, None));
    }

    #[test]
    fn an_action_runs_on_the_fields_text_and_a_close_cancels_it_first() {
        let run = run_command("d", CLEAN_UP, Some("typed"));
        assert_eq!(run.name, ACTION_RUN);
        assert_eq!(
            run.args,
            json!({ "id": "d", "actions": [CLEAN_UP], "text": "typed" })
        );
        let blank = run_command("d", CLEAN_UP, Some(" "));
        assert_eq!(blank.args, json!({ "id": "d", "actions": [CLEAN_UP] }));
        assert_eq!(undo_command("d").args, json!({ "id": "d" }));
        let names = |commands: Vec<Command>| -> Vec<(String, serde_json::Value)> {
            commands.into_iter().map(|c| (c.name, c.args)).collect()
        };
        assert_eq!(
            names(close_commands("d", Some("typed"), false)),
            [(REVIEW_CLOSE.into(), json!({ "id": "d", "text": "typed" }))]
        );
        assert_eq!(
            names(close_commands("d", Some("answer"), true)),
            [
                (ACTION_CANCEL.into(), json!({})),
                (REVIEW_CLOSE.into(), json!({ "id": "d" }))
            ]
        );
    }

    fn settings(languages: &[&str], translate_to: &str) -> DictationSettings {
        DictationSettings {
            languages: languages.iter().map(|c| c.to_string()).collect(),
            translate_to: translate_to.into(),
            ..DictationSettings::default()
        }
    }

    fn codes(list: &[&str]) -> Vec<String> {
        list.iter().map(|c| c.to_string()).collect()
    }

    #[test]
    fn a_tagged_language_picks_the_default_target_but_the_menu_leaves_out_the_source_only() {
        let both = settings(&["ru", "en"], "auto");
        let t = translate(None, Some("ru"), &both);
        assert_eq!(t.target.as_deref(), Some("en"));
        assert_eq!(t.own, codes(&["ru", "en"]));
        let t = translate(Some("en"), Some("ru"), &both);
        assert_eq!(t.target.as_deref(), Some("ru"), "the source wins");
        assert_eq!(t.own, codes(&["ru"]));
        let t = translate(None, Some("en"), &settings(&["en"], "auto"));
        assert_eq!(t.target, None, "the tagged one is the only language");
    }

    #[test]
    fn a_menu_pick_is_stored_unless_it_is_the_buttons_target() {
        let t = translate(Some("ru"), None, &settings(&["en", "ru"], "auto"));
        assert_eq!(t.target.as_deref(), Some("en"));
        assert!(!stores_target(&t, "en"));
        assert!(stores_target(&t, "de"));
        let chooser = translate(Some("en"), None, &settings(&["en"], "auto"));
        assert!(stores_target(&chooser, "de"), "no target: every pick");
    }

    #[test]
    fn the_translate_button_targets_the_default_language_and_lists_the_rest() {
        let both = settings(&["en", "ru"], "auto");
        let t = translate(Some("ru"), None, &both);
        assert_eq!((t.target.as_deref(), t.own), (Some("en"), codes(&["en"])));
        let t = translate(Some("en"), None, &both);
        assert_eq!((t.target.as_deref(), t.own), (Some("ru"), codes(&["ru"])));
        let t = translate(None, None, &both);
        assert_eq!(
            (t.target.as_deref(), t.own),
            (Some("en"), codes(&["en", "ru"])),
            "an unknown source: the first language, all of them own"
        );

        let t = translate(Some("ru"), None, &settings(&["en", "ru"], "de"));
        assert_eq!(t.target.as_deref(), Some("de"));
        assert_eq!(t.own, codes(&["en"]));
        assert!(t.other.iter().any(|c| c == "de"));
        assert!(!t.other.iter().any(|c| c == "ru" || c == "en"));

        let same = translate(Some("en"), None, &settings(&["en", "ru"], "en"));
        assert_eq!(same.target, None, "a click would translate nothing");
        assert_eq!(same.own, codes(&["ru"]));

        let alone = translate(Some("en"), None, &settings(&["en"], "auto"));
        assert_eq!((alone.target, alone.own), (None, Vec::new()));
    }

    #[test]
    fn the_other_languages_are_the_offered_ones_not_own_and_not_the_text_s() {
        let order: Vec<&str> = LANGUAGES.iter().map(|l| l.code).collect();
        for (source, languages) in [
            (Some("ru"), &["en", "ru"][..]),
            (Some("en"), &["en"]),
            (None, &["de", "ja", "fr"]),
            (Some("de"), &["en", "ru", "uk"]),
        ] {
            let t = translate(source, None, &settings(languages, "auto"));
            assert!(
                t.other
                    .iter()
                    .all(|c| Some(c.as_str()) != source && !t.own.contains(c)),
                "{source:?} {languages:?}"
            );
            let known = source.is_some_and(|s| order.contains(&s));
            assert_eq!(
                t.own.len() + t.other.len() + usize::from(known),
                LANGUAGES.len(),
                "{source:?} {languages:?}"
            );
            let positions: Vec<usize> = t
                .other
                .iter()
                .map(|c| order.iter().position(|o| o == c).unwrap())
                .collect();
            assert!(positions.windows(2).all(|w| w[0] < w[1]), "LANGUAGES order");
        }
    }

    #[test]
    fn the_button_is_labelled_by_the_upper_case_code() {
        assert_eq!(translate_label("en"), "EN");
        assert_eq!(translate_label("pt"), "PT");
    }

    #[test]
    fn translate_is_a_button_of_its_own_and_not_among_the_actions() {
        let mut all = own(1);
        all.push(Named {
            id: TRANSLATE.into(),
            name: "Translate".into(),
            builtin: true,
        });
        let state = ActionsState {
            actions: all.clone(),
            rewriter: RewriterState::Ready,
            ..ActionsState::default()
        };
        let mut d: Dictation = crate::service::dictation::tests::in_state(State::Done);
        d.text = "Привет, мир".into();
        d.text_lang = Some("ru".into());
        let ours = ReviewActions::of_dictation(&state, &d.id, Some(&d));
        assert!(ours.translate);
        assert_eq!(ours.actions, own(1), "Translate is not among them");
        assert_eq!(ours.source.as_deref(), Some("ru"));
        assert_eq!(state.actions, all, "the state keeps every action");
        assert_eq!(ours.named(TRANSLATE), Label::Key(TRANSLATE_LABEL));

        let without = ActionsState {
            actions: own(1),
            ..state
        };
        let none = ReviewActions::of_dictation(&without, "d", None);
        assert!(!none.translate);
        assert_eq!((none.actions, none.source), (own(1), None));
    }

    #[test]
    fn the_translate_button_follows_the_offer_and_is_enabled_like_the_actions() {
        let mut actions = ready(0);
        let shows = |actions: &ReviewActions, field, pasting| match left(actions, field, pasting, 3)
        {
            Left::Actions {
                translate, enabled, ..
            } => (translate, enabled),
            other => panic!("{other:?}"),
        };
        assert_eq!(shows(&actions, Some("w"), false), (false, true));
        actions.translate = true;
        assert_eq!(shows(&actions, Some("w"), false), (true, true));
        assert_eq!(shows(&actions, None, false), (true, false));
        assert_eq!(shows(&actions, Some("w"), true), (true, false));
        actions.busy_elsewhere = true;
        assert_eq!(shows(&actions, Some("w"), false), (true, false));
    }

    #[test]
    fn translating_is_cancelled_and_undone_by_its_name() {
        let mut actions = ready(0);
        actions.translate = true;
        actions.running = Some(running(TRANSLATE, "", false));
        assert_eq!(
            left(&actions, Some("w"), false, 3),
            Left::Running {
                action: Label::Key(TRANSLATE_LABEL),
                cancelling: false
            }
        );
        actions.running = None;
        actions.undo = Some(step(Some(TRANSLATE), 1));
        assert!(matches!(
            left(&actions, Some("w"), false, 3),
            Left::Actions {
                undo: Some(UndoButton {
                    action: Some(Label::Key(TRANSLATE_LABEL)),
                    ..
                }),
                ..
            }
        ));
        assert_eq!(Label::Key(TRANSLATE_LABEL).text(), "Translate");
    }

    #[test]
    fn a_translation_runs_the_action_into_the_language_on_the_fields_text() {
        let command = translate_command("d", "de", Some("typed"));
        assert_eq!(command.name, ACTION_RUN);
        assert_eq!(
            command.args,
            json!({ "id": "d", "actions": [TRANSLATE], "to": "de", "text": "typed" })
        );
        assert_eq!(
            translate_command("d", "de", Some(" ")).args,
            json!({ "id": "d", "actions": [TRANSLATE], "to": "de" })
        );
    }

    #[test]
    fn the_translate_button_is_an_icon_a_label_and_a_caret_half_wide() {
        assert_eq!(translate_width(Some(20.0)), 18.0 + 14.0 + 4.0 + 20.0 + 24.0);
        assert_eq!(
            translate_width(Some(30.0)) - translate_width(Some(20.0)),
            10.0,
            "the label's width, nothing else"
        );
        assert_eq!(translate_width(None), 50.0, "icon and caret in one button");
        assert!(translate_width(None) < translate_width(Some(0.0)));
    }

    #[test]
    fn the_translate_button_takes_its_width_and_a_gap_from_the_left_group() {
        let right = [113.0, 56.0, 52.0];
        assert_eq!(
            left_room(REVIEW_WIDTH, &right, 60.0),
            left_room(REVIEW_WIDTH, &right, 0.0) - 60.0 - GAP
        );
        assert_eq!(
            left_room(REVIEW_WIDTH, &[], 0.0),
            REVIEW_WIDTH - ROW_PADDING - GAP - ICON_BUTTON - GAP,
            "none: the old room"
        );
        let plain = review_width(&EN_BUILTINS, 3, EN_MORE, &EN_RIGHT, 0.0);
        assert_eq!(plain, 581.0, "none: the old width");
        assert_eq!(
            review_width(&EN_BUILTINS, 3, EN_MORE, &EN_RIGHT, 50.0),
            plain + 50.0 + GAP
        );
        assert_eq!(
            review_width(&EN_BUILTINS, 3, EN_MORE, &EN_RIGHT, 500.0),
            MAX_REVIEW_WIDTH,
            "still clamped"
        );
        assert_eq!(
            review_width(&[], 0, EN_MORE, &[], 30.0),
            REVIEW_WIDTH,
            "and never below the least"
        );
        let room = left_room(plain + 50.0 + GAP, &EN_RIGHT, 50.0);
        assert_eq!(fitting(&EN_BUILTINS, EN_MORE, room), 3, "no More");
    }
}
