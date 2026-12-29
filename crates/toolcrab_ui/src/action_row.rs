//! The row of text actions a window offers under a text: one button per action (built-ins first)
//! that fits, the rest in one "More" menu, the Translate split button (its target and a menu of
//! the other languages), then Undo in a slot the fit always leaves free, so nothing moves when it
//! appears. While an action runs in the row it is one Cancel button; without the language model
//! it is empty; the line over it ([`line()`]) offers to get the model or says why the last action
//! gave no text. The window fills a [`Row`] from its own state; this module is pure, its [`view`]
//! measures the labels in the window and paints what [`left`] gives and the content of the line,
//! the window paints the line's box and what [`field_shows`] gives.

mod view;

use toolcrab_core::notice::Label;
use toolcrab_engine_kit::RewriteError;
pub use view::{
    FAILED_LINE, GroupClick, Measured, OnGroupClick, Tip, action_group, label_width, line_content,
    more_width,
};

use crate::i18n::{SPEECH_LANGUAGE_NAMES, text_in};
use crate::key;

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
/// The widest an action button grows; a longer name is cut short ([`is_cut`]).
pub const MAX_ACTION_WIDTH: f64 = 160.0;

/// The ids of the built-in actions, as the text service names them.
pub const CLEAN_UP: &str = "clean_up";
pub const AS_PROMPT: &str = "as_prompt";
pub const SUMMARIZE: &str = "summarize";
pub const TRANSLATE: &str = "translate";

pub const CLEAN_UP_LABEL: &str = key!("dictation.panel.clean_up");
pub const AS_PROMPT_LABEL: &str = key!("dictation.panel.as_prompt");
pub const SUMMARIZE_LABEL: &str = key!("dictation.panel.summarize");
pub const TRANSLATE_LABEL: &str = key!("dictation.panel.translate");
/// The tooltip of the Translate button's main half; `%{language}` is the target's name.
pub const TRANSLATE_TOOLTIP: &str = key!("dictation.panel.translate_tooltip");
/// The tooltip of the Translate button's caret.
pub const TRANSLATE_CHOOSE_TOOLTIP: &str = key!("dictation.panel.translate_choose_tooltip");
/// The Translate menu's submenu of the languages that are not the user's own.
pub const TRANSLATE_OTHER: &str = key!("dictation.panel.translate_other");

/// A text action as the row offers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    pub id: String,
    /// The user's name; a built-in one is labelled by `id` instead ([`label`]).
    pub name: String,
    pub builtin: bool,
}

/// The label of `action`: a built-in one's translated by its id, the user's own name.
pub fn label(action: &Named) -> Label {
    match action.builtin {
        true => builtin_label(&action.id),
        false => Label::Plain(action.name.clone()),
    }
}

fn builtin_label(id: &str) -> Label {
    match id {
        CLEAN_UP => Label::key(CLEAN_UP_LABEL),
        AS_PROMPT => Label::key(AS_PROMPT_LABEL),
        SUMMARIZE => Label::key(SUMMARIZE_LABEL),
        TRANSLATE => Label::key(TRANSLATE_LABEL),
        other => Label::Plain(other.to_string()),
    }
}

/// What a window's row shows, borrowed from the window's own state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Row<'a> {
    /// The actions that are buttons or go into "More", the built-in ones first; never
    /// [`TRANSLATE`].
    pub actions: &'a [Named],
    /// The Translate button shows.
    pub translate: bool,
    /// The language model is there; without it the group is [`Left::Empty`].
    pub model: bool,
    /// The action at work in this row, also while it waits for the model.
    pub at_work: Option<AtWork<'a>>,
    /// An action is at work elsewhere, so none starts here.
    pub busy_elsewhere: bool,
    /// Undo shows: `Some` with the action it takes back, `Some(None)` for an edit.
    pub undo: Option<Option<&'a str>>,
}

/// The action at work in a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtWork<'a> {
    /// The action's id.
    pub action: &'a str,
    /// Its answer so far; blank until the answer starts.
    pub answer: &'a str,
    /// Cancelled; it ends soon and its text is dropped.
    pub cancelling: bool,
}

