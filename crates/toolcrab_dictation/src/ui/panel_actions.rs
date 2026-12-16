//! The text actions of the review panel (`panel::Phase::Review`) and of the list's open row
//! (`logic::row_actions`): the dictation's side of the shared row (`toolcrab_ui::action_row`).
//! What a snapshot says of the actions of one dictation (`ReviewActions`) and the row view of
//! it, the line over the row, when the field takes the text again, the review's width and the
//! commands the row sends. Pure; `panel` measures and paints the row (`panel::action_group`).

use serde_json::json;
use toolcrab_core::Command;
use toolcrab_ui::action_row::{self, AtWork, GAP, ROW_PADDING, Row};
pub use toolcrab_ui::action_row::{
    BUTTON_PAD, CARET, FieldShows, ICON_BUTTON, Left, MAX_ACTION_WIDTH, Named,
    TRANSLATE_CHOOSE_TOOLTIP, TRANSLATE_CHOOSE_WIDTH, TRANSLATE_OTHER, TRANSLATE_TOOLTIP,
    Translate, UndoButton, beside_undo, button_width, fitting, is_cut, label, left_room, spread,
    stores_target, translate_label, translate_room, translate_width,
};
use toolcrab_ui::{host, key};

use super::panel::{MAX_REVIEW_WIDTH, REVIEW_WIDTH, Reviewed, review_args};
use crate::DictationSettings;
use crate::commands::{ACTION_CANCEL, ACTION_RUN, REVIEW_CLOSE, UNDO};
use crate::service::actions::TRANSLATE;
use crate::service::rewrite::{source_language, tagged_language};
use crate::service::{ActionFailure, Dictation, RewriteError, RewriterState, Running, Snapshot};

/// The line over the row without the language model, and its button.
pub const GET_MODEL: &str = key!("dictation.panel.get_model");
pub const GET_MODEL_SETTINGS: &str = key!("dictation.panel.get_model_settings");

/// What `GET_MODEL`'s clicks do: open the settings page of the module that owns the text model,
/// with the dictation panel aside while a session runs (`panel::step_aside`).
pub fn open_text_settings(cx: &mut gpui::App) {
    host::show_settings(toolcrab_text_service::MODULE_ID, cx);
    super::panel::step_aside(cx);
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

    /// The row's view of these actions (`action_row::Row`).
    pub fn row(&self) -> Row<'_> {
        Row {
            actions: &self.actions,
            translate: self.translate,
            model: self.rewriter != RewriterState::Absent,
            at_work: self.running.as_ref().map(|r| AtWork {
                action: &r.action,
                answer: &r.partial,
                cancelling: r.cancelling,
            }),
            busy_elsewhere: self.busy_elsewhere,
            undo: self.undo.as_ref().map(|u| u.action.as_deref()),
        }
    }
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
        .collect();
    action_row::translate(source, &own, settings.translate_target(source.or(tagged)))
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

/// The left group for `actions` with the field holding `field` (`None` before it is filled),
/// a paste (or a continuation) under way or not, and `fit` action buttons fitting (`fitting`):
/// the buttons take a click with a final text and nothing pasted.
pub fn left(actions: &ReviewActions, field: Option<&str>, pasting: bool, fit: usize) -> Left {
    let ready = field.is_some_and(|f| !f.trim().is_empty()) && !pasting;
    action_row::left(&actions.row(), ready, fit)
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

pub fn field_shows(actions: &ReviewActions) -> FieldShows {
    action_row::field_shows(&actions.row())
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
    use toolcrab_core::notice::Label;
    use toolcrab_ui::action_row::TRANSLATE_LABEL;
    use toolcrab_ui::host::Host;
    use toolcrab_ui::testing::quiet_host;

    use super::*;
    use crate::service::actions::{AS_PROMPT, CLEAN_UP, SUMMARIZE};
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
    fn the_row_sees_the_model_the_work_here_or_elsewhere_and_the_undo_step() {
        let absent = ReviewActions {
            actions: own(1),
            translate: true,
            ..ReviewActions::default()
        };
        let row = absent.row();
        assert!(!row.model, "no model");
        assert_eq!((row.actions, row.translate), (&own(1)[..], true));
        assert_eq!(
            (row.at_work, row.busy_elsewhere, row.undo),
            (None, false, None)
        );

        let mut here = ready(0);
        here.running = Some(running(SUMMARIZE, "So", true));
        here.undo = Some(step(Some(CLEAN_UP), 1));
        let row = here.row();
        assert!(row.model);
        assert_eq!(
            row.at_work,
            Some(AtWork {
                action: SUMMARIZE,
                answer: "So",
                cancelling: true
            })
        );
        assert_eq!(row.undo, Some(Some(CLEAN_UP)), "the undo step's action");
        here.undo = Some(step(None, 2));
        assert_eq!(here.row().undo, Some(None), "an edit");

        let state = ActionsState {
            actions: own(0),
            rewriter: RewriterState::Ready,
            running: Some(running(CLEAN_UP, "x", false)),
            failure: None,
        };
        let other = ReviewActions::of_dictation(&state, "e", None);
        let elsewhere = other.row();
        assert_eq!(
            (elsewhere.at_work, elsewhere.busy_elsewhere),
            (None, true),
            "an action on another dictation: busy elsewhere, not at work here"
        );
    }

    #[test]
    fn the_row_knows_the_service_s_built_in_ids() {
        use toolcrab_text_service::actions as service;
        assert_eq!(service::CLEAN_UP, action_row::CLEAN_UP);
        assert_eq!(service::AS_PROMPT, action_row::AS_PROMPT);
        assert_eq!(service::SUMMARIZE, action_row::SUMMARIZE);
        assert_eq!(service::TRANSLATE, action_row::TRANSLATE);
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
        assert_eq!(ours.row().named(TRANSLATE), Label::key(TRANSLATE_LABEL));

        let without = ActionsState {
            actions: own(1),
            ..state
        };
        let none = ReviewActions::of_dictation(&without, "d", None);
        assert!(!none.translate);
        assert_eq!((none.actions, none.source), (own(1), None));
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