impl Row<'_> {
    /// The label of action `id`: by its entry in `actions`, else as a built-in one.
    pub fn named(&self, id: &str) -> Label {
        self.actions
            .iter()
            .find(|a| a.id == id)
            .map_or_else(|| builtin_label(id), label)
    }
}

/// The Translate button of a text in `source`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Translate {
    /// The language a click translates into; `None`: the click opens the menu.
    pub target: Option<String>,
    /// The menu's first group: the user's own languages other than `source`, in their order.
    pub own: Vec<String>,
    /// The submenu (the second group when `flat`): every other offered language but `source`, in
    /// [`SPEECH_LANGUAGE_NAMES`] order.
    pub other: Vec<String>,
    /// `other` follows `own` in the menu itself, after a separator, in place of the submenu.
    pub flat: bool,
}

impl Translate {
    /// This button with one flat menu (`flat`), for a window too narrow for a submenu beside it.
    pub fn flat(self) -> Self {
        Self { flat: true, ..self }
    }
}

/// The Translate button of a text in `source` (`None`: not known) for a user whose languages
/// are `own` and whose default target for it is `target`; a target that is `source` is none.
pub fn translate(source: Option<&str>, own: &[String], target: Option<String>) -> Translate {
    let own: Vec<String> = own
        .iter()
        .filter(|code| Some(code.as_str()) != source)
        .cloned()
        .collect();
    let other = SPEECH_LANGUAGE_NAMES
        .iter()
        .map(|(code, _)| *code)
        .filter(|code| Some(*code) != source && !own.iter().any(|o| o == code))
        .map(String::from)
        .collect();
    Translate {
        target: target.filter(|target| Some(target.as_str()) != source),
        own,
        other,
        flat: false,
    }
}

/// Whether picking `picked` in the menu of `translate` makes it the language Translate targets:
/// not when it is the button's target already, then the pick only translates.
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

/// The width of a small button with a label `text` wide, cut at [`MAX_ACTION_WIDTH`].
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

/// The room for the action buttons and "More" in a group `width` wide, Undo's slot left free.
pub fn beside_undo(width: f64) -> f64 {
    width - (ICON_BUTTON + GAP)
}

/// Buttons `widths` side by side with [`GAP`] between them.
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
#[derive(Debug, Clone, PartialEq)]
pub enum Left {
    /// Without the language model: nothing.
    Empty,
    Actions {
        /// The first `shown` actions are buttons; the rest go into "More".
        shown: usize,
        more: bool,
        /// The Translate button shows after "More".
        translate: bool,
        /// They and the Translate button take a click: the row is ready and no action is at work.
        enabled: bool,
        undo: Option<UndoButton>,
    },
    /// An action is at work in the row: one Cancel button, disabled once `cancelling`.
    Running { action: Label, cancelling: bool },
}

/// Undo after the actions.
#[derive(Debug, Clone, PartialEq)]
pub struct UndoButton {
    /// The action it takes back; `None`: an edit after one.
    pub action: Option<Label>,
    pub enabled: bool,
}

/// The left group of `row` with `fit` action buttons fitting ([`fitting`]); `ready`: the row's
/// buttons take a click now as far as the window's text goes.
pub fn left(row: &Row, ready: bool, fit: usize) -> Left {
    if let Some(at_work) = &row.at_work {
        return Left::Running {
            action: row.named(at_work.action),
            cancelling: at_work.cancelling,
        };
    }
    if !row.model {
        return Left::Empty;
    }
    let shown = fit.min(row.actions.len());
    Left::Actions {
        shown,
        more: shown < row.actions.len(),
        translate: row.translate,
        enabled: ready && !row.busy_elsewhere,
        undo: row.undo.map(|action| UndoButton {
            action: action.map(|id| row.named(id)),
            enabled: ready,
        }),
    }
}

/// What the text field over the row shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldShows {
    /// The text, to edit.
    Field,
    /// The answer of the action at work so far, read-only.
    Answer(String),
    /// The text before the action, read-only and muted, until its answer starts.
    Waiting,
}

pub fn field_shows(row: &Row) -> FieldShows {
    match &row.at_work {
        None => FieldShows::Field,
        Some(a) if a.answer.trim().is_empty() => FieldShows::Waiting,
        Some(a) => FieldShows::Answer(a.answer.to_string()),
    }
}

/// The line over the row without the language model, and its button.
pub const GET_MODEL: &str = key!("dictation.panel.get_model");
pub const GET_MODEL_SETTINGS: &str = key!("dictation.panel.get_model_settings");

/// The UI texts of a text action that gave no text or a cut one ([`failure_text`]);
/// `ACTION_NO_MODEL` is also the refusal of a run without the model.
pub const ACTION_NO_MODEL: &str = key!("dictation.action.no_model");
pub const ACTION_TOO_LONG: &str = key!("dictation.action.too_long");
pub const ACTION_EMPTY_RESULT: &str = key!("dictation.action.empty_result");
pub const ACTION_CUT: &str = key!("dictation.action.cut");
pub const ACTION_OUT_OF_MEMORY: &str = key!("dictation.action.out_of_memory");
pub const ACTION_UNKNOWN: &str = key!("dictation.action.unknown");
pub const ACTION_DROPPED: &str = key!("dictation.action.dropped");
pub const ACTION_FAILED: &str = key!("dictation.action.failed");
pub const ACTION_NO_ROOM: &str = key!("dictation.action.no_room");

/// The sentence for a text action that gave no text or a cut one, in `locale`; `None` for a
/// cancel. The English reason of [`RewriteError::Failed`] is not in it.
///
/// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
pub fn failure_text(locale: &str, error: &RewriteError) -> Option<String> {
    let text = |key, args: &[(&str, &dyn std::fmt::Display)]| text_in(locale, key, args);
    Some(match error {
        RewriteError::Cancelled => return None,
        RewriteError::NoModel => text(ACTION_NO_MODEL, &[]),
        RewriteError::TooLong => text(ACTION_TOO_LONG, &[]),
        RewriteError::Empty => text(ACTION_EMPTY_RESULT, &[]),
        RewriteError::Cut(_) => text(ACTION_CUT, &[]),
        RewriteError::NoRoom(refused) => text(
            ACTION_NO_ROOM,
            &[("needs", &refused.needs_mb()), ("busy", &refused.busy_mb())],
        ),
        RewriteError::OutOfMemory => text(ACTION_OUT_OF_MEMORY, &[]),
        RewriteError::UnknownAction(_) => text(ACTION_UNKNOWN, &[]),
        RewriteError::Dropped => text(ACTION_DROPPED, &[]),
        RewriteError::Failed(_) => text(ACTION_FAILED, &[]),
    })
}

/// The line over the row about the actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// [`GET_MODEL`] with a button to the settings of the language model.
    GetModel,
    /// The last action in the row gave no text ([`failure_text`]).
    Failed(RewriteError),
}

/// The line for `row` whose last action gave no text for `failure`; `None` while an action is
/// at work in the row, and after a cancel.
pub fn line(row: &Row, failure: Option<&RewriteError>) -> Option<Line> {
    if row.at_work.is_some() {
        return None;
    }
    if !row.model {
        return Some(Line::GetModel);
    }
    failure
        .filter(|error| **error != RewriteError::Cancelled)
        .cloned()
        .map(Line::Failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::label_text;

    /// A row as wide as the dictation review panel at its least.
    const REVIEW_WIDTH: f64 = 560.0;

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

    fn ready(actions: &[Named]) -> Row<'_> {
        Row {
            actions,
            translate: false,
            model: true,
            at_work: None,
            busy_elsewhere: false,
            undo: None,
        }
    }

    fn running<'a>(action: &'a str, answer: &'a str, cancelling: bool) -> AtWork<'a> {
        AtWork {
            action,
            answer,
            cancelling,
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
        let left = left(&ready(&own(20)), true, fit);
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

    #[test]
    fn built_ins_are_labelled_by_id_and_the_users_by_name() {
        let all = own(1);
        assert_eq!(label(&all[0]), Label::key(CLEAN_UP_LABEL));
        assert_eq!(label(&all[1]), Label::key(AS_PROMPT_LABEL));
        assert_eq!(label(&all[2]), Label::key(SUMMARIZE_LABEL));
        assert_eq!(label(&all[3]), Label::Plain("Mine 0".into()));
        let translate = Named {
            id: TRANSLATE.into(),
            name: TRANSLATE.into(),
            builtin: true,
        };
        assert_eq!(label(&translate), Label::key(TRANSLATE_LABEL));
        assert_eq!(label_text(&Label::key(CLEAN_UP_LABEL)), "Clean up");
        let forty = "x".repeat(40);
        let named = Named {
            id: "own-x".into(),
            name: forty.clone(),
            builtin: false,
        };
        assert_eq!(
            label_text(&label(&named)),
            forty,
            "the whole name; the button cuts it"
        );
    }

    #[test]
    fn a_running_action_is_one_cancel_button_with_its_name() {
        let actions = own(1);
        let mut row = ready(&actions);
        row.at_work = Some(running("own-0", "", false));
        row.undo = Some(Some(CLEAN_UP));
        assert_eq!(
            left(&row, true, 4),
            Left::Running {
                action: Label::Plain("Mine 0".into()),
                cancelling: false
            },
            "no undo while it runs"
        );
        row.at_work = Some(running(CLEAN_UP, "Cle", true));
        assert_eq!(
            left(&row, true, 4),
            Left::Running {
                action: Label::key(CLEAN_UP_LABEL),
                cancelling: true
            }
        );
        row.at_work = Some(running("gone", "", false));
        assert!(
            matches!(left(&row, true, 4), Left::Running { action: Label::Plain(n), .. } if n == "gone"),
            "an action deleted meanwhile keeps a label"
        );
    }

    #[test]
    fn undo_follows_the_versions_and_names_the_step_it_takes_back() {
        let actions = own(0);
        let mut row = ready(&actions);
        let undo = |row: &Row, ready| match left(row, ready, 3) {
            Left::Actions { undo, .. } => undo,
            other => panic!("{other:?}"),
        };
        assert_eq!(undo(&row, true), None, "no versions");
        row.undo = Some(Some(SUMMARIZE));
        assert_eq!(
            undo(&row, true),
            Some(UndoButton {
                action: Some(Label::key(SUMMARIZE_LABEL)),
                enabled: true
            })
        );
        row.undo = Some(None);
        assert_eq!(
            undo(&row, true),
            Some(UndoButton {
                action: None,
                enabled: true
            }),
            "an edit after an action"
        );
        assert!(!undo(&row, false).unwrap().enabled);
        row.busy_elsewhere = true;
        assert!(
            undo(&row, true).unwrap().enabled,
            "an action on another dictation does not stop this undo"
        );
    }

    #[test]
    fn the_field_shows_the_answer_growing_and_the_old_text_until_it_starts() {
        let actions = own(0);
        let mut row = ready(&actions);
        assert_eq!(field_shows(&row), FieldShows::Field);
        row.at_work = Some(running(CLEAN_UP, " ", false));
        assert_eq!(field_shows(&row), FieldShows::Waiting);
        row.at_work = Some(running(CLEAN_UP, "Hel", false));
        assert_eq!(field_shows(&row), FieldShows::Answer("Hel".into()));
        row.at_work = Some(running(CLEAN_UP, "Hello", true));
        assert_eq!(field_shows(&row), FieldShows::Answer("Hello".into()));
    }

    fn codes(list: &[&str]) -> Vec<String> {
        list.iter().map(|c| c.to_string()).collect()
    }

    #[test]
    fn a_menu_pick_is_stored_unless_it_is_the_buttons_target() {
        let t = translate(Some("ru"), &codes(&["en", "ru"]), Some("en".into()));
        assert_eq!(t.target.as_deref(), Some("en"));
        assert!(!stores_target(&t, "en"));
        assert!(stores_target(&t, "de"));
        let chooser = translate(Some("en"), &codes(&["en"]), Some("en".into()));
        assert!(stores_target(&chooser, "de"), "no target: every pick");
    }

    #[test]
    fn the_other_languages_are_the_offered_ones_not_own_and_not_the_text_s() {
        let order: Vec<&str> = SPEECH_LANGUAGE_NAMES.iter().map(|l| l.0).collect();
        for (source, languages) in [
            (Some("ru"), &["en", "ru"][..]),
            (Some("en"), &["en"]),
            (None, &["de", "ja", "fr"]),
            (Some("de"), &["en", "ru", "uk"]),
        ] {
            let t = translate(source, &codes(languages), None);
            assert!(
                t.other
                    .iter()
                    .all(|c| Some(c.as_str()) != source && !t.own.contains(c)),
                "{source:?} {languages:?}"
            );
            let known = source.is_some_and(|s| order.contains(&s));
            assert_eq!(
                t.own.len() + t.other.len() + usize::from(known),
                SPEECH_LANGUAGE_NAMES.len(),
                "{source:?} {languages:?}"
            );
            let positions: Vec<usize> = t
                .other
                .iter()
                .map(|c| order.iter().position(|o| o == c).unwrap())
                .collect();
            assert!(
                positions.windows(2).all(|w| w[0] < w[1]),
                "SPEECH_LANGUAGE_NAMES order"
            );
        }
    }

    #[test]
    fn the_button_is_labelled_by_the_upper_case_code() {
        assert_eq!(translate_label("en"), "EN");
        assert_eq!(translate_label("pt"), "PT");
    }

    #[test]
    fn the_translate_button_follows_the_offer_and_is_enabled_like_the_actions() {
        let actions = own(0);
        let mut row = ready(&actions);
        let shows = |row: &Row, ready| match left(row, ready, 3) {
            Left::Actions {
                translate, enabled, ..
            } => (translate, enabled),
            other => panic!("{other:?}"),
        };
        assert_eq!(shows(&row, true), (false, true));
        row.translate = true;
        assert_eq!(shows(&row, true), (true, true));
        assert_eq!(shows(&row, false), (true, false));
        row.busy_elsewhere = true;
        assert_eq!(shows(&row, true), (true, false));
    }

    #[test]
    fn translating_is_cancelled_and_undone_by_its_name() {
        let actions = own(0);
        let mut row = ready(&actions);
        row.translate = true;
        row.at_work = Some(running(TRANSLATE, "", false));
        assert_eq!(
            left(&row, true, 3),
            Left::Running {
                action: Label::key(TRANSLATE_LABEL),
                cancelling: false
            }
        );
        row.at_work = None;
        row.undo = Some(Some(TRANSLATE));
        assert!(matches!(
            left(&row, true, 3),
            Left::Actions {
                undo: Some(UndoButton {
                    action: Some(action),
                    ..
                }),
                ..
            } if action == Label::key(TRANSLATE_LABEL)
        ));
        assert_eq!(label_text(&Label::key(TRANSLATE_LABEL)), "Translate");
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
    fn the_line_offers_the_model_or_says_why_the_last_action_gave_no_text() {
        let actions = own(0);
        let at_work = Row {
            at_work: Some(running(CLEAN_UP, "", false)),
            ..ready(&actions)
        };
        let no_model = Row {
            model: false,
            ..ready(&actions)
        };
        let room = RewriteError::NoRoom(toolcrab_engine_kit::NoRoom { needs: 1, busy: 2 });
        for (row, failure, want, why) in [
            (at_work, Some(RewriteError::TooLong), None, "at work"),
            (at_work, None, None, "at work, no failure"),
            (
                Row {
                    model: false,
                    ..at_work
                },
                None,
                None,
                "at work without the model",
            ),
            (no_model, None, Some(Line::GetModel), "no model"),
            (
                no_model,
                Some(RewriteError::Empty),
                Some(Line::GetModel),
                "no model over a failure",
            ),
            (ready(&actions), None, None, "nothing"),
            (
                ready(&actions),
                Some(RewriteError::Cancelled),
                None,
                "cancelled",
            ),
            (
                ready(&actions),
                Some(RewriteError::NoModel),
                Some(Line::Failed(RewriteError::NoModel)),
                "no model",
            ),
            (
                ready(&actions),
                Some(RewriteError::TooLong),
                Some(Line::Failed(RewriteError::TooLong)),
                "too long",
            ),
            (
                ready(&actions),
                Some(RewriteError::Empty),
                Some(Line::Failed(RewriteError::Empty)),
                "empty",
            ),
            (
                ready(&actions),
                Some(room.clone()),
                Some(Line::Failed(room.clone())),
                "no room",
            ),
            (
                ready(&actions),
                Some(RewriteError::Failed("boom".into())),
                Some(Line::Failed(RewriteError::Failed("boom".into()))),
                "failed",
            ),
            (
                Row {
                    busy_elsewhere: true,
                    ..ready(&actions)
                },
                Some(RewriteError::TooLong),
                Some(Line::Failed(RewriteError::TooLong)),
                "busy elsewhere",
            ),
        ] {
            assert_eq!(line(&row, failure.as_ref()), want, "{why}");
        }
    }

    #[test]
    fn every_failure_has_its_sentence() {
        assert_eq!(failure_text("en", &RewriteError::Cancelled), None);
        assert_eq!(
            failure_text("en", &RewriteError::Failed("boom".into())).as_deref(),
            Some("The text action failed. Try again; the log says why.")
        );
        let refused =
            |needs, busy| RewriteError::NoRoom(toolcrab_engine_kit::NoRoom { needs, busy });
        for (needs, busy, want) in [
            (
                4_200_000_000,
                9_000_000_000,
                "Not enough memory: the text model needs 4200 MB, and other models in use take \
                 9000 MB. Try again once they are done.",
            ),
            (
                1,
                1_000_001,
                "Not enough memory: the text model needs 1 MB, and other models in use take 2 MB. \
                 Try again once they are done.",
            ),
            (
                0,
                0,
                "Not enough memory: the text model needs 0 MB, and other models in use take 0 MB. \
                 Try again once they are done.",
            ),
        ] {
            assert_eq!(
                failure_text("en", &refused(needs, busy)).as_deref(),
                Some(want),
                "{needs} / {busy}"
            );
        }
        let russian = failure_text("ru", &refused(4_200_000_000, 9_000_000_000)).unwrap();
        assert!(
            russian.contains("4200") && russian.contains("9000") && !russian.contains("Not enough"),
            "translated, with both sizes: {russian}"
        );
    }

    #[test]
    fn a_failure_but_a_cancel_reads_as_a_sentence_in_each_locale() {
        let room = RewriteError::NoRoom(toolcrab_engine_kit::NoRoom { needs: 1, busy: 2 });
        for (error, key) in [
            (RewriteError::NoModel, ACTION_NO_MODEL),
            (RewriteError::TooLong, ACTION_TOO_LONG),
            (RewriteError::Empty, ACTION_EMPTY_RESULT),
            (RewriteError::Cut("half".into()), ACTION_CUT),
            (room, ACTION_NO_ROOM),
            (RewriteError::OutOfMemory, ACTION_OUT_OF_MEMORY),
            (RewriteError::UnknownAction("a7f3a".into()), ACTION_UNKNOWN),
            (RewriteError::Dropped, ACTION_DROPPED),
            (RewriteError::Failed("boom".into()), ACTION_FAILED),
        ] {
            let english = failure_text("en", &error).unwrap();
            for language in crate::i18n::LANGUAGES {
                let code = language.code;
                let text = failure_text(code, &error).unwrap();
                assert!(!text.trim().is_empty() && text != key, "{code}: {text}");
                assert!(
                    !text.contains("%{") && !text.contains("boom") && !text.contains("a7f3a"),
                    "{code}: {text}"
                );
                assert!(code == "en" || text != english, "{code} {key} untranslated");
            }
        }
    }
}
