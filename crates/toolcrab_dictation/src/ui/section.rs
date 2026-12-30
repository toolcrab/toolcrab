//! The dictation section, one view for the popover, the island and the main window: the
//! suggestion to add a language heard in a dictation while there is one, the button
//! that starts and stops a dictation with the hint under it, the setup steps while something is
//! missing, and the recent dictations by day with Copy, Try again and Delete, a search and tag
//! chips over them, each row's tags, and in the open row its editor, the offer to always write
//! a saved edit so (a replacement), the replacements its text actions taught and the player of
//! its recording.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, AnyView, App, Context, Entity, Focusable, FontFeatures, HighlightStyle,
    MouseButton, Pixels, SharedString, StyledText, Subscription, Task, Window, canvas, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_component::menu::PopupMenuItem;
use gpui_component::popover::Popover;
use gpui_component::progress::Progress;
use gpui_component::spinner::Spinner;
use gpui_component::tag::Tag as TagChip;
use gpui_component::{ActiveTheme, Disableable, Icon, Selectable, Sizable, h_flex, v_flex};
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_core::calendar;
use toolcrab_platform::Capability;
use toolcrab_ui::action_row::{GroupClick, Line, Measured, action_group, line_content};
use toolcrab_ui::attention::Tone;
use toolcrab_ui::failure_line::{failure_height, failure_line};
use toolcrab_ui::feature::Done;
use toolcrab_ui::paste::after_focus_left;
use toolcrab_ui::popup_tip::PopupTips;
use toolcrab_ui::rows::Rows;
use toolcrab_ui::scroll::ChainScroll as _;
use toolcrab_ui::{
    Lucide, Presentation, Section, host, icon_button, permission, t, tokens, tooltip,
};

use super::DictationModel;
use super::contract::{DictationUi, dictation_settings, model_label, model_state};
use super::language_picker::{add_language, applied_codes};
use super::logic::{
    self, ChipId, Item, LanguageHint, ListSource, Listing, MainButton, Narrow, Player,
    PromptAction, RowActions, RowKey, RowKind, RowView, Save, Status, Step, blocker_text, day_text,
    main_button, mic_problem_text, row_view, section_height, setup, status_text,
};
use super::panel::{self, Levels, Phase, TICK, elapsed_text, level_meter, translate_to};
use super::panel_actions::{
    self, FieldShows, Left, ReviewActions, Stamp, Translate, run_command, translate_command,
    undo_command,
};
use super::sending::{Change, send_and_wait, send_detached};
use crate::commands::{
    AUDIO_GONE, COPY, DELETE, DELETE_PROMPTS, EDIT, EDIT_EMPTY, MIC_ASKED, MIC_BLOCKED, MicAccess,
    PLAY, PLAY_RECORDING, PLAY_STOP, REPLACEMENT_ADD, REPLACEMENT_REMOVE, RETRY, REVIEW_CONTINUE,
    TAG_ADD, TAG_DELETE, TAG_REMOVE, TAG_RENAME, TOGGLE, mic_access, name_refusal, speaker_text,
};
use crate::service::{Dictation, NameError, Tag, tags::PROMPT};
use crate::{ID, Shared};
use toolcrab_ui::clicks::{MenuOnFirstClick, OnEachPress, OnFirstClick, TriggerOnFirstClick};

/// The language suggestion's sentence, with its tooltip.
pub(super) const HINT_TIP: &str = "dictation-hint-tip";
/// How often the player's bar and time are redrawn while its row plays.
const PLAY_TICK: Duration = Duration::from_millis(100);
/// The editor grows with its text up to this many lines, then scrolls; it stays within
/// [`logic::OPEN_TEXT_MAX_HEIGHT`].
const EDITOR_ROWS: usize = 6;
/// The padding of a row at its left and right end.
const ROW_PADDING: f32 = 8.0;
/// Between the parts of a row that stand under each other.
const ROW_LINE_GAP: f32 = 2.0;
/// A closed row that has no words: its buttons beside its time line, with padding.
const WORDLESS_ROW_HEIGHT: f32 = 30.0;
/// The [`failure_line`] of a row.
const ROW_FAILURE: &str = "dictation-row-failure";
/// The [`failure_line`] of a refused Delete, Copy or Retry, under its row.
const ROW_REFUSED: &str = "dictation-row-refused";
/// The [`failure_line`] of a refused Save, under the editor's buttons.
const EDIT_REFUSED: &str = "dictation-edit-refused";
/// The [`failure_line`] of a refused change in the open row.
const CHANGE_REFUSED: &str = "dictation-change-refused";
/// The [`failure_line`] of the speaker's problem in the open row.
const SPEAKER_PROBLEM: &str = "dictation-speaker-problem";
/// The [`failure_line`] of a refused new tag, at the end of the tag popover.
const TAG_REFUSED: &str = "dictation-tag-refused";
/// The [`failure_line`] of a refused Rename or Delete in the tags popover.
const MANAGE_REFUSED: &str = "dictation-tags-manage-refused";
/// The [`failure_line`] of what keeps the main button disabled.
const START_BLOCKED: &str = "dictation-start-blocked";
/// Between the lines under the main button.
const TOP_LINE_GAP: f32 = 4.0;
/// The [`failure_line`] of the microphone's problem.
const MIC_PROBLEM: &str = "dictation-mic-problem";
/// The [`failure_line`] of a start that did not happen.
const START_REFUSAL: &str = "dictation-start-refusal";

pub(super) fn has_hotkeys() -> bool {
    toolcrab_platform::capabilities().offers(Some(Capability::GlobalHotkeys))
}

/// The setup steps open now.
pub(super) fn steps(cx: &App) -> Vec<Step> {
    let state = cx
        .try_global::<DictationUi>()
        .and_then(|ui| ui.0.read(cx).model.clone())
        .unwrap_or_default();
    let hotkey = has_hotkeys().then(|| panel::hotkey(cx)).flatten();
    let settings = dictation_settings(cx);
    let paste = logic::paste_need(
        settings.copy,
        settings.auto_paste,
        toolcrab_platform::capabilities().offers(Some(Capability::SyntheticPaste)),
        toolcrab_platform::accessibility(),
    );
    setup(
        &state,
        toolcrab_platform::microphone(),
        paste,
        hotkey.as_deref(),
        has_hotkeys(),
    )
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

fn offset_at(unix_ms: u64) -> i32 {
    toolcrab_platform::utc_offset(i64::try_from(unix_ms / 1000).unwrap_or(i64::MAX))
}

/// The line under the open paste step ([`permission::accessibility_hint`]), if any.
fn paste_hint(step: &Step, cx: &App) -> Option<String> {
    matches!(step, Step::Paste { done: false })
        .then(|| permission::accessibility_hint(cx))
        .flatten()
}

/// What the failure sentences of `items` add to the height of the list in a section `width` points
/// wide: those of the rows the list is sized for. In a row without words the sentence first takes
/// the room of the words.
///
/// Decision record: `docs/adr/0096-section-and-row-layout.md`.
fn failures_height(items: &[Item], width: f32, cx: &App) -> f32 {
    let added = |item: &Item| {
        let status = row_view(item, 0).status;
        let text = status_text(&status).filter(|_| matches!(status, Status::Failed(_)))?;
        let sentence = ROW_LINE_GAP + failure_height(&text, width - 2.0 * ROW_PADDING, cx);
        let free = match item.preview.is_empty() {
            true => logic::ROW_HEIGHT - WORDLESS_ROW_HEIGHT,
            false => 0.0,
        };
        Some((sentence - free).max(0.0))
    };
    let sized_for = items.iter().take(logic::VISIBLE_ROWS);
    sized_for.filter_map(added).sum()
}

/// What went wrong with the microphone and the last start: the id, the tone and the sentence of
/// each [`failure_line`] under the main button, in their order.
fn top_failures(model: &DictationModel) -> impl Iterator<Item = (&'static str, Tone, String)> {
    let mic = model.mic.as_ref().map(mic_problem_text);
    let refusal = model.refusal.clone();
    let failures = [
        mic.map(|text| (MIC_PROBLEM, Tone::Warning, text)),
        refusal.map(|text| (START_REFUSAL, Tone::Error, text)),
    ];
    failures.into_iter().flatten()
}

/// What [`top_failures`] add to the height of a section `width` points wide.
///
/// Decision record: `docs/adr/0096-section-and-row-layout.md`.
fn top_failures_height(model: &DictationModel, width: f32, cx: &App) -> f32 {
    top_failures(model)
        .map(|(_, _, text)| TOP_LINE_GAP + failure_height(&text, width, cx))
        .sum()
}

/// The section's height before its view is drawn, from the model.
pub fn wanted_height(cx: &App) -> f32 {
    wanted_height_in(Drawn::FIRST, None, cx)
}

/// The sizes of a drawn section that its height follows.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drawn {
    width: f32,
    /// The height of the row with the speech model's state.
    model_state: f32,
}

impl Drawn {
    /// Before the section is drawn.
    const FIRST: Self = Self {
        width: tokens::PANEL_WIDTH - 2.0 * tokens::PANEL_PADDING,
        model_state: logic::MODEL_STATE_HEIGHT,
    };
}

/// The height now of a section last drawn as `drawn`, from the model and the reason under a row
/// whose Delete, Copy or Retry was refused.
///
/// Decision record: `docs/adr/0096-section-and-row-layout.md`.
fn wanted_height_in(drawn: Drawn, row_refused: Option<&str>, cx: &App) -> f32 {
    let Some(ui) = cx.try_global::<DictationUi>() else {
        return section_height(&[], 0, 0, false);
    };
    let model = ui.0.read(cx);
    let top_failures = top_failures_height(model, drawn.width, cx);
    let items = model.items.clone();
    let chips = logic::has_chips(&model.tags);
    let today = calendar::local_day(now_ms(), offset_at(now_ms()));
    let days = calendar::runs(&items, |item| {
        calendar::day(item.started_at, offset_at(item.started_at), today)
    })
    .len();
    let hint = if language_hint(cx).is_some() {
        logic::LANGUAGE_HINT_HEIGHT + tokens::GAP
    } else {
        0.0
    };
    let steps = steps(cx);
    let paste_hint = if steps.iter().any(|step| paste_hint(step, cx).is_some()) {
        logic::PASTE_HINT_HEIGHT
    } else {
        0.0
    };
    let failures = failures_height(&items, drawn.width, cx);
    let row_refused = row_refused.map_or(0.0, |reason| {
        ROW_LINE_GAP + failure_height(reason, drawn.width - 2.0 * ROW_PADDING, cx)
    });
    let has_model_state = (steps.iter()).any(|step| matches!(step, Step::Model { done: false }));
    let model_state = match has_model_state {
        true => (drawn.model_state - logic::MODEL_STATE_HEIGHT).max(0.0),
        false => 0.0,
    };
    let height = section_height(&steps, items.len(), days, chips);
    height + top_failures + model_state + hint + paste_hint + failures + row_refused
}

/// The language suggestion now, from the model and the chosen languages.
pub(super) fn language_hint(cx: &App) -> Option<LanguageHint> {
    let heard = cx
        .try_global::<DictationUi>()?
        .0
        .read(cx)
        .language_hint
        .clone()?;
    logic::language_hint(Some(&heard.0), &applied_codes(&dictation_settings(cx)))
}

/// The language suggestion with Add and ×: in the section a box with its sentence and
/// Language settings too; with `panel_tips`, the panel's one line with the short sentence, whose
/// tooltip is one of them.
pub(super) fn language_hint_view(
    hint: &LanguageHint,
    panel_tips: Option<&PopupTips>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let code = hint.code;
    let add = Button::new("dictation-hint-add")
        .debug_selector(|| "dictation-hint-add".into())
        .info()
        .small()
        .label(hint.add.clone())
        .on_first_click(move |_, _, cx| add_language(code, cx));
    let dismiss = icon_button(
        "dictation-hint-dismiss",
        Lucide::X,
        t!("dictation.language_hint.dismiss"),
    )
    .debug_selector(|| "dictation-hint-dismiss".into())
    .on_first_click(|_, _, cx| {
        host::dispatch(logic::dismiss_hint(), cx);
    });
    if let Some(tips) = panel_tips {
        let short = SharedString::from(hint.short.clone());
        let shown = div().truncate().child(short.clone());
        return h_flex()
            .w_full()
            .gap_2()
            .items_center()
            .child(h_flex().flex_1().min_w_0().child(tips.tipped_line(
                HINT_TIP,
                Some(short),
                shown,
            )))
            .child(add)
            .child(dismiss)
            .into_any_element();
    }
    let settings = Button::new("dictation-hint-settings")
        .debug_selector(|| "dictation-hint-settings".into())
        .info()
        .outline()
        .small()
        .label(t!("dictation.language_hint.settings"))
        .on_first_click(|_, _, cx| host::show_settings(ID, cx));
    v_flex()
        .gap(px(6.0))
        .p_2()
        .rounded(px(tokens::RADIUS_CONTROL))
        .border_1()
        .border_color(theme.info)
        .child(
            h_flex()
                .gap_2()
                .items_start()
                .child(
                    tooltip::tipped(div().id(HINT_TIP), &hint.text)
                        .debug_selector(|| HINT_TIP.into())
                        .flex_1()
                        .min_w_0()
                        .text_size(px(tokens::TEXT_BODY))
                        .line_height(px(logic::LANGUAGE_HINT_LINE))
                        .line_clamp(2)
                        .child(hint.text.clone()),
                )
                .child(dismiss),
        )
        .child(
            h_flex()
                .h(px(logic::LANGUAGE_HINT_BUTTONS))
                .gap_2()
                .items_center()
                .child(add)
                .child(settings),
        )
        .into_any_element()
}

pub fn section(
    model: Entity<DictationModel>,
    shared: Arc<Shared>,
    presentation: Presentation,
    cx: &mut App,
) -> Section {
    let view = cx.new(|cx| DictationSection::new(model, shared, presentation, cx));
    let height_view = view.clone();
    Section {
        id: ID,
        title_key: toolcrab_ui::key!("dictation.section.title"),
        icon: Lucide::MicAudioLines.into(),
        view: AnyView::from(view),
        height: Rc::new(move |cx| height_view.read(cx).height(cx)),
        focus: Rc::new(|_, _| {}),
        preferred_width: None,
    }
}

/// The microphone step's button: the system's prompt while it can show, else its settings.
fn allow_microphone(cx: &mut App) {
    permission::ask(permission::Asked::Microphone, cx);
}

/// Why a start did not happen, when the dispatch says only that it failed.
pub(super) fn refusal_text(running: bool) -> String {
    match mic_access(toolcrab_platform::microphone()) {
        MicAccess::Ask => t!(MIC_ASKED),
        MicAccess::Blocked => t!(MIC_BLOCKED),
        MicAccess::Go if !running => t!("dictation.section.not_running"),
        MicAccess::Go => t!("dictation.section.start_failed"),
    }
}

/// Dispatches the toggle; a refusal is kept on the model, so the section shows it. True on
/// success.
fn toggle(model: &Entity<DictationModel>, cx: &mut App) -> bool {
    let toggled = host::dispatch(Command::new(TOGGLE, json!({})), cx);
    if !toggled {
        let running = model.read(cx).model.is_some();
        model.update(cx, |model, cx| {
            model.refusal = Some(refusal_text(running));
            cx.notify();
        });
    }
    toggled
}

/// A start or stop from `from`, which tells `done` whether it succeeded. When it closes the panel
/// ([`host::close_before`]), the toggle waits until the focus left Toolcrab, so the app the user
/// dictates into is in front when the recording starts (it is the one pasted into) or stops (the
/// paste needs it in front again).
pub(super) fn toggle_from(
    from: Presentation,
    model: Entity<DictationModel>,
    done: Done,
    cx: &mut App,
) {
    model.update(cx, |model, _| model.refusal = None);
    if !host::close_before(from, TOGGLE, cx) {
        let toggled = toggle(&model, cx);
        return done(toggled, cx);
    }
    after_focus_left(
        true,
        toolcrab_platform::this_app_is_active,
        cx,
        move |_, cx| {
            let toggled = toggle(&model, cx);
            done(toggled, cx);
        },
    );
}

fn dispatch_on(from: Presentation, name: &'static str, id: &str, cx: &mut App) {
    host::dispatch_from(from, Command::new(name, json!({ "id": id })), cx);
}

fn dispatch_with(from: Presentation, name: &'static str, args: serde_json::Value, cx: &mut App) {
    host::dispatch_from(from, Command::new(name, args), cx);
}

/// A refused tag name, in the app's language.
fn name_text(error: &NameError) -> String {
    name_refusal(&toolcrab_ui::i18n::locale(), error)
}

/// The text fields, made on the first draw: an input needs the window.
struct Fields {
    search: Entity<InputState>,
    /// The new tag in a row's tag popover.
    new_tag: Entity<InputState>,
    /// The new name in the tags popover.
    rename: Entity<InputState>,
    /// The placeholders as last set, set again when the language changes.
    placeholders: [String; 2],
    _events: Vec<Subscription>,
}

/// The text editor of the open row.
struct Editor {
    /// The dictation edited.
    id: String,
    /// Its text when Edit was pressed or an action or undo last changed it, the ends trimmed;
    /// Save sends only a change of it.
    original: String,
    /// When `original` was taken ([`panel_actions::refreshed`]).
    stamp: Stamp,
    field: Entity<TextareaState>,
    /// Why the last Save was refused.
    error: Option<String>,
    /// The Save under way; until it ends the field is read-only and another one is ignored.
    saving: Change,
    _events: Subscription,
}

/// "Always write it this way" in the open row of dictation `id`, after a saved edit taught
/// `heard → written` ([`logic::replacement_offer`]).
struct Offer {
    id: String,
    heard: String,
    written: String,
}

/// What the tags popover of the chips row shows for one tag.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Manage {
    List,
    Rename(String),
    /// Asks once: a tag comes off every dictation.
    Delete(String),
    /// Asks once: the finished prompts are deleted.
    DeletePrompts,
}

pub struct DictationSection {
    model: Entity<DictationModel>,
    shared: Arc<Shared>,
    presentation: Presentation,
    /// Redraws the player's bar and time once; set again by each draw while a row plays in sight,
    /// so nothing ticks while the section is not drawn.
    tick: Option<Task<()>>,
    /// While recording: pushes the bands to `levels` and redraws every [`TICK`]. Ends by itself
    /// once the service stops recording, drawn or not, and clears `recording` so a new
    /// recording starts it again.
    meter: Option<Task<()>>,
    levels: Levels,
    /// The last draw saw a recording, until `meter` ends by itself: the edge that starts and
    /// stops `meter`.
    recording: bool,
    fields: Option<Fields>,
    narrow: Narrow,
    /// The list's items, made again when its [`ListSource`] changes.
    listing: Option<Listing>,
    rows: Rows<RowKey>,
    /// The open row whose height the list was last told about.
    measured_open: Option<String>,
    /// The row whose tag popover is open; its "+" stays shown.
    tagging: Option<String>,
    /// The row open to its whole text ([`logic::click_open`], [`logic::still_open`]).
    open: Option<String>,
    /// Why the tag popover's last name was refused.
    tag_error: Option<String>,
    /// Whether the tags popover is open.
    managing: bool,
    manage: Manage,
    /// Why the last change made in the tags popover was refused.
    manage_error: Option<String>,
    /// The open row's editor ([`logic::keeps_editor`]).
    editor: Option<Editor>,
    /// The row whose last text action or change of the replacements was refused, and why; until the
    /// next one or until the row closes.
    refused: Option<(String, String)>,
    /// The Delete of a dictation under way; until it ends no other one is sent.
    deleting: Change,
    /// The Retry of a dictation under way; until it ends no other one is sent.
    retrying: Change,
    /// The row whose Delete, Copy or Retry was refused, and why; until the next of these or until
    /// the dictation is gone.
    row_refused: Option<(String, String)>,
    /// The change under way of either popover of tags: a new tag, a new name, a tag or the finished
    /// prompts deleted. Until it ends another one is ignored, both fields are read-only, neither
    /// popover opens, closes or shows something else, and the list is not narrowed.
    changing: Change,
    /// The text action or undo sent from a row; until its outcome another one is ignored, but not
    /// Cancel.
    acting: Change,
    /// Until its row closes, Edit is pressed again, or it is taken or dismissed; a refused one
    /// comes back.
    offer: Option<Offer>,
    /// The open row as last drawn, while the search and chips keep it ([`logic::stops_playback`]).
    shown_open: Option<String>,
    /// The open row's progress bar, a click on which seeks.
    bar: toolcrab_ui::seek::SeekTrack,
    /// The width of the open row's line of text actions, measured at paint, in window pixels:
    /// the buttons that fit it are fitted by it on the next draw.
    actions_width: Rc<Cell<f32>>,
    drawn: Drawn,
    _model: Subscription,
}

impl DictationSection {
    fn new(
        model: Entity<DictationModel>,
        shared: Arc<Shared>,
        presentation: Presentation,
        cx: &mut Context<Self>,
    ) -> Self {
        let observed = cx.observe(&model, |_, _, cx| cx.notify());
        Self {
            model,
            shared,
            presentation,
            tick: None,
            meter: None,
            levels: Levels::default(),
            recording: false,
            fields: None,
            narrow: Narrow::default(),
            listing: None,
            rows: Rows::new(px(logic::ROW_HEIGHT + tokens::ROW_GAP)),
            measured_open: None,
            tagging: None,
            open: None,
            tag_error: None,
            managing: false,
            manage: Manage::List,
            manage_error: None,
            editor: None,
            refused: None,
            deleting: Change::default(),
            retrying: Change::default(),
            row_refused: None,
            changing: Change::default(),
            acting: Change::default(),
            offer: None,
            shown_open: None,
            bar: toolcrab_ui::seek::SeekTrack::default(),
            actions_width: Rc::default(),
            drawn: Drawn::FIRST,
            _model: observed,
        }
    }

    /// The height the section wants now.
    fn height(&self, cx: &App) -> f32 {
        let row_refused = self.row_refused.as_ref();
        wanted_height_in(self.drawn, row_refused.map(|(_, why)| why.as_str()), cx)
    }

    /// Fills its parent, unseen, and has `keep` put the parent's drawn size in [`Self::drawn`].
    fn measure(
        keep: fn(&mut Drawn, gpui::Size<Pixels>),
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let section = cx.weak_entity();
        canvas(
            move |bounds, window, cx| {
                window.defer(cx, move |_, cx| {
                    let _ = section.update(cx, |this, cx| {
                        let before = this.drawn;
                        keep(&mut this.drawn, bounds.size);
                        if this.drawn != before {
                            cx.notify();
                        }
                    });
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }

    /// Makes the fields on the first draw and follows a change of language.
    fn ensure_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let placeholders = [
            t!("dictation.section.search"),
            t!("dictation.section.new_tag"),
        ];
        if let Some(fields) = &mut self.fields {
            if fields.placeholders != placeholders {
                fields.placeholders = placeholders.clone();
                let [search, new_tag] = placeholders;
                fields
                    .search
                    .update(cx, |input, cx| input.set_placeholder(search, window, cx));
                fields
                    .new_tag
                    .update(cx, |input, cx| input.set_placeholder(new_tag, window, cx));
            }
            return;
        }
        let [search_text, new_tag_text] = placeholders.clone();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(search_text));
        let new_tag = cx.new(|cx| InputState::new(window, cx).placeholder(new_tag_text));
        let rename = cx.new(|cx| InputState::new(window, cx));
        let events = vec![
            cx.subscribe(&search, |this, search, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.narrow.query = search.read(cx).value().to_string();
                    this.rows.to_top();
                    cx.notify();
                }
            }),
            cx.subscribe_in(
                &new_tag,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => this.add_new_tag(window, cx),
                    InputEvent::Change if this.tag_error.is_some() => {
                        this.tag_error = None;
                        cx.notify();
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &rename,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => this.save_rename(window, cx),
                    InputEvent::Change if this.manage_error.is_some() => {
                        this.manage_error = None;
                        cx.notify();
                    }
                    _ => {}
                },
            ),
        ];
        self.fields = Some(Fields {
            search,
            new_tag,
            rename,
            placeholders,
            _events: events,
        });
    }

    /// A click on the text of row `id`: opens it to its whole text or closes it; while the
    /// editor has changes its row stays open ([`logic::click_open_editing`]).
    fn click_text(&mut self, id: &str, cx: &mut Context<Self>) {
        let listed = self.model.read(cx).listed.clone();
        if let Some(clicked) = listed.iter().find(|d| d.id == id) {
            let pinned = self.editor_changed(cx);
            self.open = logic::click_open_editing(self.open.as_deref(), clicked, pinned);
            cx.notify();
        }
    }

    fn editor_changed(&self, cx: &App) -> bool {
        self.editor.as_ref().is_some_and(|editor| {
            logic::edit_changed(&editor.original, &editor.field.read(cx).value())
        })
    }

    /// Edit on the open row `id`: its text in a multi-line field.
    fn start_edit(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let listed = self.model.read(cx).listed.clone();
        let Some(d) = listed.iter().find(|d| d.id == id) else {
            return;
        };
        let original = d.text.trim().to_string();
        let field = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, EDITOR_ROWS));
        field.update(cx, |input, cx| {
            input.set_value(original.clone(), window, cx);
            input.focus(window, cx);
        });
        let events =
            cx.subscribe_in(
                &field,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter {
                        secondary: true, ..
                    } => this.save_edit(window, cx),
                    InputEvent::Change => {
                        if let Some(editor) = this.editor.as_mut().filter(|e| e.error.is_some()) {
                            editor.error = None;
                            cx.notify();
                        }
                    }
                    _ => {}
                },
            );
        let stamp = self.actions_of(d, cx).stamp();
        self.editor = Some(Editor {
            id: id.to_string(),
            original,
            stamp,
            field,
            error: None,
            saving: Change::default(),
            _events: events,
        });
        self.offer = None;
        cx.notify();
    }

    fn actions_of(&self, d: &Dictation, cx: &App) -> ReviewActions {
        let state = &self.model.read(cx).text_actions;
        ReviewActions::of_dictation(state, &d.id, Some(d))
    }

    /// Gives the editor the text an action or an undo made, as its new original, so a later
    /// Save compares against what the dictation holds.
    fn refresh_editor(
        &mut self,
        listed: &[Dictation],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(d) = self
            .editor
            .as_ref()
            .and_then(|editor| listed.iter().find(|d| d.id == editor.id))
        else {
            return;
        };
        let actions = self.actions_of(d, cx);
        let Some(editor) = self
            .editor
            .as_mut()
            .filter(|editor| panel_actions::refreshed(editor.stamp, &actions))
        else {
            return;
        };
        editor.original = d.text.trim().to_string();
        editor.stamp = actions.stamp();
        editor.error = None;
        let text = editor.original.clone();
        editor
            .field
            .update(cx, |input, cx| input.set_value(text, window, cx));
    }

    /// A click in the text actions of the open row `id`: an action runs on the editor's text
    /// while it is open, else on the saved one; `translate` is the Translate button painted. While
    /// the click before is under way only Cancel is taken.
    fn action_click(
        &mut self,
        id: &str,
        translate: &Translate,
        click: GroupClick,
        cx: &mut Context<Self>,
    ) {
        let cancels = matches!(click, GroupClick::Cancel);
        if self.acting.under_way() && !cancels {
            return;
        }
        let editor = self
            .editor
            .as_ref()
            .filter(|editor| editor.id == id)
            .map(|editor| editor.field.read(cx).value().to_string());
        let command = match click {
            GroupClick::Run(action) => run_command(id, &action, editor.as_deref()),
            GroupClick::Translate(code) => translate_command(id, &code, editor.as_deref()),
            GroupClick::TranslateTo(code) => {
                translate_to(translate, &code, cx);
                translate_command(id, &code, editor.as_deref())
            }
            GroupClick::Undo => undo_command(id),
            GroupClick::Cancel => panel_actions::cancel_command(),
        };
        let change = self.send_from_row(id, command, cx);
        if !cancels {
            self.acting = change;
        }
    }

    /// [`logic::row_actions`] of the open row, whose buttons take no click while the last one is
    /// under way.
    fn row_actions(
        &self,
        d: &Dictation,
        actions: &ReviewActions,
        typed: Option<&str>,
        fit: usize,
    ) -> Option<RowActions> {
        let mut row = logic::row_actions(d, actions, typed, fit)?;
        if let Left::Actions { enabled, undo, .. } = &mut row.left
            && self.acting.under_way()
        {
            *enabled = false;
            if let Some(undo) = undo {
                undo.enabled = false;
            }
        }
        Some(row)
    }

    /// Sends `command`, a change from the open row `id`, which shows why it was refused.
    fn send_from_row(&mut self, id: &str, command: Command, cx: &mut Context<Self>) -> Change {
        self.refused = None;
        let id = id.to_string();
        send_detached(command, cx, |view: &mut Self, reason, _| {
            view.refused = Some((id, reason));
        })
    }

    /// Delete in the menu of row `id`: the row goes when it is deleted, and says why when it is
    /// refused.
    ///
    /// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
    fn delete_row(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.deleting.under_way() {
            return;
        }
        self.deleting = self.send_for_row(DELETE, id, cx);
    }

    /// Retry of row `id`, which says why when it is refused.
    fn retry_row(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.retrying.under_way() {
            return;
        }
        self.retrying = self.send_for_row(RETRY, id, cx);
    }

    /// Sends command `name` for the dictation `id`; its row says why when it is refused.
    ///
    /// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
    fn send_for_row(&mut self, name: &'static str, id: &str, cx: &mut Context<Self>) -> Change {
        self.set_row_refused(None);
        let id = id.to_string();
        let command = Command::new(name, json!({ "id": id }));
        send_detached(command, cx, |view: &mut Self, reason, _| {
            view.set_row_refused(Some((id, reason)));
        })
    }

    /// The rows it stood under and stands under now are measured again: they may be out of view.
    fn set_row_refused(&mut self, refused: Option<(String, String)>) {
        let before = std::mem::replace(&mut self.row_refused, refused);
        for (id, _) in before.iter().chain(&self.row_refused) {
            if let Some(ix) = self.listing.as_ref().and_then(|l| l.item_of(id)) {
                self.rows.remeasure(ix);
            }
        }
    }

    fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        self.editor = None;
        cx.notify();
    }

    /// Save: an empty text keeps the editor with the refusal; the same text just closes it; a
    /// change is sent, and the editor stays with the reason when it is refused, so nothing typed is
    /// lost.
    fn save_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.editor else {
            return;
        };
        if editor.saving.under_way() {
            return;
        }
        let typed = editor.field.read(cx).value().to_string();
        match logic::save_edit(&editor.original, &typed) {
            Save::Empty => editor.error = Some(t!(EDIT_EMPTY)),
            Save::Unchanged => self.editor = None,
            Save::Send(text) => {
                let args = json!({ "id": editor.id, "text": text });
                let before = editor.original.clone();
                send_and_wait(
                    self,
                    |view| {
                        let editor = view.editor.as_mut()?;
                        Some((&mut editor.saving, &mut editor.error))
                    },
                    Command::new(EDIT, args),
                    window,
                    cx,
                    move |view, outcome, _, cx| view.edit_saved(&before, &text, outcome, cx),
                );
            }
        }
        cx.notify();
    }

    /// The end of the open editor's Save of `text` over `before`, which the editor may not hold as
    /// its original any more.
    fn edit_saved(
        &mut self,
        before: &str,
        text: &str,
        outcome: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        let Some(mut editor) = self.editor.take() else {
            return;
        };
        match outcome {
            Ok(()) => {
                let known = {
                    let m = self.model.read(cx);
                    logic::known_replacements(&m.replacements, m.builtin_on, &m.builtin_off)
                };
                self.offer =
                    logic::replacement_offer(before, text, &known).map(|(heard, written)| Offer {
                        id: editor.id,
                        heard,
                        written,
                    });
            }
            Err(reason) => {
                editor.error = Some(reason);
                self.editor = Some(editor);
            }
        }
        cx.notify();
    }

    /// Always on the offer: adds its pair and hides it. A refused one is offered again, unless an
    /// editor or a newer offer is there by then.
    ///
    /// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
    fn take_offer(&mut self, cx: &mut Context<Self>) {
        let Some(offer) = self.offer.take() else {
            return;
        };
        self.refused = None;
        let args = json!({ "heard": offer.heard, "written": offer.written });
        let command = Command::new(REPLACEMENT_ADD, args);
        send_detached(command, cx, |view: &mut Self, reason, _| {
            view.refused = Some((offer.id.clone(), reason));
            if view.editor.is_none() && view.offer.is_none() {
                view.offer = Some(offer);
            }
        });
    }

    fn dismiss_offer(&mut self, cx: &mut Context<Self>) {
        self.offer = None;
        cx.notify();
    }

    fn toggle_chip(&mut self, chip: &ChipId, cx: &mut Context<Self>) {
        if self.changing.under_way() {
            return;
        }
        self.narrow.toggle(chip);
        self.rows.to_top();
        cx.notify();
    }

    /// Opens the tag popover of a row (`Some`), its field empty, or closes it; does nothing while
    /// a change of the tags is under way, whose refusal shows where it was made.
    ///
    /// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
    fn set_tagging(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.changing.under_way() {
            cx.notify();
            return;
        }
        self.tagging = id;
        self.tag_error = None;
        if let Some(fields) = &self.fields {
            fields
                .new_tag
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        cx.notify();
    }

    /// Adds the tag named in the popover's field to the row it is open for and closes the
    /// popover; a refused name stays with its error.
    fn add_new_tag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.changing.under_way() {
            return;
        }
        let (Some(id), Some(fields)) = (self.tagging.clone(), &self.fields) else {
            return;
        };
        let typed = fields.new_tag.read(cx).value().to_string();
        match logic::name_to_add(&typed) {
            Ok(name) => {
                let args = json!({ "id": id, "tag": name });
                send_and_wait(
                    self,
                    |view| Some((&mut view.changing, &mut view.tag_error)),
                    Command::new(TAG_ADD, args),
                    window,
                    cx,
                    |view, outcome, window, cx| match outcome {
                        Ok(()) => view.set_tagging(None, window, cx),
                        Err(reason) => view.tag_error = Some(reason),
                    },
                );
            }
            Err(error) => {
                self.tag_error = Some(name_text(&error));
                cx.notify();
            }
        }
    }

    fn start_rename(&mut self, id: &str, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.changing.under_way() {
            return;
        }
        self.set_manage(Manage::Rename(id.to_string()), cx);
        if let Some(fields) = &self.fields {
            let name = name.to_string();
            fields.rename.update(cx, |input, cx| {
                input.set_value(name, window, cx);
                input.focus(window, cx);
            });
        }
        cx.notify();
    }

    /// Sends the new name and goes back to the list of tags; a refused name stays with its error.
    fn save_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.changing.under_way() {
            return;
        }
        let (Manage::Rename(id), Some(fields)) = (self.manage.clone(), &self.fields) else {
            return;
        };
        let typed = fields.rename.read(cx).value().to_string();
        let tags = self.model.read(cx).tags.clone();
        match logic::name_to_rename(&tags, &id, &typed) {
            Ok(name) => {
                let args = json!({ "tag": id, "name": name });
                self.send_managed(Command::new(TAG_RENAME, args), window, cx);
            }
            Err(error) => self.manage_error = Some(name_text(&error)),
        }
        cx.notify();
    }

    /// Sends `command`, a change made in the tags popover, which then shows the list of tags; a
    /// refused one leaves the name or the question there with the reason.
    ///
    /// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
    fn send_managed(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        send_and_wait(
            self,
            |view| Some((&mut view.changing, &mut view.manage_error)),
            command,
            window,
            cx,
            |view, outcome, _, cx| match outcome {
                Ok(()) => view.set_manage(Manage::List, cx),
                Err(reason) => view.manage_error = Some(reason),
            },
        );
    }

    /// The tags popover opened or closed; as [`Self::set_tagging`].
    fn set_managing(&mut self, open: bool, cx: &mut Context<Self>) {
        if !self.changing.under_way() {
            self.managing = open;
        }
        self.set_manage(Manage::List, cx);
    }

    /// What the tags popover shows; as [`Self::set_tagging`].
    fn set_manage(&mut self, manage: Manage, cx: &mut Context<Self>) {
        if self.changing.under_way() {
            cx.notify();
            return;
        }
        self.manage = manage;
        self.manage_error = None;
        cx.notify();
    }

    /// The click on the main button.
    fn press(&mut self, cx: &mut Context<Self>) {
        let done = Box::new(|_, _: &mut App| {});
        toggle_from(self.presentation, self.model.clone(), done, cx);
    }

    fn meter(&self, paused: bool, cx: &App) -> gpui::Div {
        let meter = level_meter(&self.levels, paused, cx);
        let time = div()
            .min_w(px(44.0))
            .text_size(px(tokens::TEXT_BODY))
            .font_features(FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
            .child(elapsed_text(self.shared.elapsed().unwrap_or_default()));
        h_flex()
            .flex_none()
            .gap_2()
            .items_center()
            .child(meter)
            .child(time)
    }

    /// The button, the meter while recording, and the lines under them.
    ///
    /// Decision record: `docs/adr/0096-section-and-row-layout.md`.
    fn top(&self, steps: &[Step], cx: &mut Context<Self>) -> gpui::Div {
        let model = self.model.read(cx);
        let state = main_button(model.phase, model.model.is_some(), steps);
        let button = Button::new("dictation-main")
            .debug_selector(|| "dictation-main".into())
            .large()
            .h(px(logic::BUTTON_HEIGHT))
            .flex_1();
        let button = match state {
            MainButton::Dictate { blocked } => button
                .primary()
                .icon(Lucide::MicAudioLines)
                .label(t!("dictation.section.dictate"))
                .disabled(blocked.is_some()),
            MainButton::Stop => button
                .danger()
                .icon(Lucide::Square)
                .label(t!("dictation.section.stop")),
            MainButton::Transcribing => button
                .loading(true)
                .label(t!("dictation.panel.transcribing"))
                .disabled(true),
        }
        .on_first_click(cx.listener(|view, _, _, cx| view.press(cx)));
        let paused = model.paused;
        let recording = state == MainButton::Stop;
        let pause = recording.then(|| {
            let (icon, tooltip, command) = panel::pause_control(paused);
            let from = self.presentation;
            Button::new("dictation-pause")
                .debug_selector(|| "dictation-pause".into())
                .large()
                .h(px(logic::BUTTON_HEIGHT))
                .w(px(logic::BUTTON_HEIGHT))
                .icon(icon)
                .tooltip(toolcrab_ui::tooltip::text(t!(tooltip)))
                .on_first_click(move |_, _, cx| dispatch_with(from, command, json!({}), cx))
        });
        let row = h_flex()
            .gap(px(tokens::GAP))
            .items_center()
            .child(button)
            .children(pause)
            .when(recording, |row| row.child(self.meter(paused, cx)));
        let theme = cx.theme();
        let small = |text: String, color| {
            div()
                .text_size(px(tokens::TEXT_SMALL))
                .text_color(color)
                .child(text)
        };
        let mut block = v_flex().gap(px(TOP_LINE_GAP)).child(row);
        if let MainButton::Dictate {
            blocked: Some(blocker),
        } = state
        {
            let text = blocker_text(blocker);
            block = block.child(failure_line(START_BLOCKED, Tone::Warning, text, cx));
        } else if let Some(paused_for) = paused.then(|| self.shared.paused_for()).flatten() {
            block = block.child(small(panel::paused_text(paused_for), theme.warning));
        } else {
            let settings = dictation_settings(cx);
            let delivery = logic::delivery(
                settings.copy,
                settings.auto_paste,
                toolcrab_platform::capabilities().offers(Some(Capability::SyntheticPaste)),
            );
            let key = has_hotkeys().then(|| panel::hotkey(cx)).flatten();
            let in_window = self.presentation == Presentation::Window;
            block = block.child(small(
                logic::hint(in_window, delivery, key.as_deref()),
                theme.muted_foreground,
            ));
        }
        let failures = top_failures(model);
        block.children(failures.map(|(id, tone, text)| failure_line(id, tone, text, cx)))
    }

    /// One setup step: its mark, title and line, and its control nearest the right edge.
    fn step(&self, step: &Step, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (icon, color) = if step.done() {
            (Lucide::CircleCheck, theme.success)
        } else if step.keeps_open() {
            (Lucide::CircleAlert, theme.warning)
        } else {
            (Lucide::CircleAlert, theme.muted_foreground)
        };
        let (title, line, control): (String, String, Option<AnyElement>) = match step {
            Step::Model { .. } => {
                let change = Button::new("dictation-step-model-change")
                    .debug_selector(|| "dictation-step-model-change".into())
                    .ghost()
                    .xsmall()
                    .label(t!("dictation.section.change"))
                    .tooltip(toolcrab_ui::tooltip::text(t!(
                        "dictation.section.change_tooltip"
                    )))
                    .on_first_click(|_, _, cx| host::show_settings(ID, cx));
                (
                    t!("dictation.section.step_model"),
                    model_label(dictation_settings(cx).model().id),
                    Some(change.into_any_element()),
                )
            }
            Step::Microphone { done: true, .. } => (
                t!("dictation.section.step_microphone"),
                t!("dictation.section.microphone_allowed"),
                None,
            ),
            Step::Microphone {
                can_request: true, ..
            } => (
                t!("dictation.section.step_microphone"),
                t!("dictation.section.microphone_ask"),
                Some(
                    Button::new("dictation-step-mic-allow")
                        .primary()
                        .small()
                        .label(t!("dictation.section.allow"))
                        .on_first_click(|_, _, cx| allow_microphone(cx))
                        .into_any_element(),
                ),
            ),
            Step::Microphone { .. } => (
                t!("dictation.section.step_microphone"),
                t!("dictation.section.microphone_blocked"),
                Some(
                    Button::new("dictation-step-mic-open")
                        .small()
                        .label(t!("audio.microphone_permission.open"))
                        .tooltip(toolcrab_ui::tooltip::text(t!(
                            "audio.microphone_permission.open_tooltip"
                        )))
                        .on_first_click(|_, _, cx| allow_microphone(cx))
                        .into_any_element(),
                ),
            ),
            Step::Paste { done: true } => (
                t!("dictation.section.step_paste"),
                t!("dictation.section.microphone_allowed"),
                None,
            ),
            Step::Paste { done: false } => (
                t!("dictation.section.step_paste"),
                t!("dictation.section.paste_ask"),
                Some(
                    Button::new("dictation-step-paste-allow")
                        .primary()
                        .small()
                        .label(t!("dictation.section.allow"))
                        .tooltip(toolcrab_ui::tooltip::text(t!(
                            "settings.clipboard.allow_accessibility_tooltip"
                        )))
                        .on_first_click(|_, _, cx| {
                            permission::ask(permission::Asked::Accessibility, cx)
                        })
                        .into_any_element(),
                ),
            ),
            Step::Hotkey { key: Some(key) } => {
                (t!("dictation.section.step_hotkey"), key.clone(), None)
            }
            Step::Hotkey { key: None } => (
                t!("dictation.section.step_hotkey"),
                t!("dictation.section.hotkey_none"),
                Some(
                    Button::new("dictation-step-hotkey-set")
                        .debug_selector(|| "dictation-step-hotkey-set".into())
                        .small()
                        .label(t!("dictation.section.set_key"))
                        .on_first_click(|_, _, cx| host::show_settings(ID, cx))
                        .into_any_element(),
                ),
            ),
        };
        let line_id = SharedString::from(format!("dictation-step-line-{title}"));
        let header = h_flex()
            .min_h(px(logic::STEP_HEIGHT))
            .gap(px(tokens::GAP))
            .items_center()
            .child(Icon::from(icon).small().text_color(color))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(tokens::TEXT_BODY))
                            .truncate()
                            .child(title),
                    )
                    .child(
                        tooltip::tipped(div().id(line_id), &line)
                            .debug_selector(|| "dictation-step-line".into())
                            .text_size(px(tokens::TEXT_SMALL))
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(line),
                    ),
            )
            .children(control);
        let mut block = v_flex().child(header);
        if matches!(step, Step::Model { done: false }) {
            let row = h_flex()
                .debug_selector(|| "dictation-step-model-state".into())
                .relative()
                .flex_none()
                .pl(px(16.0 + tokens::GAP))
                .min_h(px(logic::MODEL_STATE_HEIGHT));
            block = block.child(model_state(row, cx).child(Self::measure(
                |drawn, size| drawn.model_state = size.height.into(),
                cx,
            )));
        }
        if let Some(hint) = paste_hint(step, cx) {
            block = block.child(
                tooltip::tipped(div().id("dictation-paste-hint"), &hint)
                    .pl(px(16.0 + tokens::GAP))
                    .h(px(logic::PASTE_HINT_HEIGHT))
                    .text_size(px(tokens::TEXT_SMALL))
                    .line_height(px(logic::LINE_HEIGHT))
                    .text_color(theme.muted_foreground)
                    .line_clamp(2)
                    .child(hint),
            );
        }
        block.into_any_element()
    }

    fn setup_block(&self, steps: &[Step], cx: &mut Context<Self>) -> Option<gpui::Div> {
        if steps.is_empty() {
            return None;
        }
        let theme = cx.theme();
        let title = div()
            .h(px(logic::LINE_HEIGHT))
            .text_size(px(tokens::TEXT_SMALL))
            .text_color(theme.muted_foreground)
            .child(t!("dictation.section.setup"));
        let border = theme.border;
        let rows: Vec<AnyElement> = steps.iter().map(|step| self.step(step, cx)).collect();
        Some(
            v_flex().child(title).child(
                v_flex()
                    .px_2()
                    .rounded(px(tokens::RADIUS_CONTROL))
                    .border_1()
                    .border_color(border)
                    .children(rows),
            ),
        )
    }

    /// One row: its text (or the snippet around a search's match, the match marked), its time,
    /// status and tags; then Try again when it failed, "+" for its tags (shown on hover or while
    /// open), More and Copy nearest the edge. What it failed on stands whole under all of that,
    /// across the row. A click on the text of a row with words
    /// (`expandable`) opens it: `text` is then its whole text ([`logic::full_text`]), wrapped and
    /// scrolling past [`logic::OPEN_TEXT_MAX_HEIGHT`], with a chevron before the time saying so,
    /// and `open` holds its editor (in place of the text, when editing) and its controls.
    ///
    /// Decision record: `docs/adr/0096-section-and-row-layout.md`.
    #[expect(
        clippy::too_many_arguments,
        reason = "the list works out the text, the editor and the tags from its own state first; the row only lays them out"
    )]
    fn row(
        &self,
        id: &str,
        row: RowView,
        text: Option<(String, Vec<Range<usize>>)>,
        expandable: bool,
        open: Option<(Option<AnyElement>, AnyElement)>,
        tags: Vec<Tag>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (editing, controls) = match open {
            Some((editing, controls)) => (editing, Some(controls)),
            None => (None, None),
        };
        let open = controls.is_some();
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let status_id = SharedString::from(format!("dictation-status-{id}"));
        let is_failed = matches!(row.status, Status::Failed(_));
        let (failure, status) = match status_text(&row.status) {
            Some(text) if is_failed => (Some(text), None),
            status => (None, status),
        };
        let failure = failure.map(|text| {
            let name = SharedString::from(format!("dictation-failure-{id}"));
            v_flex()
                .id(name.clone())
                .debug_selector(|| name.to_string())
                .child(failure_line(ROW_FAILURE, Tone::Error, text, cx))
        });
        let status = status.map(|text| {
            h_flex()
                .gap_1()
                .min_w_0()
                .items_center()
                .when(matches!(row.status, Status::Transcribing), |line| {
                    line.child(Spinner::new().xsmall().color(muted))
                })
                .child(
                    tooltip::tipped(div().id(status_id), &text)
                        .debug_selector(|| "dictation-row-status".into())
                        .min_w_0()
                        .truncate()
                        .text_color(muted)
                        .child(text),
                )
        });
        let mark = HighlightStyle {
            background_color: Some(theme.warning.opacity(0.35)),
            font_weight: Some(gpui::FontWeight::SEMIBOLD),
            ..HighlightStyle::default()
        };
        let text: Option<AnyElement> = match text {
            Some((text, ranges)) => Some(
                StyledText::new(text)
                    .with_highlights(ranges.into_iter().map(|range| (range, mark)))
                    .into_any_element(),
            ),
            None if !row.text.is_empty() => Some(row.text.clone().into_any_element()),
            None => None,
        };
        let element = |name: &str| SharedString::from(format!("dictation-{name}-{id}"));
        let text = editing.or_else(|| {
            text.map(|text| {
                let block = div().text_size(px(tokens::TEXT_BODY));
                if open {
                    block
                        .id(element("text"))
                        .max_h(px(logic::OPEN_TEXT_MAX_HEIGHT))
                        .overflow_y_chained()
                        .child(text)
                        .into_any_element()
                } else {
                    block
                        .line_clamp(2)
                        .text_ellipsis()
                        .child(text)
                        .into_any_element()
                }
            })
        });
        let chips = tags.into_iter().map(|tag| {
            let chip = if tag.is_system() {
                TagChip::info().outline()
            } else {
                TagChip::secondary()
            };
            chip.xsmall()
                .flex_none()
                .child(logic::short_name(&tag.name))
        });
        let chevron = div()
            .w(px(CHEVRON_WIDTH))
            .flex_none()
            .when(expandable, |slot| {
                let icon = if open {
                    Lucide::ChevronUp
                } else {
                    Lucide::ChevronDown
                };
                slot.child(Icon::from(icon).xsmall().text_color(muted))
            });
        let meta = h_flex()
            .gap_1()
            .min_w_0()
            .overflow_hidden()
            .items_center()
            .text_size(px(tokens::TEXT_SMALL))
            .child(chevron)
            .child(div().flex_none().text_color(muted).child(row.meta.clone()))
            .when(row.edited, |line| {
                line.child(div().flex_none().text_color(muted).child("·"))
                    .child(
                        div()
                            .flex_none()
                            .text_color(muted)
                            .child(t!("dictation.section.edited")),
                    )
            })
            .when_some(status, |line, status| {
                line.child(div().flex_none().text_color(muted).child("·"))
                    .child(status)
            })
            .children(chips);
        let toggle = || {
            let id = id.to_string();
            cx.listener(move |view: &mut Self, _: &gpui::ClickEvent, _, cx| {
                view.click_text(&id, cx)
            })
        };
        let (meta_inside, meta_below) = if open {
            (None, Some(meta))
        } else {
            (Some(meta), None)
        };
        let body = v_flex()
            .id(element("body"))
            .debug_selector(|| element("body").to_string())
            .flex_1()
            .min_w_0()
            .gap_0p5()
            .children(text)
            .children(meta_inside)
            .when(expandable, |body| {
                body.cursor_pointer().on_first_click(toggle())
            });
        let meta_below = meta_below.map(|meta| {
            meta.id(element("meta"))
                .debug_selector(|| element("meta").to_string())
                .when(expandable, |meta| {
                    meta.cursor_pointer().on_first_click(toggle())
                })
        });
        let retry = row.can_retry.then(|| {
            let id = id.to_string();
            Button::new(element("retry"))
                .debug_selector(|| element("retry").to_string())
                .xsmall()
                .label(t!("settings.model.retry"))
                .disabled(self.retrying.under_way())
                .on_first_click(cx.listener(move |view, _, _, cx| view.retry_row(&id, cx)))
        });
        let menu_id = id.to_string();
        let view = cx.entity().downgrade();
        let more_selector = element("more").to_string();
        let more = icon_button(
            element("more"),
            Lucide::Ellipsis,
            t!("dictation.section.more"),
        )
        .debug_selector(move || more_selector)
        .disabled(self.deleting.under_way())
        .menu_on_first_click(Anchor::TopRight, move |menu, _, _| {
            let (id, view) = (menu_id.clone(), view.clone());
            menu.item(
                PopupMenuItem::new(t!("dictation.section.delete"))
                    .icon(Lucide::Trash)
                    .on_first_click(move |_, _, cx| {
                        let _ = view.update(cx, |view, cx| view.delete_row(&id, cx));
                    }),
            )
        });
        let copy_id = id.to_string();
        let acting = self
            .model
            .read(cx)
            .text_actions
            .running
            .as_ref()
            .is_some_and(|r| r.id == id);
        let copy = icon_button(element("copy"), Lucide::Copy, t!("dictation.section.copy"))
            .debug_selector(|| element("copy").to_string())
            .disabled(!row.can_copy || acting)
            .on_first_click(cx.listener(move |view, _, _, cx| {
                view.send_for_row(COPY, &copy_id, cx);
            }));
        let refused = self
            .row_refused
            .as_ref()
            .filter(|(refused, _)| refused == id)
            .map(|(_, reason)| failure_line(ROW_REFUSED, Tone::Error, reason.clone(), cx));
        let group = element("row");
        let tagging = self.tagging.as_deref() == Some(id);
        let line = h_flex()
            .gap(px(tokens::GAP))
            .map(|line| {
                if tagging || open {
                    line.items_start()
                } else {
                    line.items_center()
                }
            })
            .child(body)
            .children(retry)
            .child(
                div()
                    .when(!tagging, |plus| plus.opacity(0.0))
                    .group_hover(group.clone(), |plus| plus.opacity(1.0))
                    .child(self.tag_popover(id, cx)),
            )
            .child(more)
            .child(copy);
        v_flex()
            .group(group)
            .px_2()
            .py_1()
            .gap_0p5()
            .rounded(px(tokens::RADIUS_CONTROL))
            .hover(|row| row.bg(theme.muted.opacity(0.5)))
            .child(line)
            .children(controls)
            .children(meta_below)
            .children(failure)
            .children(refused)
            .into_any_element()
    }

    /// The open row of `d`: what stands in place of its text (the answer of a text action at work,
    /// else its editor while editing), and its controls. A click in the editor or the controls does
    /// not close the row.
    ///
    /// Decision record: `docs/adr/0096-section-and-row-layout.md`.
    fn open_parts(
        &self,
        d: &Dictation,
        window: &Window,
        cx: &Context<Self>,
    ) -> (Option<AnyElement>, AnyElement) {
        let from = self.presentation;
        let theme = cx.theme();
        let model = self.model.read(cx);
        let player = logic::player(
            d,
            model.playing.as_ref(),
            self.shared.play_position(),
            model.recording,
        );
        let editor = self.editor.as_ref().filter(|editor| editor.id == d.id);
        let taught = logic::learned_lines(&d.learned, &model.replacements);
        let element = |name: &str| SharedString::from(format!("dictation-{name}-{}", d.id));
        let actions = self.actions_of(d, cx);
        let typed = editor.map(|editor| editor.field.read(cx).value().to_string());
        let translate = panel_actions::translate(
            actions.source.as_deref(),
            actions.tagged.as_deref(),
            &dictation_settings(cx),
        );
        let measured = Measured::of(&actions.row(), &translate, window);
        let fit = measured.fit(
            panel_actions::beside_undo(f64::from(self.actions_width.get()))
                - panel_actions::translate_room(measured.translate()),
        );
        let row_actions = self.row_actions(d, &actions, typed.as_deref(), fit);
        let locked = row_actions.as_ref().is_some_and(|r| r.locked);
        let keep_open = |block: gpui::Div| {
            block.on_each_press(Some(MouseButton::Left), |_, _, cx| cx.stop_propagation())
        };
        let player_part = match player {
            Player::Gone => tooltip::tipped(div().id(element("audio-gone")), t!(AUDIO_GONE))
                .debug_selector(|| "dictation-audio-gone".into())
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(tokens::TEXT_SMALL))
                .text_color(theme.muted_foreground)
                .child(t!(AUDIO_GONE))
                .into_any_element(),
            Player::Controls {
                playing,
                can_play,
                at_ms,
                duration_ms,
            } => {
                let id = d.id.clone();
                let button = if playing {
                    icon_button(
                        element("play-stop"),
                        Lucide::Square,
                        t!("dictation.section.play_stop"),
                    )
                    .debug_selector(|| element("play-stop").to_string())
                    .on_first_click(move |_, _, cx| dispatch_with(from, PLAY_STOP, json!({}), cx))
                } else {
                    let tooltip = if can_play {
                        t!("dictation.section.play")
                    } else {
                        t!(PLAY_RECORDING)
                    };
                    let id = id.clone();
                    icon_button(element("play"), Lucide::Play, tooltip)
                        .debug_selector(|| element("play").to_string())
                        .disabled(!can_play)
                        .on_first_click(move |_, _, cx| dispatch_on(from, PLAY, &id, cx))
                };
                let track = self
                    .bar
                    .element(element("seek"), can_play, move |x, width, _, cx| {
                        if let Some(from_ms) = logic::seek_ms(x, width, duration_ms) {
                            dispatch_with(from, PLAY, json!({ "id": id, "from_ms": from_ms }), cx);
                        }
                    })
                    .flex_1()
                    .min_w(px(SEEK_MIN_WIDTH))
                    .h(px(logic::OPEN_CONTROLS_HEIGHT))
                    .child(
                        Progress::new(element("progress"))
                            .xsmall()
                            .value(logic::progress(at_ms, duration_ms) * 100.0),
                    );
                let time = div()
                    .flex_none()
                    .whitespace_nowrap()
                    .text_size(px(tokens::TEXT_SMALL))
                    .text_color(theme.muted_foreground)
                    .font_features(FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
                    .child(logic::play_time(at_ms, duration_ms));
                h_flex()
                    .flex_1()
                    .gap_1()
                    .items_center()
                    .child(button)
                    .child(track)
                    .child(time)
                    .into_any_element()
            }
        };
        let edit = (editor.is_none() && logic::can_edit(d)).then(|| {
            let id = d.id.clone();
            Button::new(element("edit"))
                .xsmall()
                .ghost()
                .label(t!("dictation.section.edit"))
                .disabled(locked)
                .on_first_click(
                    cx.listener(move |view, _, window, cx| view.start_edit(&id, window, cx)),
                )
        });
        let review_open = model.review.is_some();
        let go_on = (editor.is_none()
            && logic::can_continue(d, model.recording, review_open, actions.acting()))
        .then(|| {
            let id = d.id.clone();
            Button::new(element("continue"))
                .debug_selector(|| element("continue").to_string())
                .xsmall()
                .ghost()
                .label(t!("dictation.panel.continue"))
                .on_first_click(move |_, _, cx| dispatch_on(from, REVIEW_CONTINUE, &id, cx))
        });
        let buttons = (edit.is_some() || go_on.is_some()).then(|| {
            h_flex()
                .flex_none()
                .ml_auto()
                .gap_1()
                .items_center()
                .children(edit)
                .children(go_on)
        });
        let mut controls = v_flex().gap_0p5().child(
            h_flex()
                .flex_wrap()
                .min_h(px(logic::OPEN_CONTROLS_HEIGHT))
                .gap_1()
                .items_center()
                .child(player_part)
                .children(buttons),
        );
        let mut answer = None;
        if let Some(row_actions) = row_actions {
            controls = controls.children(self.actions_line(
                d,
                &row_actions.left,
                &actions,
                measured,
                &translate,
                cx,
            ));
            controls = controls.children(row_actions.line.map(|line| {
                let shell = match line {
                    Line::GetModel => h_flex()
                        .h(px(logic::OPEN_CONTROLS_HEIGHT))
                        .gap_1()
                        .items_center(),
                    Line::Failed(_) => div(),
                };
                shell
                    .text_size(px(tokens::TEXT_SMALL))
                    .text_color(theme.muted_foreground)
                    .children(line_content(
                        &line,
                        element("get-model"),
                        panel_actions::open_text_settings,
                        (element("get-model-line"), &|id, tip, whole| {
                            div()
                                .id(id)
                                .debug_selector(|| "dictation-get-model-line".into())
                                .min_w_0()
                                .child(whole)
                                .when_some(tip, tooltip::tipped)
                                .into_any_element()
                        }),
                    ))
            }));
            let (text, color) = match row_actions.shows {
                FieldShows::Field => (None, theme.foreground),
                FieldShows::Answer(text) => (Some(text), theme.foreground),
                FieldShows::Waiting => (
                    Some(typed.clone().unwrap_or_else(|| d.text.trim().to_string())),
                    theme.muted_foreground,
                ),
            };
            answer = text.map(|text| {
                div()
                    .id(element("answer"))
                    .max_h(px(logic::OPEN_TEXT_MAX_HEIGHT))
                    .overflow_y_chained()
                    .text_size(px(tokens::TEXT_BODY))
                    .text_color(color)
                    .child(text)
                    .into_any_element()
            });
        }
        if let Some(offer) = self.offer.as_ref().filter(|offer| offer.id == d.id) {
            let text = t!(
                "dictation.section.replace_offer",
                heard = offer.heard.as_str(),
                written = offer.written.as_str()
            );
            controls = controls.child(
                h_flex()
                    .min_h(px(logic::OPEN_CONTROLS_HEIGHT))
                    .gap_1()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(tokens::TEXT_SMALL))
                            .child(text),
                    )
                    .child(
                        Button::new(element("replace-always"))
                            .debug_selector(|| "dictation-replace-always".into())
                            .xsmall()
                            .info()
                            .label(t!("dictation.section.replace_always"))
                            .on_first_click(cx.listener(|view, _, _, cx| view.take_offer(cx))),
                    )
                    .child(
                        icon_button(
                            element("replace-dismiss"),
                            Lucide::X,
                            t!("dictation.section.replace_dismiss"),
                        )
                        .debug_selector(|| "dictation-replace-dismiss".into())
                        .on_first_click(cx.listener(|view, _, _, cx| view.dismiss_offer(cx))),
                    ),
            );
        }
        for pair in taught {
            let text = t!(
                "dictation.section.learned",
                heard = pair.heard.as_str(),
                written = pair.written.as_str()
            );
            let heard = pair.heard;
            let row = d.id.clone();
            let remove = element(&format!("learned-remove-{heard}"));
            let selector = format!("learned-remove-{heard}");
            controls = controls.child(
                h_flex()
                    .min_h(px(logic::OPEN_CONTROLS_HEIGHT))
                    .gap_1()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(tokens::TEXT_SMALL))
                            .child(text),
                    )
                    .child(
                        Button::new(remove)
                            .debug_selector(move || selector)
                            .xsmall()
                            .outline()
                            .label(t!("dictation.section.learned_remove"))
                            .on_first_click(cx.listener(move |view, _, _, cx| {
                                let args = json!({ "heard": heard });
                                let command = Command::new(REPLACEMENT_REMOVE, args);
                                view.send_from_row(&row, command, cx);
                            })),
                    ),
            );
        }
        let mut field = None;
        if let Some(editor) = editor {
            let saving = editor.saving.under_way();
            controls = controls.child(
                h_flex()
                    .h(px(logic::OPEN_CONTROLS_HEIGHT))
                    .gap_1()
                    .items_center()
                    .justify_end()
                    .child(
                        Button::new(element("edit-cancel"))
                            .debug_selector(|| "dictation-edit-cancel".into())
                            .xsmall()
                            .ghost()
                            .label(t!("dictation.section.cancel"))
                            .disabled(saving)
                            .on_first_click(cx.listener(|view, _, _, cx| view.cancel_edit(cx))),
                    )
                    .child(
                        Button::new(element("edit-save"))
                            .debug_selector(|| "dictation-edit-save".into())
                            .xsmall()
                            .primary()
                            .label(t!("dictation.section.save"))
                            .loading(saving)
                            .disabled(locked || saving)
                            .on_first_click(
                                cx.listener(|view, _, window, cx| view.save_edit(window, cx)),
                            ),
                    ),
            );
            if let Some(error) = &editor.error {
                let line = failure_line(EDIT_REFUSED, Tone::Error, error.clone(), cx);
                controls = controls.child(line);
            }
            field = Some(
                keep_open(div().max_h(px(logic::OPEN_TEXT_MAX_HEIGHT)))
                    .child(Textarea::new(&editor.field).small().readonly(saving))
                    .into_any_element(),
            );
        }
        if let (Some(problem), Player::Controls { .. }) = (&model.speaker, &player) {
            let text = speaker_text(&toolcrab_ui::i18n::locale(), problem);
            controls = controls.child(failure_line(SPEAKER_PROBLEM, Tone::Warning, text, cx));
        }
        if let Some((_, reason)) = self.refused.as_ref().filter(|(id, _)| *id == d.id) {
            let line = failure_line(CHANGE_REFUSED, Tone::Error, reason.clone(), cx);
            controls = controls.child(line);
        }
        (answer.or(field), keep_open(controls).into_any_element())
    }

    /// The line of text actions of the open row of `d` ([`action_group`]), measured for the next
    /// draw; `None` without buttons.
    fn actions_line(
        &self,
        d: &Dictation,
        left: &Left,
        actions: &ReviewActions,
        measured: Measured,
        translate: &Translate,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if *left == Left::Empty {
            return None;
        }
        let view = cx.entity().downgrade();
        let id = d.id.clone();
        let painted = translate.clone();
        let on_click = Rc::new(move |click: GroupClick, _: &mut Window, cx: &mut App| {
            let _ = view.update(cx, |view, cx| view.action_click(&id, &painted, click, cx));
        });
        let prefix = format!("dictation-row-action-{}", d.id);
        let group = action_group(
            left,
            &actions.actions,
            measured,
            translate,
            &prefix,
            (Anchor::TopLeft, LIST_MAX_HEIGHT),
            on_click,
            &|id, tip, element| {
                div()
                    .id(id)
                    .flex_none()
                    .child(element)
                    .when_some(tip, tooltip::tipped)
                    .into_any_element()
            },
        );
        let width = self.actions_width.clone();
        let measure = canvas(
            move |bounds, window, _| {
                let measured = f32::from(bounds.size.width);
                if width.get() != measured {
                    width.set(measured);
                    window.refresh();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        Some(
            h_flex()
                .relative()
                .w_full()
                .h(px(logic::OPEN_CONTROLS_HEIGHT))
                .gap_2()
                .items_center()
                .overflow_hidden()
                .children(group)
                .child(measure)
                .into_any_element(),
        )
    }

    /// The "+" of row `id` and its popover: every tag as a checkbox, then a field for a new one.
    /// Open while [`Self::tagging`] names the row, so the view can close it.
    fn tag_popover(&self, id: &str, cx: &Context<Self>) -> AnyElement {
        let view = cx.entity().downgrade();
        let row = id.to_string();
        let opened = view.clone();
        let selector = format!("dictation-tag-{id}");
        let focus = self
            .fields
            .as_ref()
            .map(|fields| fields.new_tag.focus_handle(cx));
        Popover::new(SharedString::from(format!("dictation-tags-{id}")))
            .anchor(Anchor::TopRight)
            .trigger_on_first_click(
                icon_button(
                    SharedString::from(format!("dictation-tag-{id}")),
                    Lucide::Plus,
                    t!("dictation.section.tags"),
                )
                .debug_selector(move || selector)
                .disabled(self.changing.under_way()),
            )
            .when_some(focus, |popover, focus| popover.track_focus(&focus))
            .open(self.tagging.as_deref() == Some(id))
            .on_open_change(move |open, window, cx| {
                let row = open.then(|| row.clone());
                let _ = opened.update(cx, |view, cx| view.set_tagging(row, window, cx));
            })
            .content({
                let id = id.to_string();
                move |_, _, cx| {
                    view.update(cx, |view, cx| view.tag_menu(&id, cx))
                        .unwrap_or_else(|_| div().into_any_element())
                }
            })
            .into_any_element()
    }

    /// What the popover of row `id` shows.
    ///
    /// Decision record: `docs/adr/0040-launcher-double-click.md`.
    fn tag_menu(&mut self, id: &str, cx: &mut Context<Self>) -> AnyElement {
        let from = self.presentation;
        let model = self.model.read(cx);
        let Some(dictation) = model.listed.iter().find(|d| d.id == id) else {
            return div().into_any_element();
        };
        let boxes: Vec<AnyElement> = logic::checklist(&model.tags, dictation)
            .into_iter()
            .map(|(tag, on)| {
                let row = id.to_string();
                let name = logic::tag_name(&tag);
                let selector = format!("dictation-tag-box-{}", tag.name);
                let checkbox =
                    Checkbox::new(SharedString::from(format!("dictation-tag-{id}-{}", tag.id)));
                let checkbox = if tag.is_system() {
                    checkbox
                        .accessibility_label(name.clone())
                        .child(TagChip::info().outline().xsmall().child(name))
                } else {
                    checkbox.label(name)
                };
                checkbox
                    .checked(on)
                    .on_first_click(move |checked, _, cx| {
                        if *checked {
                            dispatch_with(from, TAG_ADD, json!({ "id": row, "tag": tag.name }), cx);
                        } else {
                            let args = json!({ "id": row, "tag": tag.id });
                            dispatch_with(from, TAG_REMOVE, args, cx);
                        }
                    })
                    .debug_selector(move || selector)
                    .into_any_element()
            })
            .collect();
        let error =
            (self.tag_error.clone()).map(|error| failure_line(TAG_REFUSED, Tone::Error, error, cx));
        let changing = self.changing.under_way();
        let field = self.fields.as_ref().map(|fields| {
            h_flex()
                .gap_1()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .child(Input::new(&fields.new_tag).xsmall().readonly(changing)),
                )
                .child(
                    Button::new("dictation-tag-add")
                        .xsmall()
                        .primary()
                        .label(t!("dictation.section.add_tag"))
                        .debug_selector(|| "dictation-tag-add".into())
                        .loading(changing)
                        .disabled(changing)
                        .on_first_click(
                            cx.listener(|view, _, window, cx| view.add_new_tag(window, cx)),
                        ),
                )
        });
        let close = h_flex().justify_end().child(
            icon_button("dictation-tag-close", Lucide::X, t!("menus.window.close"))
                .debug_selector(|| "dictation-tag-close".into())
                .disabled(changing)
                .on_first_click(
                    cx.listener(|view, _, window, cx| view.set_tagging(None, window, cx)),
                ),
        );
        v_flex()
            .debug_selector(|| "dictation-tag-menu".into())
            .w(px(POPOVER_WIDTH))
            .gap(px(tokens::GAP))
            .child(close)
            .when(!boxes.is_empty(), |menu| {
                menu.child(
                    v_flex()
                        .id("dictation-tag-boxes")
                        .max_h(px(LIST_MAX_HEIGHT))
                        .overflow_y_chained()
                        .gap_1()
                        .children(boxes),
                )
            })
            .children(field)
            .children(error)
            .into_any_element()
    }

    /// The "…" at the end of the chips row and its popover: each tag with Rename and Delete.
    /// Open while [`Self::managing`], so the view can keep it open.
    fn manage_popover(&self, cx: &Context<Self>) -> AnyElement {
        let view = cx.entity().downgrade();
        let opened = view.clone();
        let focus = (self.fields.as_ref())
            .filter(|_| matches!(self.manage, Manage::Rename(_)))
            .map(|fields| fields.rename.focus_handle(cx));
        Popover::new("dictation-tags-manage")
            .anchor(Anchor::TopRight)
            .trigger_on_first_click(
                icon_button(
                    "dictation-tags-manage-open",
                    Lucide::Ellipsis,
                    t!("dictation.section.manage_tags"),
                )
                .debug_selector(|| "dictation-tags-manage-open".into())
                .disabled(self.changing.under_way()),
            )
            .when_some(focus, |popover, focus| popover.track_focus(&focus))
            .open(self.managing)
            .on_open_change(move |open, _, cx| {
                let _ = opened.update(cx, |view, cx| view.set_managing(*open, cx));
            })
            .content(move |_, _, cx| {
                view.update(cx, |view, cx| view.manage_menu(cx))
                    .unwrap_or_else(|_| div().into_any_element())
            })
            .into_any_element()
    }

    fn manage_menu(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let tags = logic::system_first(&self.model.read(cx).tags);
        let divider = tags.len() > 1;
        let changing = self.changing.under_way();
        let rows: Vec<AnyElement> = tags
            .iter()
            .map(|u| {
                if u.tag.is_system() {
                    return self.prompt_entry(u.count, divider, cx);
                }
                let (tag_id, name) = (u.tag.id.clone(), u.tag.name.clone());
                let element = |what: &str| SharedString::from(format!("dictation-{what}-{tag_id}"));
                let theme = cx.theme();
                let small = |text: String, color| {
                    div()
                        .text_size(px(tokens::TEXT_SMALL))
                        .text_color(color)
                        .child(text)
                };
                match &self.manage {
                    Manage::Rename(id) if *id == tag_id => {
                        let field = self.fields.as_ref().map(|fields| {
                            div()
                                .flex_1()
                                .child(Input::new(&fields.rename).xsmall().readonly(changing))
                        });
                        v_flex()
                            .gap_1()
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .children(field)
                                    .child(
                                        Button::new(element("rename-cancel"))
                                            .debug_selector(|| "dictation-tag-rename-cancel".into())
                                            .xsmall()
                                            .disabled(changing)
                                            .ghost()
                                            .label(t!("dictation.section.cancel"))
                                            .on_first_click(cx.listener(|view, _, _, cx| {
                                                view.set_manage(Manage::List, cx)
                                            })),
                                    )
                                    .child(
                                        Button::new(element("rename-save"))
                                            .debug_selector(|| "dictation-tag-rename-save".into())
                                            .xsmall()
                                            .loading(changing)
                                            .disabled(changing)
                                            .primary()
                                            .label(t!("dictation.section.save"))
                                            .on_first_click(cx.listener(|view, _, window, cx| {
                                                view.save_rename(window, cx)
                                            })),
                                    ),
                            )
                            .children(self.manage_reason(cx))
                            .into_any_element()
                    }
                    Manage::Delete(id) if *id == tag_id => {
                        let delete_id = tag_id.clone();
                        let confirm = format!("dictation-tag-delete-confirm-{name}");
                        v_flex()
                            .gap_1()
                            .child(small(
                                t!("dictation.section.delete_tag_question", name = name),
                                theme.foreground,
                            ))
                            .child(
                                h_flex()
                                    .gap_1()
                                    .justify_end()
                                    .child(
                                        Button::new(element("delete-cancel"))
                                            .xsmall()
                                            .ghost()
                                            .label(t!("dictation.section.cancel"))
                                            .debug_selector(|| "dictation-tag-delete-cancel".into())
                                            .disabled(changing)
                                            .on_first_click(cx.listener(|view, _, _, cx| {
                                                view.set_manage(Manage::List, cx)
                                            })),
                                    )
                                    .child(
                                        Button::new(element("delete-confirm"))
                                            .debug_selector(move || confirm)
                                            .xsmall()
                                            .danger()
                                            .label(t!("dictation.section.delete"))
                                            .loading(changing)
                                            .disabled(changing)
                                            .on_first_click(cx.listener(
                                                move |view, _, window, cx| {
                                                    let args = json!({ "tag": delete_id });
                                                    let command = Command::new(TAG_DELETE, args);
                                                    view.send_managed(command, window, cx);
                                                },
                                            )),
                                    ),
                            )
                            .children(self.manage_reason(cx))
                            .into_any_element()
                    }
                    _ => {
                        let muted = theme.muted_foreground;
                        let (rename_id, rename_name, delete_id) =
                            (tag_id.clone(), name.clone(), tag_id.clone());
                        let [pencil, trash] =
                            ["rename", "delete"].map(|what| format!("dictation-tag-{what}-{name}"));
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(tokens::TEXT_BODY))
                                    .child(name.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(tokens::TEXT_SMALL))
                                    .text_color(muted)
                                    .child(toolcrab_ui::i18n::count(u.count as u64)),
                            )
                            .child(
                                icon_button(
                                    element("rename"),
                                    Lucide::Pencil,
                                    t!("dictation.section.rename_tag"),
                                )
                                .debug_selector(move || pencil)
                                .disabled(changing)
                                .on_first_click(cx.listener(move |view, _, window, cx| {
                                    view.start_rename(&rename_id, &rename_name, window, cx)
                                })),
                            )
                            .child(
                                icon_button(
                                    element("delete"),
                                    Lucide::Trash,
                                    t!("dictation.section.delete"),
                                )
                                .debug_selector(move || trash)
                                .disabled(changing)
                                .on_first_click(cx.listener(move |view, _, _, cx| {
                                    view.set_manage(Manage::Delete(delete_id.clone()), cx)
                                })),
                            )
                            .into_any_element()
                    }
                }
            })
            .collect();
        let gone = match &self.manage {
            Manage::Rename(id) | Manage::Delete(id) => !tags.iter().any(|u| u.tag.id == *id),
            Manage::DeletePrompts => self.model.read(cx).deletable_prompts == 0,
            Manage::List => false,
        };
        let reason = gone.then(|| self.manage_reason(cx)).flatten();
        v_flex()
            .id("dictation-tags-manage-list")
            .debug_selector(|| "dictation-tags-manage-list".into())
            .w(px(POPOVER_WIDTH))
            .max_h(px(LIST_MAX_HEIGHT))
            .overflow_y_chained()
            .gap_1()
            .children(rows)
            .children(reason)
            .into_any_element()
    }

    /// Why the last change made in the tags popover was refused.
    fn manage_reason(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let reason = self.manage_error.clone()?;
        Some(failure_line(MANAGE_REFUSED, Tone::Error, reason, cx))
    }

    /// The built-in tag in the tags popover: its name and use, no Rename or Delete, and while
    /// finished prompts exist "Delete all prompts", asked once in place; a line under it while
    /// `divider` (user tags follow).
    fn prompt_entry(&self, count: usize, divider: bool, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let changing = self.changing.under_way();
        let deletable = self.model.read(cx).deletable_prompts;
        let head = h_flex()
            .gap_1()
            .items_center()
            .child(
                div().flex_1().min_w_0().child(
                    TagChip::info()
                        .outline()
                        .xsmall()
                        .child(t!("dictation.tags.prompt")),
                ),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(tokens::TEXT_SMALL))
                    .text_color(theme.muted_foreground)
                    .child(toolcrab_ui::i18n::count(count as u64)),
            );
        let action = match logic::prompt_action(deletable, self.manage == Manage::DeletePrompts) {
            PromptAction::None => None,
            PromptAction::Confirm(deletable) => Some(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(tokens::TEXT_SMALL))
                            .text_color(theme.foreground)
                            .child(toolcrab_ui::tn!(
                                "dictation.section.delete_prompts_question",
                                deletable as u64
                            )),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .justify_end()
                            .child(
                                Button::new("dictation-prompts-delete-cancel")
                                    .xsmall()
                                    .ghost()
                                    .label(t!("dictation.section.cancel"))
                                    .debug_selector(|| "dictation-prompts-delete-cancel".into())
                                    .disabled(changing)
                                    .on_first_click(cx.listener(|view, _, _, cx| {
                                        view.set_manage(Manage::List, cx)
                                    })),
                            )
                            .child(
                                Button::new("dictation-prompts-delete-confirm")
                                    .debug_selector(|| "dictation-prompts-delete-confirm".into())
                                    .xsmall()
                                    .danger()
                                    .label(t!("dictation.section.delete"))
                                    .loading(changing)
                                    .disabled(changing)
                                    .on_first_click(cx.listener(|view, _, window, cx| {
                                        let command = Command::new(DELETE_PROMPTS, json!({}));
                                        view.send_managed(command, window, cx);
                                    })),
                            ),
                    )
                    .children(self.manage_reason(cx))
                    .into_any_element(),
            ),
            PromptAction::Offer(deletable) => Some(
                h_flex()
                    .justify_end()
                    .child(
                        Button::new("dictation-prompts-delete")
                            .xsmall()
                            .ghost()
                            .icon(Lucide::Trash)
                            .label(t!(
                                "dictation.section.delete_prompts",
                                count = toolcrab_ui::i18n::count(deletable as u64)
                            ))
                            .debug_selector(|| "dictation-prompts-delete".into())
                            .disabled(changing)
                            .on_first_click(cx.listener(|view, _, _, cx| {
                                view.set_manage(Manage::DeletePrompts, cx)
                            })),
                    )
                    .into_any_element(),
            ),
        };
        v_flex()
            .gap_1()
            .when(divider, |entry| {
                entry.pb_1().border_b_1().border_color(theme.border)
            })
            .child(head)
            .children(action)
            .into_any_element()
    }

    /// The search field, and under it the chips row while there are tags.
    fn filters(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let fields = self.fields.as_ref()?;
        let changing = self.changing.under_way();
        let model = self.model.read(cx);
        let untagged = self.listing.as_ref().map_or(0, |listing| listing.untagged);
        let chips = logic::chips(&model.tags, untagged, &self.narrow);
        let search = div().h(px(tokens::SEARCH_HEIGHT)).flex_none().child(
            Input::new(&fields.search)
                .small()
                .cleanable(!changing)
                .readonly(changing),
        );
        if chips.is_empty() {
            return Some(search.into_any_element());
        }
        let buttons: Vec<AnyElement> = chips
            .into_iter()
            .enumerate()
            .map(|(at, chip)| {
                let short = logic::short_name(&chip.name);
                let label = format!("{short} {}", toolcrab_ui::i18n::count(chip.count as u64));
                let cut = short != chip.name;
                let id = chip.id.clone();
                let button =
                    Button::new(SharedString::from(format!("dictation-chip-{at}"))).xsmall();
                let button = match (chip.system, chip.selected) {
                    (true, true) => button.info(),
                    (true, false) => button.info().outline(),
                    (false, selected) => button.ghost().selected(selected),
                };
                button
                    .label(label)
                    .when(cut, |button| {
                        button.tooltip(toolcrab_ui::tooltip::text(chip.name.clone()))
                    })
                    .debug_selector(move || format!("dictation-chip-{at}"))
                    .disabled(changing)
                    .on_first_click(cx.listener(move |view, _, _, cx| view.toggle_chip(&id, cx)))
                    .into_any_element()
            })
            .collect();
        let row = h_flex()
            .gap_1()
            .items_start()
            .child(
                div()
                    .id("dictation-chips")
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .max_h(px(2.0 * logic::CHIPS_HEIGHT + 4.0))
                    .overflow_y_chained()
                    .children(buttons),
            )
            .child(self.manage_popover(cx));
        Some(
            v_flex()
                .flex_none()
                .gap(px(tokens::GAP))
                .child(search)
                .child(row)
                .into_any_element(),
        )
    }

    /// The list's rows by day, or why there are none.
    fn list(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let empty = |text: String| {
            div()
                .h(px(tokens::EMPTY_STATE_HEIGHT))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(tokens::TEXT_SMALL))
                .text_color(theme.muted_foreground)
                .child(text)
                .into_any_element()
        };
        if self.model.read(cx).items.is_empty() {
            return empty(t!("dictation.section.empty"));
        }
        if self.listing.as_ref().is_none_or(|l| l.shown.is_empty()) {
            let hidden = self.listing.as_ref().map_or(0, |l| l.hidden_prompts);
            if hidden == 0 {
                return empty(t!("dictation.section.no_matches"));
            }
            return v_flex()
                .h(px(tokens::EMPTY_STATE_HEIGHT))
                .gap_1()
                .items_center()
                .justify_center()
                .text_size(px(tokens::TEXT_SMALL))
                .text_color(theme.muted_foreground)
                .child(toolcrab_ui::tn!(
                    "dictation.section.prompts_hidden",
                    hidden as u64
                ))
                .child(
                    Button::new("dictation-prompts-show")
                        .debug_selector(|| "dictation-prompts-show".into())
                        .xsmall()
                        .info()
                        .outline()
                        .label(t!("dictation.section.show_prompts"))
                        .on_first_click(cx.listener(|view, _, _, cx| {
                            view.toggle_chip(&ChipId::Tag(PROMPT.to_string()), cx)
                        })),
                )
                .into_any_element();
        }
        self.rows
            .list(cx.processor(|this, ix, window, cx| this.render_item(ix, window, cx)))
            .flex_1()
            .min_h_0()
            .into_any_element()
    }

    /// Item `ix` of the list: a day's header or a row, with the gap under it but the last.
    fn render_item(&self, ix: usize, window: &Window, cx: &Context<Self>) -> AnyElement {
        let Some(listing) = &self.listing else {
            return div().into_any_element();
        };
        let item = match listing.kinds.get(ix) {
            Some(RowKind::Day(day)) => div()
                .h(px(logic::DAY_HEIGHT))
                .flex_none()
                .px_2()
                .flex()
                .items_end()
                .text_size(px(tokens::TEXT_SMALL))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(cx.theme().muted_foreground)
                .child(day_text(*day))
                .into_any_element(),
            Some(&RowKind::Row(at)) => {
                let model = self.model.read(cx);
                let row = &listing.shown[at];
                let (item, dictation) = (&model.items[row.index], &model.listed[row.index]);
                let view = row_view(item, offset_at(item.started_at));
                let names = logic::row_tags(&model.tags, dictation);
                let open = self.open.as_deref() == Some(item.id.as_str());
                let text = if open {
                    Some(logic::full_text(dictation, &self.narrow.query))
                } else {
                    row.snippet.clone()
                };
                let expandable = logic::expandable(dictation);
                let open = open.then(|| self.open_parts(dictation, window, cx));
                self.row(&item.id, view, text, expandable, open, names, cx)
                    .into_any_element()
            }
            None => return div().into_any_element(),
        };
        div()
            .when(ix + 1 < listing.kinds.len(), |this| {
                this.pb(px(tokens::ROW_GAP))
            })
            .child(item)
            .into_any_element()
    }

    /// Makes the list's items again when what they are made from changed: the model's lists,
    /// the search and chips, or the day (headers say Today and Yesterday).
    fn refresh_listing(&mut self, cx: &App) {
        let model = self.model.read(cx);
        let now = now_ms();
        let source = ListSource {
            listed: model.listed.clone(),
            tags: model.tags.clone(),
            narrow: self.narrow.clone(),
            today: calendar::local_day(now, offset_at(now)),
        };
        if self
            .listing
            .as_ref()
            .is_some_and(|listing| listing.source.same(&source))
        {
            return;
        }
        let today = source.today;
        let listing = Listing::new(source, |d| {
            calendar::day(d.started_at, offset_at(d.started_at), today)
        });
        self.rows.sync(listing.keys.clone());
        self.listing = Some(listing);
    }

    /// Tells the list that the open row changed: the rows that opened and closed get measured
    /// again (one may be out of view), and the opened row is scrolled into view once measured.
    fn follow_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open == self.measured_open {
            return;
        }
        let item_of = |id: &Option<String>, this: &Self| {
            let id = id.as_deref()?;
            this.listing.as_ref()?.item_of(id)
        };
        for id in [&self.measured_open, &self.open] {
            if let Some(ix) = item_of(id, self) {
                self.rows.remeasure(ix);
            }
        }
        self.measured_open = self.open.clone();
        if self.open.is_some() {
            cx.on_next_frame(window, |this, _, cx| {
                if let Some(ix) = this
                    .open
                    .as_deref()
                    .and_then(|id| this.listing.as_ref()?.item_of(id))
                {
                    this.rows.reveal(ix);
                    cx.notify();
                }
            });
        }
    }
}

/// The width of a tag popover.
const POPOVER_WIDTH: f32 = 220.0;
/// A popover's list of tags scrolls past this height.
const LIST_MAX_HEIGHT: f32 = 180.0;
/// The room before a row's time for its open / closed chevron, kept on a row without words so
/// the times line up.
const CHEVRON_WIDTH: f32 = 12.0;
/// The shortest the seek bar gets beside Edit and Continue before they wrap under the player.
const SEEK_MIN_WIDTH: f32 = 40.0;

impl Render for DictationSection {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_fields(window, cx);
        let tags = self.model.read(cx).tags.clone();
        self.narrow.forget_gone(&tags);
        let listed = self.model.read(cx).listed.clone();
        self.open = logic::still_open(self.open.take(), &listed);
        if (self.refused.as_ref()).is_some_and(|(id, _)| self.open.as_ref() != Some(id)) {
            self.refused = None;
        }
        if (self.row_refused.as_ref()).is_some_and(|(id, _)| listed.iter().all(|d| d.id != *id)) {
            self.row_refused = None;
        }
        self.refresh_editor(&listed, window, cx);
        let changed = self.editor_changed(cx);
        if let Some(editor) = &self.editor
            && !logic::keeps_editor(&editor.id, self.open.as_deref(), changed, &listed)
        {
            self.editor = None;
        }
        let known = {
            let m = self.model.read(cx);
            logic::known_replacements(&m.replacements, m.builtin_on, &m.builtin_off)
        };
        if let Some(offer) = &self.offer
            && (self.open.as_deref() != Some(offer.id.as_str())
                || logic::writes_so(&known, &offer.heard, &offer.written))
        {
            self.offer = None;
        }
        self.refresh_listing(cx);
        self.follow_open(window, cx);
        let editing = self.editor.as_ref().and_then(|editor| {
            let ix = self.listing.as_ref()?.item_of(&editor.id)?;
            Some((ix, editor.field.focus_handle(cx)))
        });
        self.rows.keep_focused(editing);
        let shown = self.listing.as_ref().map_or(&[][..], |l| &l.shown[..]);
        let shown_open = logic::shown_open(self.open.as_deref(), shown, &listed);
        let playing = self.model.read(cx).playing.as_ref().map(|p| p.id.clone());
        if logic::stops_playback(
            playing.as_deref(),
            self.shown_open.as_deref(),
            shown_open.as_deref(),
        ) {
            cx.defer(|cx| {
                host::dispatch(Command::new(PLAY_STOP, json!({})), cx);
            });
        }
        self.shown_open = shown_open;
        let recording = self.model.read(cx).phase == Phase::Recording;
        if recording != self.recording {
            self.recording = recording;
            self.meter = recording.then(|| {
                self.levels.clear();
                cx.spawn(async move |view, cx| {
                    loop {
                        cx.background_executor().timer(TICK).await;
                        let recording = view.update(cx, |view, cx| {
                            let recording = view.shared.elapsed().is_some();
                            if recording {
                                view.levels.push(view.shared.bands());
                            } else {
                                view.recording = false;
                            }
                            cx.notify();
                            recording
                        });
                        if !recording.unwrap_or(false) {
                            return;
                        }
                    }
                })
            });
        }
        let playing_here = playing.is_some() && playing == self.shown_open;
        self.tick = (!recording && playing_here).then(|| {
            cx.spawn(async move |view, cx| {
                cx.background_executor().timer(PLAY_TICK).await;
                let _ = view.update(cx, |_, cx| cx.notify());
            })
        });
        let has_rows = !self.model.read(cx).items.is_empty();
        let has_chips = !logic::chips(&tags, 0, &self.narrow).is_empty();
        if !(has_rows && has_chips || self.changing.under_way()) {
            self.managing = false;
        }
        let steps = steps(cx);
        let setup = self.setup_block(&steps, cx);
        let top = self.top(&steps, cx);
        let filters = has_rows.then(|| self.filters(cx)).flatten();
        let hint = language_hint(cx).map(|hint| language_hint_view(&hint, None, cx));
        v_flex()
            .relative()
            .size_full()
            .gap(px(tokens::GAP))
            .child(Self::measure(
                |drawn, size| drawn.width = size.width.into(),
                cx,
            ))
            .children(hint)
            .children(setup)
            .child(top)
            .children(filters)
            .child(self.list(cx))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Point, TestAppContext, VisualTestContext};
    use toolcrab_core::{CommandError, ErrorCode};
    use toolcrab_ui::host::Host;
    use toolcrab_ui::testing::quiet_host;

    use super::super::sending::testing::{
        self, click_at, draw, fill, follow, has_tooltip, hold, install, middle, press, turn_off,
        window,
    };
    use super::*;
    use crate::commands::refusal_text;
    use crate::service::testing::{Rig, rig, saved, wait_for};
    use crate::service::{
        ActionFailure, Cause, DownloadFailure, Error, Failure, FailureCause, Fault, MicProblem,
        ModelState, RewriteError, RewriterState, SpeakerProblem, State,
    };
    use toolcrab_ui::failure_line::FAILURE_LINE_HEIGHT;

    const ROW: &str = "20261120T000000-0001";

    struct Page<'a> {
        shared: Arc<Shared>,
        view: Entity<DictationSection>,
        cx: &'a mut VisualTestContext,
    }

    impl<'a> Page<'a> {
        /// The section over one finished dictation, not drawn.
        fn new(name: &str, cx: &'a mut TestAppContext) -> Self {
            let rig = rig(name);
            saved(&rig.store(), ROW, State::Done, None);
            Self::over(rig, cx)
        }

        fn over(rig: Rig, cx: &'a mut TestAppContext) -> Self {
            let shared = install(rig, cx);
            follow(&shared, cx);
            let cx = window(cx);
            let view = cx.update(|window, cx| {
                let model = cx.global::<DictationUi>().0.clone();
                cx.new(|cx| {
                    let shared = shared.clone();
                    let mut view = DictationSection::new(model, shared, Presentation::Window, cx);
                    view.ensure_fields(window, cx);
                    view.open = Some(ROW.into());
                    view
                })
            });
            Self { shared, view, cx }
        }

        fn run<R>(
            &mut self,
            act: impl FnOnce(&mut DictationSection, &mut Window, &mut Context<DictationSection>) -> R,
        ) -> R {
            let view = self.view.clone();
            let result = (self.cx).update(|window, cx| view.update(cx, |v, cx| act(v, window, cx)));
            self.cx.run_until_parked();
            result
        }

        /// Types `text` in the open editor and saves; what the editor still says, if it is open.
        fn save(&mut self, text: &'static str) -> Option<(String, Option<String>)> {
            self.run(|view, window, cx| {
                let field = view.editor.as_ref().unwrap().field.clone();
                field.update(cx, |input, cx| input.set_value(text, window, cx));
                view.save_edit(window, cx);
            });
            self.run(|view, _, cx| {
                let editor = view.editor.as_ref()?;
                Some((
                    editor.field.read(cx).value().to_string(),
                    editor.error.clone(),
                ))
            })
        }

        fn text(&self) -> Option<String> {
            self.shared
                .read_snapshot(|s| s.dictations.first().map(|d| d.text.clone()))
                .flatten()
        }
    }

    fn says(error: Error) -> Option<String> {
        Some(refusal_text(&toolcrab_ui::i18n::locale(), &error))
    }

    #[gpui::test]
    fn a_refused_edit_keeps_what_was_typed_with_the_reason(cx: &mut TestAppContext) {
        let mut page = Page::new("ui-edit-form", cx);
        page.run(|view, window, cx| view.start_edit(ROW, window, cx));
        assert_eq!(page.save("Mine."), None, "saved: the editor closes");
        wait_for("the edit", || page.text().as_deref() == Some("Mine."));

        page.run(|view, window, cx| {
            view.start_edit(ROW, window, cx);
            view.editor.as_mut().unwrap().id = "gone".into();
        });
        let kept = |error| Some(("Typed.".to_string(), says(error)));
        assert_eq!(page.save("Typed."), kept(Error::Unknown("gone".into())));
        turn_off(page.cx);
        assert_eq!(page.save("Typed."), kept(Error::Stopped));
        assert_eq!(page.save("  ").unwrap().1, Some(t!(EDIT_EMPTY)));
    }

    #[gpui::test]
    fn a_refused_change_from_a_row_says_why_until_the_next_one(cx: &mut TestAppContext) {
        let mut page = Page::new("ui-row-refused", cx);
        let mut sent = |command: Command| {
            page.run(|view, _, cx| drop(view.send_from_row(ROW, command, cx)));
            page.run(|view, _, _| view.refused.clone())
        };
        let refused = |error| says(error).map(|reason| (ROW.to_string(), reason));
        let nothing = Error::Refused(crate::service::Refusal::NothingToUndo);
        assert_eq!(sent(undo_command(ROW)), refused(nothing));
        let run = run_command(ROW, "summarize", None);
        assert_eq!(sent(run), refused(Error::NoRewriter));
        assert_eq!(sent(panel_actions::cancel_command()), None, "it succeeded");
    }

    #[gpui::test]
    fn a_refused_tag_keeps_its_field_open_with_the_reason(cx: &mut TestAppContext) {
        let mut page = Page::new("ui-tag-form", cx);
        let mut add = |row: &str| {
            page.run(|view, window, cx| {
                view.set_tagging(Some(row.into()), window, cx);
                let field = view.fields.as_ref().unwrap().new_tag.clone();
                field.update(cx, |input, cx| input.set_value("Work", window, cx));
                view.add_new_tag(window, cx);
            });
            page.run(|view, _, _| (view.tagging.clone(), view.tag_error.clone()))
        };
        assert_eq!(add(ROW), (None, None));
        let gone = says(Error::Unknown("gone".into()));
        assert_eq!(add("gone"), (Some("gone".into()), gone));

        let mut rename = |tag: &str| {
            page.run(|view, window, cx| {
                view.start_rename(tag, "Home", window, cx);
                view.save_rename(window, cx);
            });
            page.run(|view, _, _| (view.manage.clone(), view.manage_error.clone()))
        };
        let gone = says(Error::UnknownTag("gone".into()));
        assert_eq!(rename("gone"), (Manage::Rename("gone".into()), gone));
        assert_eq!(rename("Work"), (Manage::List, None));
    }

    /// The section over one finished dictation with the row open, drawn.
    fn drawn<'a>(
        name: &str,
        shows: fn(&mut DictationSection, &mut Context<DictationSection>) -> AnyElement,
        cx: &'a mut TestAppContext,
    ) -> Page<'a> {
        drawn_over(Page::new(name, cx), shows)
    }

    fn drawn_over<'a>(
        page: Page<'a>,
        shows: fn(&mut DictationSection, &mut Context<DictationSection>) -> AnyElement,
    ) -> Page<'a> {
        let Page { shared, view, cx } = page;
        let shown = view.clone();
        cx.update(|window, cx| {
            window.replace_root(cx, |_, _| {
                testing::Page::new(move |_, cx| shown.update(cx, shows))
            });
        });
        Page { shared, view, cx }
    }

    /// A rig with the dictation [`ROW`], whose text is the last of `texts`: each was made by a text
    /// action, so undo goes back through them.
    fn rewritten(name: &str, texts: &[&str]) -> Rig {
        let rig = rig(name);
        let mut d = saved(&rig.store(), ROW, State::Done, None);
        for (at, text) in (1..).zip(texts) {
            assert_eq!(d.rewrite(text, "clean-up", None, at), Ok(true));
        }
        rig.store().save(&d).unwrap();
        rig
    }

    fn offered(page: &mut Page) -> Option<(String, String)> {
        page.view.read_with(page.cx, |view, _| {
            let offer = view.offer.as_ref()?;
            Some((offer.heard.clone(), offer.written.clone()))
        })
    }

    fn pair() -> Option<(String, String)> {
        Some(("tool crab".into(), "Toolcrab".into()))
    }

    /// Opens the editor of the row and saves `text`, whose outcome is still to come.
    fn send_edit(page: &mut Page, text: &'static str) {
        let view = page.view.clone();
        page.cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.start_edit(ROW, window, cx);
                let field = view.editor.as_ref().unwrap().field.clone();
                field.update(cx, |input, cx| input.set_value(text, window, cx));
                view.save_edit(window, cx);
            });
        });
    }

    #[gpui::test]
    fn a_saved_edit_offers_its_pair_also_when_drawn_before_its_outcome(cx: &mut TestAppContext) {
        let rig = rewritten("ui-edit-offer", &["I use tool crab."]);
        let page = Page::over(rig, cx);
        let mut page = drawn_over(page, |_, cx| cx.entity().into_any_element());
        draw(page.cx);

        send_edit(&mut page, "I use Toolcrab.");
        wait_for("the edit", || {
            page.text().as_deref() == Some("I use Toolcrab.")
        });
        follow(&page.shared, page.cx);
        draw(page.cx);
        let original = page.view.read_with(page.cx, |view, _| {
            view.editor.as_ref().map(|editor| editor.original.clone())
        });
        assert_eq!(
            original.as_deref(),
            Some("I use Toolcrab."),
            "drawn with the new text before the outcome"
        );
        page.cx.run_until_parked();
        draw(page.cx);
        assert_eq!(offered(&mut page), pair());

        send_edit(&mut page, "Toolcrab.");
        page.cx.run_until_parked();
        assert_eq!(offered(&mut page), None, "removed words teach nothing");
    }

    #[gpui::test]
    fn a_refused_offer_is_offered_again_with_the_reason(cx: &mut TestAppContext) {
        let mut page = drawn(
            "ui-offer-refused",
            |_, cx| cx.entity().into_any_element(),
            cx,
        );
        let offer = |id: &str| {
            let (heard, written) = pair().unwrap();
            Some(Offer {
                id: id.into(),
                heard,
                written,
            })
        };
        let refused = |page: &mut Page| {
            draw(page.cx);
            (page.view).read_with(page.cx, |view, _| view.refused.clone())
        };
        let works = page.cx.update(|_, cx| cx.remove_global::<Host>());
        let full = Host {
            ask: |_, _| Err(CommandError::new(ErrorCode::Failed, "disk full")),
            ..works
        };
        let failed = t!("dictation.refusal.failed");
        let failed = Some((ROW.to_string(), failed));

        page.cx.update(|_, cx| cx.set_global(full));
        page.run(|view, _, cx| {
            view.offer = offer(ROW);
            view.take_offer(cx);
            assert!(view.offer.is_none(), "one click, one change");
            view.take_offer(cx);
        });
        assert_eq!(refused(&mut page), failed);
        assert_eq!(offered(&mut page), pair());

        page.run(|view, window, cx| {
            view.take_offer(cx);
            view.start_edit(ROW, window, cx);
        });
        assert_eq!(refused(&mut page), failed);
        assert_eq!(offered(&mut page), None, "Edit was pressed since");
        page.run(|view, _, cx| {
            view.cancel_edit(cx);
            view.offer = offer(ROW);
            view.take_offer(cx);
            view.open = None;
        });
        assert_eq!(refused(&mut page), None, "the row closed");
        assert_eq!(offered(&mut page), None, "the row closed");

        page.cx.update(|_, cx| cx.set_global(works));
        page.run(|view, _, cx| {
            view.open = Some(ROW.into());
            view.offer = offer(ROW);
            view.take_offer(cx);
        });
        assert_eq!(refused(&mut page), None);
        assert_eq!(offered(&mut page), None, "taken");
        let pairs = page.shared.read_snapshot(|s| s.replacements.len());
        assert_eq!(pairs, Some(1));
    }

    /// Whether the text actions and Undo of the row take a click; `None` while one is at work.
    fn takes_clicks(page: &mut Page) -> Option<(bool, bool)> {
        page.view.read_with(page.cx, |view, cx| {
            let listed = view.model.read(cx).listed.clone();
            let d = &listed[0];
            let row = view.row_actions(d, &view.actions_of(d, cx), None, 9)?;
            match row.left {
                Left::Actions { enabled, undo, .. } => {
                    Some((enabled, undo.is_some_and(|undo| undo.enabled)))
                }
                Left::Running { .. } | Left::Empty => None,
            }
        })
    }

    fn click(page: &mut Page, click: GroupClick) {
        let view = page.view.clone();
        page.cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                let settings = dictation_settings(cx);
                let translate = panel_actions::translate(None, None, &settings);
                view.action_click(ROW, &translate, click, cx)
            });
        });
    }

    #[gpui::test]
    fn a_second_click_on_a_text_action_is_not_sent(cx: &mut TestAppContext) {
        let rig = rewritten("ui-action-twice", &["One.", "Two.", "Three."]);
        *rig.rewrite.state.lock().unwrap() = RewriterState::Ready;
        let script = rig.rewrite.clone();
        let mut page = Page::over(rig, cx);
        assert_eq!(takes_clicks(&mut page), Some((true, true)));

        let gate = hold(&page.shared);
        click(&mut page, GroupClick::Undo);
        assert_eq!(takes_clicks(&mut page), Some((false, false)));
        click(&mut page, GroupClick::Undo);
        click(&mut page, GroupClick::Run("summarize".into()));
        drop(gate);
        page.cx.run_until_parked();
        assert_eq!(page.text().as_deref(), Some("Two."), "one step back");
        assert_eq!(takes_clicks(&mut page), Some((true, true)));

        let at_work = script.calls.lock().unwrap();
        let gate = hold(&page.shared);
        click(&mut page, GroupClick::Run("summarize".into()));
        click(&mut page, GroupClick::Run("summarize".into()));
        drop(gate);
        page.cx.run_until_parked();
        let refused =
            |page: &mut Page| page.view.read_with(page.cx, |view, _| view.refused.clone());
        assert_eq!(refused(&mut page), None);
        assert_eq!(takes_clicks(&mut page), None, "its Cancel is there at once");

        let gate = hold(&page.shared);
        click(&mut page, GroupClick::Undo);
        click(&mut page, GroupClick::Cancel);
        drop(gate);
        page.cx.run_until_parked();
        let cancelling = (page.shared).read_snapshot(|s| s.action.as_ref().map(|a| a.cancelling));
        assert_eq!(cancelling, Some(Some(true)), "Cancel is always taken");
        drop(at_work);
    }

    #[gpui::test]
    fn a_double_click_on_a_text_action_starts_it_and_one_on_cancel_cancels_it(
        cx: &mut TestAppContext,
    ) {
        const CANCEL: &str = "dictation-row-action-20261120T000000-0001-cancel";
        let rig = rewritten("ui-action-double", &["One.", "Two."]);
        *rig.rewrite.state.lock().unwrap() = RewriterState::Ready;
        let script = rig.rewrite.clone();
        let page = Page::over(rig, cx);
        let mut page = drawn_over(page, |_, cx| cx.entity().into_any_element());
        let settle = |page: &mut Page| {
            for _ in 0..3 {
                draw(page.cx);
                page.cx.run_until_parked();
            }
        };
        let cancelling = |page: &Page| {
            page.shared
                .read_snapshot(|s| s.action.as_ref().map(|a| a.cancelling))
                .flatten()
        };
        settle(&mut page);
        let at_work = script.calls.lock().unwrap();
        click(&mut page, GroupClick::Run("summarize".into()));
        settle(&mut page);
        let cancel = page.cx.debug_bounds(CANCEL).expect("cancel");
        let at = gpui::point(cancel.left() + px(8.), cancel.center().y);
        click(&mut page, GroupClick::Cancel);
        page.cx.run_until_parked();
        drop(at_work);
        wait_for("the end", || cancelling(&page).is_none());
        follow(&page.shared, page.cx);
        settle(&mut page);

        let at_work = script.calls.lock().unwrap();
        for click_count in [1, 2, 3] {
            click_at(at, click_count, page.cx);
            settle(&mut page);
            assert_eq!(cancelling(&page), Some(false), "{click_count}");
        }
        for click_count in [1, 2] {
            click_at(at, click_count, page.cx);
            settle(&mut page);
            assert_eq!(cancelling(&page), Some(true), "{click_count}");
        }
        let refused = page.view.read_with(page.cx, |view, _| view.refused.clone());
        assert_eq!(refused, None);
        drop(at_work);
    }

    #[gpui::test]
    fn nothing_typed_in_the_editor_while_it_saves_is_lost(cx: &mut TestAppContext) {
        let mut page = drawn("ui-edit-typed", |_, cx| cx.entity().into_any_element(), cx);
        page.run(|view, window, cx| view.start_edit(ROW, window, cx));
        let text = |page: &mut Page| {
            page.view.read_with(page.cx, |view, cx| {
                let editor = view.editor.as_ref()?;
                Some(editor.field.read(cx).value().to_string())
            })
        };
        press("a", page.cx);
        let typed = text(&mut page);
        assert!(typed.as_ref().unwrap().contains('a'), "typing works before");

        let gate = hold(&page.shared);
        let view = page.view.clone();
        (page.cx).update(|window, cx| view.update(cx, |view, cx| view.save_edit(window, cx)));
        for key in ["x", "backspace", "enter"] {
            press(key, page.cx);
            assert_eq!(text(&mut page), typed, "read-only: {key}");
        }
        drop(gate);
        page.cx.run_until_parked();
        assert_eq!(text(&mut page), None, "saved: the editor closes");
        wait_for("the edit", || page.text() == typed);
    }

    #[gpui::test]
    fn nothing_typed_while_a_tag_is_named_is_lost(cx: &mut TestAppContext) {
        let mut page = drawn(
            "ui-tag-typed",
            |view, cx| match view.tagging.is_some() {
                true => view.tag_menu(ROW, cx),
                false => view.manage_menu(cx),
            },
            cx,
        );
        page.run(|view, window, cx| {
            view.set_tagging(Some(ROW.into()), window, cx);
            let field = view.fields.as_ref().unwrap().new_tag.clone();
            field.update(cx, |input, cx| input.focus(window, cx));
        });
        let new_tag = |page: &mut Page| {
            page.view.read_with(page.cx, |view, cx| {
                let field = &view.fields.as_ref().unwrap().new_tag;
                (view.tagging.is_some(), field.read(cx).value().to_string())
            })
        };
        press("a", page.cx);
        assert_eq!(new_tag(&mut page), (true, "a".into()));
        let gate = hold(&page.shared);
        for key in ["enter", "x", "enter"] {
            press(key, page.cx);
            assert_eq!(new_tag(&mut page), (true, "a".into()), "{key}");
        }
        drop(gate);
        page.cx.run_until_parked();
        assert_eq!(new_tag(&mut page), (false, String::new()));

        let shared = page.shared.clone();
        wait_for("the tag", || {
            shared.read_snapshot(|s| s.tags.iter().any(|t| t.tag.name == "a")) == Some(true)
        });
        follow(&shared, page.cx);
        page.run(|view, window, cx| {
            let tags = view.model.read(cx).tags.clone();
            let tag = tags.iter().find(|t| t.tag.name == "a").unwrap().tag.clone();
            view.start_rename(&tag.id, &tag.name, window, cx);
        });
        let renamed = |page: &mut Page| {
            page.view.read_with(page.cx, |view, cx| {
                let field = &view.fields.as_ref().unwrap().rename;
                let open = matches!(view.manage, Manage::Rename(_));
                (open, field.read(cx).value().to_string())
            })
        };
        draw(page.cx);
        press("end", page.cx);
        press("b", page.cx);
        assert_eq!(renamed(&mut page), (true, "ab".into()));
        let gate = hold(&shared);
        for key in ["enter", "x", "enter"] {
            press(key, page.cx);
            assert_eq!(renamed(&mut page), (true, "ab".into()), "{key}");
        }
        drop(gate);
        page.cx.run_until_parked();
        assert!(!renamed(&mut page).0, "renamed: the list is back");
        wait_for("the name", || {
            shared.read_snapshot(|s| s.tags.iter().any(|t| t.tag.name == "ab")) == Some(true)
        });
    }

    fn ask(name: &str, args: serde_json::Value, page: &mut Page) {
        (page.cx)
            .update(|_, cx| host::ask(Command::new(name, args), cx))
            .unwrap();
    }

    fn double(at: Point<Pixels>, page: &mut Page) {
        for click_count in [1, 2] {
            click_at(at, click_count, page.cx);
            page.cx.run_until_parked();
            draw(page.cx);
        }
    }

    #[gpui::test]
    fn a_double_click_forgets_one_learned_pair(cx: &mut TestAppContext) {
        for (n, button) in ["learned-remove-pa", "learned-remove-pb"]
            .into_iter()
            .enumerate()
        {
            let rig = rig(&format!("ui-learned-{n}"));
            let mut d = saved(&rig.store(), ROW, State::Done, None);
            let all = ["pa", "pb", "pc"];
            d.learned = all.map(entry).into();
            rig.store().save(&d).unwrap();
            let page = Page::over(rig, cx);
            let mut page = drawn_over(page, |_, cx| cx.entity().into_any_element());
            for heard in all {
                let args = json!({ "heard": heard, "written": "X" });
                ask(REPLACEMENT_ADD, args, &mut page);
            }
            let heard = |page: &Page| {
                let pairs = |s: &crate::service::Snapshot| {
                    let heard = s.replacements.iter().map(|r| r.heard.clone());
                    heard.collect::<Vec<_>>()
                };
                page.shared.read_snapshot(pairs).unwrap()
            };
            wait_for("the pairs", || heard(&page).len() == all.len());
            follow(&page.shared, page.cx);
            let at = middle(button, page.cx);
            double(at, &mut page);
            let mut left = all.to_vec();
            left.remove(n);
            assert_eq!(heard(&page), left);
        }
    }

    fn entry(heard: &str) -> crate::service::Replacement {
        crate::service::Replacement {
            heard: heard.into(),
            written: "X".into(),
        }
    }

    const OTHER: &str = "20261121T000000-0002";
    const PROMPT_ROW: &str = "20261122T000000-0003";
    const PLUS: &str = "dictation-tag-20261120T000000-0001";
    const PLUS_OTHER: &str = "dictation-tag-20261121T000000-0002";
    const CLOSE: &str = "dictation-tag-close";
    const MANAGE: &str = "dictation-tags-manage-open";
    const PENCIL: &str = "dictation-tag-rename-Work";
    const TRASH: &str = "dictation-tag-delete-Work";
    const CONFIRM: &str = "dictation-tag-delete-confirm-Work";
    const PROMPTS: &str = "dictation-prompts-delete";
    const CONFIRM_PROMPTS: &str = "dictation-prompts-delete-confirm";
    const REASON: &str = MANAGE_REFUSED;

    /// The section drawn over three dictations: [`ROW`] with the tag "Work", [`OTHER`] with none and
    /// a prompt, which the list hides.
    fn tagged<'a>(name: &str, cx: &'a mut TestAppContext) -> Page<'a> {
        let rig = rig(name);
        for id in [ROW, OTHER, PROMPT_ROW] {
            saved(&rig.store(), id, State::Done, None);
        }
        let page = Page::over(rig, cx);
        let mut page = drawn_over(page, |_, cx| cx.entity().into_any_element());
        for (id, tag) in [(ROW, "Work"), (PROMPT_ROW, "prompt")] {
            ask(TAG_ADD, json!({ "id": id, "tag": tag }), &mut page);
        }
        let shared = page.shared.clone();
        wait_for("the tags", || {
            shared.read_snapshot(|s| s.tags.iter().filter(|t| t.count > 0).count()) == Some(2)
        });
        follow(&shared, page.cx);
        for _ in 0..3 {
            draw(page.cx);
            page.cx.run_until_parked();
        }
        page
    }

    fn has_tag(shared: &Shared, name: &str) -> bool {
        shared.read_snapshot(|s| s.tags.iter().any(|t| t.tag.name == name)) == Some(true)
    }

    fn tag_id(page: &mut Page, name: &str) -> String {
        page.view.read_with(page.cx, |view, cx| {
            let tags = &view.model.read(cx).tags;
            let tag = tags.iter().find(|t| t.tag.name == name).unwrap();
            tag.tag.id.clone()
        })
    }

    /// Whether the tags popover is open, what it shows, and the refusal in it.
    fn managed(page: &mut Page) -> (bool, Manage, Option<String>) {
        page.view.read_with(page.cx, |view, _| {
            (
                view.managing,
                view.manage.clone(),
                view.manage_error.clone(),
            )
        })
    }

    /// Refuses every command until the host it returns is set again.
    fn refuse_all(page: &mut Page) -> Host {
        page.cx.update(|_, cx| {
            let works = cx.remove_global::<Host>();
            cx.set_global(Host {
                ask: |_, _| Err(CommandError::new(ErrorCode::Failed, "disk full")),
                ..quiet_host()
            });
            works
        })
    }

    fn disk_full() -> Option<String> {
        Some(t!("dictation.refusal.failed"))
    }

    /// What was sent, in order: the commands, the changed settings, and the settings pages opened,
    /// each as "settings" with its id.
    #[derive(Default)]
    struct Sent(Vec<(String, serde_json::Value)>);

    impl gpui::Global for Sent {}

    /// From now on a click only leaves its trace in [`Sent`].
    fn record_sent(page: &mut Page) {
        fn note(name: &str, args: serde_json::Value, cx: &mut App) {
            cx.global_mut::<Sent>().0.push((name.to_string(), args));
        }
        page.cx.update(|_, cx| {
            let works = cx.remove_global::<Host>();
            cx.set_global(Sent::default());
            cx.set_global(Host {
                dispatch: |command, cx| {
                    note(&command.name, command.args, cx);
                    true
                },
                ask: |command, cx| {
                    note(&command.name, command.args, cx);
                    Ok(json!({}))
                },
                store: note,
                show_settings: |id, cx| note("settings", json!(id), cx),
                ..works
            });
        });
    }

    fn take_sent(page: &mut Page) -> Vec<(String, serde_json::Value)> {
        (page.cx).update(|_, cx| std::mem::take(&mut cx.global_mut::<Sent>().0))
    }

    /// Whether the control `selector` sends one thing for the first click of a row, named `name`,
    /// and nothing for the later ones, also of a row that began elsewhere.
    fn sends_once(page: &mut Page, selector: &'static str, name: &str) {
        let at = middle(selector, page.cx);
        for (click_count, sends) in [(2, 0), (1, 1), (2, 0), (3, 0), (1, 1)] {
            click_at(at, click_count, page.cx);
            page.cx.run_until_parked();
            let sent = take_sent(page);
            let names: Vec<&str> = sent.iter().map(|(name, _)| name.as_str()).collect();
            assert_eq!(names, vec![name; sends], "{selector}: click {click_count}");
        }
    }

    #[gpui::test]
    fn a_double_click_on_the_hint_or_a_setup_step_counts_once(cx: &mut TestAppContext) {
        type Shows = fn(&mut DictationSection, &mut Context<DictationSection>) -> AnyElement;
        const HINT: Shows = |_, cx| {
            let hint = logic::language_hint(Some("fr"), &["en".into()]).expect("a suggestion");
            language_hint_view(&hint, None, cx)
        };
        let mut page = Page::new("ui-once-hint", cx);
        record_sent(&mut page);
        let dismiss = logic::dismiss_hint().name.to_string();
        let cases: [(&'static str, &str, Shows); 5] = [
            ("dictation-hint-add", "dictation.languages", HINT),
            ("dictation-hint-dismiss", &dismiss, HINT),
            ("dictation-hint-settings", "settings", HINT),
            ("dictation-step-model-change", "settings", |view, cx| {
                view.step(&Step::Model { done: false }, cx)
            }),
            ("dictation-step-hotkey-set", "settings", |view, cx| {
                view.step(&Step::Hotkey { key: None }, cx)
            }),
        ];
        for (selector, name, shows) in cases {
            page = drawn_over(page, shows);
            sends_once(&mut page, selector, name);
        }
    }

    #[gpui::test]
    fn a_double_click_on_the_main_button_or_pause_counts_once(cx: &mut TestAppContext) {
        let page = Page::new("ui-once-main", cx);
        let mut page = drawn_over(page, |view, cx| view.top(&[], cx).into_any_element());
        record_sent(&mut page);
        let set = |page: &mut Page, phase: Phase, paused: bool| {
            page.view.update(page.cx, |view, cx| {
                view.model.update(cx, |model, _| {
                    model.phase = phase;
                    model.paused = paused;
                })
            });
        };
        set(&mut page, Phase::Idle, false);
        sends_once(&mut page, "dictation-main", TOGGLE);
        for paused in [false, true] {
            set(&mut page, Phase::Recording, paused);
            sends_once(&mut page, "dictation-main", TOGGLE);
            let (_, _, command) = panel::pause_control(paused);
            sends_once(&mut page, "dictation-pause", command);
        }
    }

    #[gpui::test]
    fn a_double_click_on_a_button_of_a_row_counts_once(cx: &mut TestAppContext) {
        let rig = rig("ui-once-row");
        saved(&rig.store(), ROW, State::Done, Some(&[0.0; 16_000]));
        let page = Page::over(rig, cx);
        let mut page = drawn_over(page, |_, cx| cx.entity().into_any_element());
        record_sent(&mut page);
        sends_once(&mut page, "dictation-copy-20261120T000000-0001", COPY);
        sends_once(&mut page, "dictation-play-20261120T000000-0001", PLAY);
        sends_once(
            &mut page,
            "dictation-continue-20261120T000000-0001",
            REVIEW_CONTINUE,
        );
        page.view.update(page.cx, |view, cx| {
            view.model.update(cx, |model, _| {
                model.playing = Some(crate::service::Playing {
                    id: ROW.into(),
                    duration_ms: 1_000,
                });
            })
        });
        sends_once(
            &mut page,
            "dictation-play-stop-20261120T000000-0001",
            PLAY_STOP,
        );

        let mut page = drawn_over(page, |view, cx| {
            let row = RowView {
                text: String::new(),
                meta: "14:05".into(),
                status: Status::WaitingForModel,
                can_copy: false,
                can_retry: true,
                edited: false,
            };
            view.row(ROW, row, None, false, None, Vec::new(), cx)
        });
        sends_once(&mut page, "dictation-retry-20261120T000000-0001", RETRY);
    }

    #[gpui::test]
    fn a_double_click_on_a_row_opens_or_closes_it_once(cx: &mut TestAppContext) {
        const BODY: &str = "dictation-body-20261120T000000-0001";
        const META: &str = "dictation-meta-20261120T000000-0001";
        let page = drawn("ui-once-open", |_, cx| cx.entity().into_any_element(), cx);
        for (closes, clicks) in [(META, 2), (BODY, 3)] {
            for (selector, opens) in [(closes, false), (BODY, true)] {
                let at = middle(selector, page.cx);
                for click_count in 1..=clicks {
                    click_at(at, click_count, page.cx);
                    let open = page.view.read_with(page.cx, |view, _| view.open.is_some());
                    assert_eq!(open, opens, "{selector}: click {click_count}");
                }
            }
        }
    }

    /// Clicks where `selector` is, and expects `state` to go from `before` to `after` with the first
    /// click of a row only: not with the later clicks of a row that began elsewhere, and no further
    /// with those of its own row, whatever is there by then.
    fn turns_once<T: PartialEq + std::fmt::Debug>(
        page: &mut Page,
        selector: &'static str,
        state: impl Fn(&mut Page) -> T,
        [before, after]: [T; 2],
    ) {
        page.cx.run_until_parked();
        let at = middle(selector, page.cx);
        for (click_count, expected) in [
            (2, &before),
            (3, &before),
            (1, &after),
            (2, &after),
            (3, &after),
        ] {
            click_at(at, click_count, page.cx);
            page.cx.run_until_parked();
            assert_eq!(&state(page), expected, "{selector}: click {click_count}");
        }
    }

    #[gpui::test]
    fn a_double_click_on_the_offer_counts_once(cx: &mut TestAppContext) {
        let mut page = drawn("ui-once-offer", |_, cx| cx.entity().into_any_element(), cx);
        let state = |page: &mut Page| {
            let pairs = page.shared.read_snapshot(|s| s.replacements.len());
            (offered(page), pairs)
        };
        for (selector, pairs) in [
            ("dictation-replace-dismiss", 0),
            ("dictation-replace-always", 1),
        ] {
            page.run(|view, _, cx| {
                let (heard, written) = pair().unwrap();
                view.offer = Some(Offer {
                    id: ROW.into(),
                    heard,
                    written,
                });
                cx.notify();
            });
            let turns = [(pair(), Some(0)), (None, Some(pairs))];
            turns_once(&mut page, selector, state, turns);
        }
    }

    #[gpui::test]
    fn a_double_click_on_cancel_or_save_of_an_edit_counts_once(cx: &mut TestAppContext) {
        let mut page = drawn("ui-once-edit", |_, cx| cx.entity().into_any_element(), cx);
        let old = page.text();
        let state = |page: &mut Page| {
            let (editing, open) = page.view.read_with(page.cx, |view, _| {
                (view.editor.is_some(), view.open.is_some())
            });
            (editing, open, page.text())
        };
        for (selector, text) in [
            ("dictation-edit-cancel", old.clone()),
            ("dictation-edit-save", Some("Mine.".to_string())),
        ] {
            page.run(|view, window, cx| {
                view.start_edit(ROW, window, cx);
                let field = view.editor.as_ref().unwrap().field.clone();
                field.update(cx, |input, cx| input.set_value("Mine.", window, cx));
            });
            let turns = [(true, true, old.clone()), (false, true, text)];
            turns_once(&mut page, selector, state, turns);
        }
    }

    /// The tags below keep the later clicks inside the popover, which is lower without its question.
    #[gpui::test]
    fn a_double_click_on_a_button_of_the_tags_popover_counts_once(cx: &mut TestAppContext) {
        let mut page = tagged("ui-once-manage", cx);
        for name in ["Zeta", "Zulu"] {
            ask(TAG_ADD, json!({ "id": OTHER, "tag": name }), &mut page);
        }
        let shared = page.shared.clone();
        wait_for("the tags", || has_tag(&shared, "Zulu"));
        follow(&shared, page.cx);
        let tag = tag_id(&mut page, "Work");
        testing::click(MANAGE, page.cx);
        let state = |page: &mut Page| (managed(page), has_tag(&page.shared, "Works"));
        for (selector, asks, renamed) in [
            (
                "dictation-tag-delete-cancel",
                Manage::Delete(tag.clone()),
                false,
            ),
            (
                "dictation-prompts-delete-cancel",
                Manage::DeletePrompts,
                false,
            ),
            (
                "dictation-tag-rename-cancel",
                Manage::Rename(tag.clone()),
                false,
            ),
            ("dictation-tag-rename-save", Manage::Rename(tag), true),
        ] {
            page.run(|view, window, cx| {
                view.set_manage(asks.clone(), cx);
                let field = view.fields.as_ref().unwrap().rename.clone();
                field.update(cx, |input, cx| input.set_value("Works", window, cx));
            });
            let turns = [
                ((true, asks, None), false),
                ((true, Manage::List, None), renamed),
            ];
            turns_once(&mut page, selector, state, turns);
        }
        assert_eq!(
            page.shared.read_snapshot(|s| s.dictations.len()),
            Some(3),
            "nothing is deleted"
        );
    }

    #[gpui::test]
    fn a_double_click_on_a_button_of_a_popover_opens_or_closes_it_once(cx: &mut TestAppContext) {
        let mut page = tagged("ui-once-popover", cx);
        let open = |page: &mut Page| {
            page.view
                .read_with(page.cx, |view, _| (view.tagging.clone(), view.managing))
        };
        let closed = (None, false);
        for (selector, opened) in [
            (PLUS, (Some(ROW.to_string()), false)),
            (MANAGE, (None, true)),
        ] {
            turns_once(&mut page, selector, open, [closed.clone(), opened.clone()]);
            turns_once(&mut page, selector, open, [opened, closed.clone()]);
        }
    }

    #[gpui::test]
    fn a_double_click_on_more_of_a_row_leaves_its_menu_open(cx: &mut TestAppContext) {
        let mut page = tagged("ui-once-more", cx);
        refuse_all(&mut page);
        let button = page.cx.debug_bounds(MORE).expect("drawn");
        let line = gpui::point(button.right() - px(24.), button.bottom() + px(20.));
        for (row, opens) in [
            (&[2, 3][..], false),
            (&[1, 2], true),
            (&[1, 2, 3], true),
            (&[1, 2, 1, 2], false),
        ] {
            page.run(|view, _, _| view.row_refused = None);
            for &click_count in row {
                click_at(button.center(), click_count, page.cx);
            }
            click_at(line, 1, page.cx);
            page.cx.run_until_parked();
            let deletes = row_refused(&mut page).map(|(id, _)| id);
            let expected = opens.then(|| ROW.to_string());
            assert_eq!(deletes, expected, "Delete after clicks {row:?}");
        }
    }

    #[gpui::test]
    fn a_double_click_on_a_chip_or_show_prompts_counts_once(cx: &mut TestAppContext) {
        let mut page = tagged("ui-once-chip", cx);
        let narrow = |page: &mut Page| page.view.read_with(page.cx, |view, _| view.narrow.clone());
        let chips = page.view.read_with(page.cx, |view, cx| {
            let untagged = view.listing.as_ref().unwrap().untagged;
            logic::chips(&view.model.read(cx).tags, untagged, &view.narrow)
        });
        let selectors = ["dictation-chip-0", "dictation-chip-1", "dictation-chip-2"];
        assert_eq!(chips.len(), selectors.len());
        for (selector, chip) in selectors.into_iter().zip(chips) {
            let mut picked = Narrow::default();
            picked.toggle(&chip.id);
            let turns = [Narrow::default(), picked.clone()];
            turns_once(&mut page, selector, narrow, turns);
            let turns = [picked, Narrow::default()];
            turns_once(&mut page, selector, narrow, turns);
        }

        for id in [ROW, OTHER] {
            ask(DELETE, json!({ "id": id }), &mut page);
        }
        let shared = page.shared.clone();
        wait_for("the deletes", || {
            shared.read_snapshot(|s| s.dictations.len()) == Some(1)
        });
        follow(&shared, page.cx);
        let mut prompts = Narrow::default();
        prompts.toggle(&ChipId::Tag(PROMPT.to_string()));
        let turns = [Narrow::default(), prompts];
        turns_once(&mut page, "dictation-prompts-show", narrow, turns);
    }

    #[gpui::test]
    fn a_tag_box_takes_the_first_click_of_a_row_and_each_key(cx: &mut TestAppContext) {
        let page = tagged("ui-tag-box-row", cx);
        let mut page = drawn_over(page, |view, cx| view.tag_menu(ROW, cx));
        record_sent(&mut page);
        let work = tag_id(&mut page, "Work");
        draw(page.cx);
        page.cx.update(|window, cx| window.focus_next(cx));
        for (selector, sends) in [
            (
                "dictation-tag-box-Prompt",
                (TAG_ADD.to_string(), json!({ "id": ROW, "tag": "Prompt" })),
            ),
            (
                "dictation-tag-box-Work",
                (TAG_REMOVE.to_string(), json!({ "id": ROW, "tag": work })),
            ),
        ] {
            let sent = take_sent;
            let at = middle(selector, page.cx);
            for click_count in [2, 3] {
                click_at(at, click_count, page.cx);
                assert_eq!(sent(&mut page), [], "{selector}: elsewhere, {click_count}");
            }
            click_at(at, 1, page.cx);
            assert_eq!(
                sent(&mut page),
                std::slice::from_ref(&sends),
                "{selector}: a click"
            );
            for click_count in [2, 3] {
                click_at(at, click_count, page.cx);
                assert_eq!(sent(&mut page), [], "{selector}: its row, {click_count}");
            }
            draw(page.cx);
            page.cx.update(|window, cx| window.focus_next(cx));
            for key in ["space", "enter"] {
                press(key, page.cx);
                let keystroke = gpui::Keystroke::parse(key).unwrap();
                (page.cx).simulate_event(gpui::KeyUpEvent { keystroke });
                assert_eq!(
                    sent(&mut page),
                    std::slice::from_ref(&sends),
                    "{selector}: {key}"
                );
            }
        }
    }

    fn tagging(page: &mut Page) -> Option<String> {
        page.view.read_with(page.cx, |view, _| view.tagging.clone())
    }

    /// Focuses the field of a new tag, then the control `steps` stops before it, or the one after
    /// it for `None`.
    fn focus_from_field(steps: Option<usize>, page: &mut Page) {
        let field =
            (page.view).read_with(page.cx, |v, _| v.fields.as_ref().unwrap().new_tag.clone());
        draw(page.cx);
        page.cx.update(|window, cx| {
            field.update(cx, |field, cx| field.focus(window, cx));
            match steps {
                Some(steps) => (0..steps).for_each(|_| window.focus_prev(cx)),
                None => window.focus_next(cx),
            }
        });
    }

    /// Presses and lets go `key`, as a focused button needs.
    fn strike(key: &'static str, page: &mut Page) {
        press(key, page.cx);
        let keystroke = gpui::Keystroke::parse(key).unwrap();
        (page.cx).simulate_event(gpui::KeyUpEvent { keystroke });
        page.cx.run_until_parked();
        draw(page.cx);
    }

    #[gpui::test]
    fn the_add_of_a_tag_takes_the_first_click_of_a_row_and_each_key(cx: &mut TestAppContext) {
        const ADD: &str = "dictation-tag-add";
        let mut page = tagged("ui-tag-add-row", cx);
        testing::click(PLUS, page.cx);
        press("a", page.cx);
        page.cx.update(|_, cx| {
            cx.remove_global::<Host>();
            cx.set_global(Sent::default());
            cx.set_global(Host {
                ask: |command, cx| {
                    let sent = &mut cx.global_mut::<Sent>().0;
                    sent.push((command.name.to_string(), command.args));
                    Err(CommandError::new(ErrorCode::Failed, "disk full"))
                },
                ..quiet_host()
            });
        });
        let sent = |page: &mut Page| {
            page.cx.run_until_parked();
            draw(page.cx);
            (page.cx).update(|_, cx| std::mem::take(&mut cx.global_mut::<Sent>().0))
        };
        let once = [(TAG_ADD.to_string(), json!({ "id": ROW, "tag": "a" }))];
        let click = |click_count, page: &mut Page| {
            let at = middle(ADD, page.cx);
            click_at(at, click_count, page.cx);
            sent(page)
        };
        for click_count in [2, 3] {
            assert_eq!(
                click(click_count, &mut page),
                [],
                "elsewhere, {click_count}"
            );
        }
        assert_eq!(click(1, &mut page), once, "a click");
        for click_count in [2, 3] {
            assert_eq!(click(click_count, &mut page), [], "its row, {click_count}");
        }
        for key in ["space", "enter"] {
            focus_from_field(None, &mut page);
            strike(key, &mut page);
            assert_eq!(sent(&mut page), once, "{key}");
        }
    }

    #[gpui::test]
    fn the_close_of_a_tag_popover_takes_the_first_click_of_a_row_and_each_key(
        cx: &mut TestAppContext,
    ) {
        let mut page = tagged("ui-tag-close-row", cx);
        let row = Some(ROW.to_string());
        testing::click(PLUS, page.cx);
        let at = middle(CLOSE, page.cx);
        for click_count in [2, 3] {
            click_at(at, click_count, page.cx);
            assert_eq!(tagging(&mut page), row, "elsewhere, {click_count}");
        }
        for click_count in [1, 2, 3] {
            click_at(at, click_count, page.cx);
            page.cx.run_until_parked();
            draw(page.cx);
            assert_eq!(tagging(&mut page), None, "a triple click, {click_count}");
        }
        for key in ["space", "enter"] {
            testing::click(PLUS, page.cx);
            assert_eq!(tagging(&mut page), row);
            let boxes = page.view.read_with(page.cx, |view, cx| {
                let model = view.model.read(cx);
                let dictation = model.listed.iter().find(|d| d.id == ROW).unwrap();
                logic::checklist(&model.tags, dictation).len()
            });
            focus_from_field(Some(boxes + 1), &mut page);
            strike(key, &mut page);
            assert_eq!(tagging(&mut page), None, "{key}");
        }
    }

    #[gpui::test]
    fn a_delete_in_the_tags_popover_waits_for_its_answer(cx: &mut TestAppContext) {
        let mut page = tagged("ui-delete-waits", cx);
        let shared = page.shared.clone();
        let tag = tag_id(&mut page, "Work");
        testing::click(MANAGE, page.cx);
        assert_eq!(managed(&mut page), (true, Manage::List, None));

        for (opens, confirm, cancel, asks) in [
            (
                TRASH,
                CONFIRM,
                "dictation-tag-delete-cancel",
                Manage::Delete(tag),
            ),
            (
                PROMPTS,
                CONFIRM_PROMPTS,
                "dictation-prompts-delete-cancel",
                Manage::DeletePrompts,
            ),
        ] {
            testing::click(opens, page.cx);
            let asking = (true, asks.clone(), None);
            assert_eq!(managed(&mut page), asking);
            let at = middle(confirm, page.cx);
            click_at(at, 2, page.cx);
            assert_eq!(
                managed(&mut page),
                asking,
                "a second click confirms nothing"
            );
            let idle = fill(confirm, page.cx);
            let try_all = |page: &mut Page| {
                assert_ne!(fill(confirm, page.cx), idle, "{confirm} looks disabled");
                for button in [confirm, cancel, MANAGE, PLUS_OTHER] {
                    testing::click(button, page.cx);
                    assert_eq!(managed(page), asking, "{button}");
                }
                press("escape", page.cx);
                click_at(gpui::point(px(2.), px(2.)), 1, page.cx);
                assert_eq!(managed(page), asking, "neither Escape nor a click outside");
                assert!(page.cx.debug_bounds(confirm).is_some(), "still drawn");
                assert_eq!(page.view.read_with(page.cx, |v, _| v.tagging.clone()), None);
            };

            let works = refuse_all(&mut page);
            testing::click(confirm, page.cx);
            try_all(&mut page);
            page.cx.run_until_parked();
            let refused = (true, asks.clone(), disk_full());
            assert_eq!(
                managed(&mut page),
                refused,
                "a late refusal shows at the question"
            );
            draw(page.cx);
            let reason = page.cx.debug_bounds(REASON).expect("drawn");
            assert!(reason.top() >= page.cx.debug_bounds(confirm).unwrap().bottom());
            testing::click(cancel, page.cx);
            assert_eq!(managed(&mut page), (true, Manage::List, None), "cancelled");

            testing::click(opens, page.cx);
            testing::click(confirm, page.cx);
            page.cx.run_until_parked();
            assert_eq!(managed(&mut page), refused);
            page.cx.update(|_, cx| cx.set_global(works));
            let gate = hold(&shared);
            testing::click(confirm, page.cx);
            try_all(&mut page);
            drop(gate);
            page.cx.run_until_parked();
            assert_eq!(
                managed(&mut page),
                (asks != Manage::DeletePrompts, Manage::List, None),
                "deleted on a retry"
            );
            draw(page.cx);
            assert!(page.cx.debug_bounds(confirm).is_none());
        }
        assert!(!has_tag(&shared, "Work"));
        assert_eq!(shared.read_snapshot(|s| s.dictations.len()), Some(2));
        assert!(!managed(&mut page).0, "no tags, no popover");
    }

    #[gpui::test]
    fn a_delete_of_a_tag_that_goes_meanwhile_says_so(cx: &mut TestAppContext) {
        let mut page = tagged("ui-delete-gone", cx);
        let shared = page.shared.clone();
        let tag = tag_id(&mut page, "Work");
        testing::click(MANAGE, page.cx);
        testing::click(TRASH, page.cx);
        let gate = hold(&shared);
        ask(TAG_DELETE, json!({ "tag": tag }), &mut page);
        testing::click(CONFIRM, page.cx);
        drop(gate);
        page.cx.run_until_parked();
        let unknown = says(Error::UnknownTag(tag.clone()));
        assert_eq!(managed(&mut page), (true, Manage::Delete(tag), unknown));
        draw(page.cx);
        assert!(page.cx.debug_bounds(CONFIRM).is_none());
        assert!(page.cx.debug_bounds(REASON).is_some());
        press("escape", page.cx);
        assert_eq!(managed(&mut page), (false, Manage::List, None));
    }

    #[gpui::test]
    fn the_tag_popover_stays_while_a_tag_is_named(cx: &mut TestAppContext) {
        let mut page = tagged("ui-tag-stays", cx);
        let shared = page.shared.clone();
        let state = |page: &mut Page| {
            page.view.read_with(page.cx, |view, cx| {
                let field = &view.fields.as_ref().unwrap().new_tag;
                let typed = field.read(cx).value().to_string();
                (view.tagging.clone(), typed, view.tag_error.clone())
            })
        };
        let try_all = |page: &mut Page| {
            let sent = state(page);
            for button in [CLOSE, PLUS, PLUS_OTHER, MANAGE, "dictation-chip-0"] {
                testing::click(button, page.cx);
                assert_eq!(state(page), sent, "{button}");
            }
            press("escape", page.cx);
            press("escape", page.cx);
            click_at(gpui::point(px(2.), px(2.)), 1, page.cx);
            assert_eq!(state(page), sent, "neither Escape nor a click outside");
            assert!(!managed(page).0);
            let narrow = page.view.read_with(page.cx, |view, _| view.narrow.clone());
            assert_eq!(narrow, Narrow::default(), "its row stays listed");
            draw(page.cx);
            assert!(page.cx.debug_bounds(CLOSE).is_some(), "still drawn");
        };

        testing::click(PLUS, page.cx);
        press("a", page.cx);
        let row = Some(ROW.to_string());
        assert_eq!(state(&mut page), (row.clone(), "a".into(), None));
        let works = refuse_all(&mut page);
        press("enter", page.cx);
        try_all(&mut page);
        page.cx.run_until_parked();
        assert_eq!(state(&mut page), (row.clone(), "a".into(), disk_full()));
        press("b", page.cx);
        assert_eq!(
            state(&mut page),
            (row.clone(), "ab".into(), None),
            "goes on typing"
        );
        testing::click(PLUS_OTHER, page.cx);
        let other = Some(OTHER.to_string());
        assert_eq!(state(&mut page).0, other, "opens after a refusal");
        testing::click(CLOSE, page.cx);
        assert_eq!(state(&mut page).0, None, "closes after a refusal");

        page.cx.update(|_, cx| cx.set_global(works));
        testing::click(PLUS, page.cx);
        press("a", page.cx);
        let gate = hold(&shared);
        press("enter", page.cx);
        try_all(&mut page);
        drop(gate);
        page.cx.run_until_parked();
        assert_eq!(state(&mut page), (None, String::new(), None), "added");
        assert!(has_tag(&shared, "a"));
        testing::click(PLUS_OTHER, page.cx);
        assert_eq!(state(&mut page).0, other, "opens after a success");
        press("escape", page.cx);
        assert_eq!(state(&mut page).0, None);
    }

    #[gpui::test]
    fn the_tags_popover_stays_while_a_tag_is_renamed(cx: &mut TestAppContext) {
        let mut page = tagged("ui-rename-stays", cx);
        let tag = tag_id(&mut page, "Work");
        let name = |page: &mut Page| {
            page.view.read_with(page.cx, |view, cx| {
                let field = &view.fields.as_ref().unwrap().rename;
                field.read(cx).value().to_string()
            })
        };
        testing::click(MANAGE, page.cx);
        testing::click(PENCIL, page.cx);
        press("end", page.cx);
        press("s", page.cx);
        assert_eq!(name(&mut page), "Works");
        refuse_all(&mut page);
        press("enter", page.cx);
        let sent = (true, Manage::Rename(tag.clone()), None);
        for button in [MANAGE, PLUS_OTHER, PROMPTS] {
            testing::click(button, page.cx);
            assert_eq!(managed(&mut page), sent, "{button}");
        }
        press("escape", page.cx);
        click_at(gpui::point(px(2.), px(2.)), 1, page.cx);
        assert_eq!(managed(&mut page), sent);
        page.cx.run_until_parked();
        let refused = (true, Manage::Rename(tag), disk_full());
        assert_eq!(managed(&mut page), refused);
        assert_eq!(name(&mut page), "Works");
        press("s", page.cx);
        assert_eq!(name(&mut page), "Workss", "goes on typing");
        press("escape", page.cx);
        assert_eq!(managed(&mut page), (false, Manage::List, None));
    }

    /// The question in place of the button may put its Delete under the pointer.
    #[gpui::test]
    fn the_second_click_of_a_double_click_confirms_no_delete(cx: &mut TestAppContext) {
        let mut page = tagged("ui-tag-delete", cx);
        let tag = tag_id(&mut page, "Work");
        testing::click(MANAGE, page.cx);
        for (confirm, asks) in [
            (CONFIRM, Manage::Delete(tag)),
            (CONFIRM_PROMPTS, Manage::DeletePrompts),
        ] {
            page.run(|view, _, cx| view.set_manage(asks.clone(), cx));
            let at = middle(confirm, page.cx);
            click_at(at, 2, page.cx);
            page.cx.run_until_parked();
            assert_eq!(managed(&mut page), (true, asks, None));
            assert!(has_tag(&page.shared, "Work"));
            assert_eq!(page.shared.read_snapshot(|s| s.dictations.len()), Some(3));
        }
    }

    const MORE: &str = "dictation-more-20261120T000000-0001";
    const MORE_OTHER: &str = "dictation-more-20261121T000000-0002";

    /// Where the menu of the row with the button `more` has its Delete, the menu being open.
    fn delete_item(more: &'static str, page: &mut Page) -> Point<Pixels> {
        testing::click(more, page.cx);
        let button = page.cx.debug_bounds(more).expect("drawn");
        gpui::point(button.right() - px(24.), button.bottom() + px(20.))
    }

    fn click_delete(more: &'static str, page: &mut Page) {
        let at = delete_item(more, page);
        click_at(at, 1, page.cx);
    }

    fn row_refused(page: &mut Page) -> Option<(String, String)> {
        page.view
            .read_with(page.cx, |view, _| view.row_refused.clone())
    }

    fn has_row(shared: &Shared, id: &str) -> bool {
        shared.read_snapshot(|s| s.dictations.iter().any(|d| d.id == id)) == Some(true)
    }

    #[gpui::test]
    fn a_refused_delete_of_a_dictation_says_why_under_its_row(cx: &mut TestAppContext) {
        let mut page = tagged("ui-row-delete", cx);
        let shared = page.shared.clone();
        for open in [None, Some(ROW.to_string())] {
            page.run(|view, _, cx| {
                view.open = open.clone();
                cx.notify();
            });
            let works = refuse_all(&mut page);
            click_delete(MORE, &mut page);
            assert_eq!(row_refused(&mut page), None, "no answer yet");
            page.cx.run_until_parked();
            let refused = disk_full().map(|reason| (ROW.to_string(), reason));
            assert_eq!(row_refused(&mut page), refused, "open: {open:?}");
            draw(page.cx);
            let reason = page.cx.debug_bounds(ROW_REFUSED).expect("drawn");
            let more = page.cx.debug_bounds(MORE).expect("the row is still there");
            let other = page.cx.debug_bounds(MORE_OTHER).expect("drawn");
            assert!(reason.top() >= more.bottom(), "under its own row");
            assert!(
                other.bottom() <= more.top() || other.top() >= reason.bottom(),
                "over no other row"
            );
            assert!(has_row(&shared, ROW));
            page.cx.update(|_, cx| cx.set_global(works));
        }

        let gate = hold(&shared);
        click_delete(MORE, &mut page);
        assert_eq!(row_refused(&mut page), None, "a retry clears the reason");
        drop(gate);
        page.cx.run_until_parked();
        draw(page.cx);
        assert!(!has_row(&shared, ROW), "deleted on a retry");
        assert!(page.cx.debug_bounds(MORE).is_none(), "its row is gone");
        assert!(page.cx.debug_bounds(ROW_REFUSED).is_none());
        assert!(has_row(&shared, OTHER));
    }

    const COPY_ROW: &str = "dictation-copy-20261120T000000-0001";
    #[cfg(unix)]
    const RETRY_ROW: &str = "dictation-retry-20261120T000000-0001";

    /// Clicks `button` and waits for the answer; the reason under a row and the new log lines that
    /// have `cause`, from every thread.
    fn click_and_read(
        button: &'static str,
        cause: &str,
        page: &mut Page,
    ) -> (Option<(String, String)>, Vec<String>) {
        let lines = || {
            let mut lines = toolcrab_core::testing::logged();
            lines.retain(|line| line.contains(cause));
            lines
        };
        let before = lines().len();
        testing::click(button, page.cx);
        page.cx.run_until_parked();
        let (ended, calls) = std::sync::mpsc::channel();
        assert!(page.shared.run(move |_| ended.send(()).unwrap()));
        calls.recv().unwrap();
        draw(page.cx);
        (row_refused(page), lines().split_off(before))
    }

    #[gpui::test]
    fn a_failed_copy_says_why_under_its_row_and_is_logged_once(cx: &mut TestAppContext) {
        const CAUSE: &str = "the fake outlet fails";
        toolcrab_core::testing::capture_logs();
        let rig = rig("ui-row-copy");
        for id in [ROW, OTHER] {
            saved(&rig.store(), id, State::Done, None);
        }
        let failing = rig.failing_outlet();
        let page = Page::over(rig, cx);
        let mut page = drawn_over(page, |_, cx| cx.entity().into_any_element());
        let line = format!("a change was refused: {CAUSE}");
        let shown = Some((ROW.to_string(), t!("dictation.refusal.failed")));
        for open in [None, Some(ROW.to_string())] {
            page.run(|view, _, cx| {
                view.open = open.clone();
                cx.notify();
            });
            *failing.lock().unwrap() = true;
            for time in 1..=2 {
                let (reason, lines) = click_and_read(COPY_ROW, CAUSE, &mut page);
                assert_eq!(reason, shown, "{open:?}, failure {time}");
                assert_eq!(lines, std::slice::from_ref(&line), "failure {time}");
                let reason = page.cx.debug_bounds(ROW_REFUSED).expect("drawn");
                let row = page.cx.debug_bounds(COPY_ROW).expect("drawn");
                assert!(reason.top() >= row.bottom(), "under its own row");
            }
            *failing.lock().unwrap() = false;
            let (reason, lines) = click_and_read(COPY_ROW, CAUSE, &mut page);
            assert_eq!((reason, lines), (None, Vec::new()), "a copy that works");
            assert!(page.cx.debug_bounds(ROW_REFUSED).is_none());
        }

        *failing.lock().unwrap() = true;
        assert!(click_and_read(COPY_ROW, CAUSE, &mut page).0.is_some());
        click_delete(MORE, &mut page);
        page.cx.run_until_parked();
        assert!(!has_row(&page.shared, ROW), "Delete still works");
        assert!(has_row(&page.shared, OTHER));
        assert_eq!(row_refused(&mut page), None);
    }

    /// The section over the dictation [`ROW`], whose recognition failed; its folder.
    #[cfg(unix)]
    fn to_retry<'a>(name: &str, cx: &'a mut TestAppContext) -> (Page<'a>, std::path::PathBuf) {
        let rig = rig(name);
        let mut d = saved(&rig.store(), ROW, State::Transcribing, Some(&[0.0; 16_000]));
        d.append(crate::service::testing::chunk(0, 10, "Kept."))
            .unwrap();
        d.fail("raw".into(), Failure::Decoder).unwrap();
        rig.store().save(&d).unwrap();
        let dir = rig.store().session_dir(ROW).unwrap();
        let page = Page::over(rig, cx);
        let mut page = drawn_over(page, |_, cx| cx.entity().into_any_element());
        page.run(|view, _, _| view.open = None);
        (page, dir)
    }

    #[cfg(unix)]
    fn state(page: &Page) -> Option<State> {
        (page.shared)
            .read_snapshot(|s| s.dictations.first().map(|d| d.state))
            .flatten()
    }

    #[cfg(unix)]
    #[gpui::test]
    fn a_failed_retry_says_why_under_its_row_and_is_logged_once(cx: &mut TestAppContext) {
        use std::os::unix::fs::PermissionsExt;
        toolcrab_core::testing::capture_logs();
        let (mut page, dir) = to_retry("ui-row-retry", cx);
        let set = |mode| {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let cause = dir.display().to_string();
        let shown = Some((ROW.to_string(), t!("dictation.refusal.no_permission")));
        let start = format!("a change was refused: cannot save dictation {ROW}: ");
        set(0o500);
        for time in 1..=2 {
            let (reason, lines) = click_and_read(RETRY_ROW, &cause, &mut page);
            assert_eq!(reason, shown, "failure {time}");
            assert_eq!(lines.len(), 1, "failure {time}: {lines:?}");
            assert!(lines[0].starts_with(&start), "{lines:?}");
            assert!(lines[0].ends_with("(os error 13)"), "{lines:?}");
            assert!(page.cx.debug_bounds(ROW_REFUSED).is_some());
            assert_eq!(state(&page), Some(State::Failed));
        }
        let (reason, lines) = click_and_read(COPY_ROW, &cause, &mut page);
        assert_eq!((reason, lines), (None, Vec::new()), "Copy still works");
        set(0o700);
        let gate = hold(&page.shared);
        testing::click(RETRY_ROW, page.cx);
        testing::click(RETRY_ROW, page.cx);
        page.view
            .update(page.cx, |view, cx| view.retry_row(ROW, cx));
        drop(gate);
        page.cx.run_until_parked();
        assert_eq!(row_refused(&mut page), None, "only the first one was sent");
        let (reason, lines) = click_and_read(COPY_ROW, &cause, &mut page);
        assert_eq!((reason, lines), (None, Vec::new()), "a retry that works");
        assert_eq!(state(&page), Some(State::Pending));
        assert!(page.cx.debug_bounds(RETRY_ROW).is_none());
    }

    /// The section over dictations that failed on `failures`, the oldest first, each with words
    /// when so told, drawn `width` points wide and as tall as it wants to be; their ids.
    fn failed<'a>(
        name: &str,
        failures: &[(Failure, bool)],
        width: f32,
        cx: &'a mut TestAppContext,
    ) -> (Page<'a>, Vec<String>) {
        let rig = rig(name);
        let mut ids = Vec::new();
        for (at, (failure, has_words)) in failures.iter().enumerate() {
            let id = format!("20261120T00000{at}-0001");
            let mut d = saved(&rig.store(), &id, State::Transcribing, None);
            if *has_words {
                d.append(crate::service::testing::chunk(0, 10, "Kept."))
                    .unwrap();
            }
            d.fail("raw".into(), *failure).unwrap();
            rig.store().save(&d).unwrap();
            ids.push(id);
        }
        let page = Page::over(rig, cx);
        let mut page = drawn_over(page, |_, cx| cx.entity().into_any_element());
        page.run(|view, _, _| view.open = None);
        fit(&mut page, width);
        (page, ids)
    }

    /// Draws the section `width` points wide and as tall as it wants to be; that height.
    fn fit(page: &mut Page, width: f32) -> f32 {
        for _ in 0..3 {
            let height = page.run(|view, _, cx| view.height(cx));
            page.cx.simulate_resize(gpui::size(px(width), px(height)));
            draw(page.cx);
            page.cx.run_until_parked();
        }
        page.run(|view, _, cx| view.height(cx))
    }

    #[gpui::test]
    fn the_section_grows_with_what_stopped_a_start_as_drawn(cx: &mut TestAppContext) {
        let silent = || Some(MicProblem::Silent);
        let short = || Some(t!("dictation.section.not_running"));
        let long = || Some(t!("dictation.refusal.no_permission"));
        let failures = [(Failure::Model, true)];
        let mut wrapped = Vec::new();
        for (name, width) in [("ui-top-narrow", NARROW), ("ui-top-wide", 1200.0)] {
            let (mut page, ids) = failed(name, &failures, width, cx);
            let plain = fit(&mut page, width);
            let list = f32::from(failure_bounds(&ids[0], &mut page).top());
            for (mic, refusal) in [
                (None, short()),
                (None, long()),
                (silent(), None),
                (silent(), long()),
                (None, None),
            ] {
                let texts = [
                    (MIC_PROBLEM, mic.as_ref().map(mic_problem_text)),
                    (START_REFUSAL, refusal.clone()),
                ];
                page.run(|view, _, cx| {
                    view.model.update(cx, |model, cx| {
                        (model.mic, model.refusal) = (mic, refusal);
                        cx.notify();
                    })
                });
                let height = fit(&mut page, width);
                let mut added = 0.0;
                for (id, text) in texts {
                    let line = page.cx.debug_bounds(id);
                    assert_eq!(line.is_some(), text.is_some(), "{id}");
                    let (Some(line), Some(text)) = (line, text) else {
                        continue;
                    };
                    let whole = page.cx.update(|_, cx| failure_height(&text, width, cx));
                    assert_eq!(line.size, gpui::size(px(width), px(whole)), "{text}");
                    wrapped.push((width == NARROW, whole > FAILURE_LINE_HEIGHT));
                    added += whole + TOP_LINE_GAP;
                }
                assert_eq!(height - plain, added, "{width}: counted as drawn");
                let row = f32::from(failure_bounds(&ids[0], &mut page).top());
                assert_eq!(row - list, added, "{width}: the list keeps its room");
            }
        }
        assert!(wrapped.contains(&(true, true)), "{wrapped:?}");
        assert!(wrapped.contains(&(true, false)), "{wrapped:?}");
        assert!(!wrapped.contains(&(false, true)), "{wrapped:?}");
    }

    #[gpui::test]
    fn a_failed_text_action_is_whole_in_the_open_row_which_grows_with_it(cx: &mut TestAppContext) {
        use toolcrab_ui::action_row::{FAILED_LINE, failure_text};
        const OLDER: &str = "20261119T000000-0001";
        const NEXT: &str = "dictation-copy-20261119T000000-0001";
        for (name, width, wraps) in [
            ("ui-open-failed-narrow", NARROW, true),
            ("ui-open-failed-wide", 1200.0, false),
        ] {
            let rig = rig(name);
            for id in [OLDER, ROW] {
                saved(&rig.store(), id, State::Done, None);
            }
            let page = Page::over(rig, cx);
            let mut page = drawn_over(page, |_, cx| cx.entity().into_any_element());
            let mut drawn = |failure: Option<RewriteError>| {
                page.run(|view, _, cx| {
                    view.model.update(cx, |model, cx| {
                        model.text_actions.rewriter = RewriterState::Ready;
                        model.text_actions.failure = failure.map(|error| ActionFailure {
                            id: ROW.into(),
                            action: "clean-up".into(),
                            error,
                        });
                        cx.notify();
                    })
                });
                page.cx.simulate_resize(gpui::size(px(width), px(700.0)));
                draw(page.cx);
                page.cx.run_until_parked();
                draw(page.cx);
                let line = page.cx.debug_bounds(FAILED_LINE).map(|line| line.size);
                let next = page.cx.debug_bounds(NEXT).expect(NEXT);
                (line, f32::from(next.top()))
            };
            let room = width - 2.0 * ROW_PADDING;
            let (none, before) = drawn(None);
            assert!(none.is_none());
            let mut sizes = Vec::new();
            for error in [RewriteError::Empty, RewriteError::OutOfMemory] {
                let (line, after) = drawn(Some(error.clone()));
                sizes.push((error, line.expect("the failure line"), after - before));
            }
            assert_eq!(drawn(None).1, before, "given back");
            for (error, line, grown) in sizes {
                let text = failure_text(&toolcrab_ui::i18n::locale(), &error).unwrap();
                let whole = page.cx.update(|_, cx| failure_height(&text, room, cx));
                assert_eq!(line, gpui::size(px(room), px(whole)), "{text}");
                assert_eq!(grown, whole + ROW_LINE_GAP, "{text}");
                let long = error == RewriteError::OutOfMemory;
                assert_eq!(whole > FAILURE_LINE_HEIGHT, long && wraps, "{text}");
            }
        }
    }

    /// The longest sentence of all languages for a change without the permission.
    fn longest_refusal() -> String {
        let error = Error::Failed(Fault {
            cause: Cause::NoPermission,
            reason: "raw".into(),
        });
        toolcrab_ui::i18n::available()
            .into_iter()
            .map(|locale| refusal_text(locale, &error))
            .max_by_key(|text| text.chars().count())
            .unwrap()
    }

    /// Draws a short reason, the longest one of all languages, and none again in the row [`ROW`],
    /// which `opens` readies and `tell` gives its reason; `line` shows it. Each is whole at both
    /// widths, and the next row moves by the line's height.
    fn assert_reason_is_whole(
        name: &str,
        line: &'static str,
        opens: fn(&mut DictationSection, &mut Window, &mut Context<DictationSection>),
        tell: fn(&mut DictationSection, Option<String>),
        cx: &mut TestAppContext,
    ) {
        const OLDER: &str = "20261119T000000-0001";
        const NEXT: &str = "dictation-copy-20261119T000000-0001";
        let longest = longest_refusal();
        let words: &'static str = Box::leak(format!("{line}-text").into_boxed_str());
        for (at, width) in [("narrow", NARROW), ("wide", 1200.0)] {
            let rig = rig(&format!("{name}-{at}"));
            for id in [OLDER, ROW] {
                saved(&rig.store(), id, State::Done, None);
            }
            let page = Page::over(rig, cx);
            let mut page = drawn_over(page, |_, cx| cx.entity().into_any_element());
            page.run(opens);
            let mut drawn = |reason: Option<&str>| {
                let reason = reason.map(String::from);
                page.run(|view, _, cx| {
                    tell(view, reason);
                    cx.notify();
                });
                page.cx.simulate_resize(gpui::size(px(width), px(700.0)));
                for _ in 0..2 {
                    draw(page.cx);
                    page.cx.run_until_parked();
                }
                let sizes = [line, words].map(|id| page.cx.debug_bounds(id).map(|b| b.size));
                let next = page.cx.debug_bounds(NEXT).expect(NEXT);
                (sizes, f32::from(next.top()))
            };
            let (none, before) = drawn(None);
            assert_eq!(none, [None, None]);
            let room = width - 2.0 * ROW_PADDING;
            let shown = ["Not done.", &longest].map(|text| (text, drawn(Some(text))));
            assert_eq!(drawn(None), (none, before), "given back");
            for (text, ([line, words], after)) in shown {
                let whole = page.cx.update(|_, cx| failure_height(text, room, cx));
                let line = line.expect("the failure line");
                assert_eq!(line, gpui::size(px(room), px(whole)), "{text}");
                assert_eq!(words.expect("its text").height, line.height, "{text}");
                assert_eq!(after - before, whole + ROW_LINE_GAP, "{text}");
                let wraps = text == longest && width == NARROW;
                assert_eq!(whole > FAILURE_LINE_HEIGHT, wraps, "{width}: {text}");
            }
        }
    }

    #[gpui::test]
    fn why_a_delete_was_refused_is_whole_under_its_closed_or_open_row(cx: &mut TestAppContext) {
        let tell = |view: &mut DictationSection, reason: Option<String>| {
            view.set_row_refused(reason.map(|reason| (ROW.into(), reason)));
        };
        let closed = |view: &mut DictationSection, _: &mut Window, _: &mut Context<_>| {
            view.open = None;
        };
        assert_reason_is_whole("ui-delete-why-closed", ROW_REFUSED, closed, tell, cx);
        assert_reason_is_whole("ui-delete-why-open", ROW_REFUSED, |_, _, _| (), tell, cx);
    }

    #[gpui::test]
    fn the_section_has_room_for_why_a_delete_was_refused(cx: &mut TestAppContext) {
        const ROW_END: f32 = 4.0;
        let longest = longest_refusal();
        let english = t!("dictation.refusal.no_permission");
        for (name, width, rows) in [
            ("ui-delete-room-one", NARROW, 1),
            ("ui-delete-room-five", NARROW, logic::VISIBLE_ROWS),
            ("ui-delete-room-wide", 1200.0, 1),
        ] {
            let rig = rig(name);
            let ids: Vec<String> = (0..rows)
                .map(|at| format!("20261120T00000{at}-0001"))
                .collect();
            for id in &ids {
                saved(&rig.store(), id, State::Done, None);
            }
            let page = Page::over(rig, cx);
            let mut page = drawn_over(page, |_, cx| cx.entity().into_any_element());
            page.run(|view, _, _| view.open = None);
            let plain = fit(&mut page, width);
            for reason in ["Not done.", &english, &longest] {
                let refused = Some((ids[0].clone(), reason.to_string()));
                page.run(|view, _, cx| {
                    view.set_row_refused(refused);
                    cx.notify();
                });
                let height = fit(&mut page, width);
                let line = page.cx.debug_bounds(ROW_REFUSED).expect("the reason");
                let room = width - 2.0 * ROW_PADDING;
                let whole = page.cx.update(|_, cx| failure_height(reason, room, cx));
                assert_eq!(line.size.height, px(whole), "{name}: {reason}");
                assert_eq!(height - plain, whole + ROW_LINE_GAP, "{name}: {reason}");
                let bottom = line.bottom() + px(ROW_END);
                assert!(bottom <= px(height), "{name}: {bottom:?} of {height}");
                let wraps = width == NARROW && reason != "Not done.";
                assert_eq!(whole > FAILURE_LINE_HEIGHT, wraps, "{name}: {reason}");
            }
            page.run(|view, _, cx| {
                view.set_row_refused(None);
                cx.notify();
            });
            assert_eq!(fit(&mut page, width), plain, "{name}: given back");
        }
    }

    #[gpui::test]
    fn why_a_save_was_refused_is_whole_under_the_editor(cx: &mut TestAppContext) {
        assert_reason_is_whole(
            "ui-edit-why",
            EDIT_REFUSED,
            |view, window, cx| view.start_edit(ROW, window, cx),
            |view, reason| view.editor.as_mut().expect("the editor").error = reason,
            cx,
        );
    }

    #[gpui::test]
    fn why_a_change_was_refused_is_whole_in_the_open_row(cx: &mut TestAppContext) {
        assert_reason_is_whole(
            "ui-change-why",
            CHANGE_REFUSED,
            |_, _, _| (),
            |view, reason| view.refused = reason.map(|reason| (ROW.into(), reason)),
            cx,
        );
    }

    #[gpui::test]
    fn the_speakers_problem_is_whole_in_the_open_row_which_grows_with_it(cx: &mut TestAppContext) {
        const OLDER: &str = "20261119T000000-0001";
        const NEXT: &str = "dictation-copy-20261119T000000-0001";
        const WORDS: &str = "dictation-speaker-problem-text";
        for (name, width, lines) in [
            ("ui-speaker-tight", 180.0, 4..=12),
            ("ui-speaker-narrow", NARROW, 2..=4),
            ("ui-speaker-wide", 1200.0, 1..=1),
        ] {
            let rig = rig(name);
            for id in [OLDER, ROW] {
                saved(&rig.store(), id, State::Done, Some(&[0.0; 16_000]));
            }
            let page = Page::over(rig, cx);
            let mut page = drawn_over(page, |_, cx| cx.entity().into_any_element());
            let mut drawn = |problem: Option<SpeakerProblem>| {
                page.run(|view, _, cx| {
                    view.model.update(cx, |model, cx| {
                        model.speaker = problem;
                        cx.notify();
                    })
                });
                page.cx.simulate_resize(gpui::size(px(width), px(700.0)));
                for _ in 0..2 {
                    draw(page.cx);
                    page.cx.run_until_parked();
                }
                let sizes = [SPEAKER_PROBLEM, WORDS]
                    .map(|id| page.cx.debug_bounds(id).map(|bounds| bounds.size));
                let next = page.cx.debug_bounds(NEXT).expect(NEXT);
                (sizes, f32::from(next.top()))
            };
            let (none, before) = drawn(None);
            assert_eq!(none, [None, None]);
            let problems = [
                SpeakerProblem::NoDevice,
                SpeakerProblem::Failed("raw".into()),
            ];
            let shown = problems.map(|problem| (problem.clone(), drawn(Some(problem))));
            assert_eq!(drawn(None), (none, before), "given back");
            let room = width - 2.0 * ROW_PADDING;
            for (problem, ([line, words], after)) in shown {
                let text = speaker_text(&toolcrab_ui::i18n::locale(), &problem);
                let whole = page.cx.update(|_, cx| failure_height(&text, room, cx));
                let line = line.expect("the failure line");
                assert_eq!(line, gpui::size(px(room), px(whole)), "{width}: {text}");
                assert_eq!(words.expect(WORDS).height, line.height, "{width}: {text}");
                assert_eq!(after - before, whole + ROW_LINE_GAP, "{width}: {text}");
                let count = (whole / FAILURE_LINE_HEIGHT) as usize;
                assert!(lines.contains(&count), "{width}: {count} lines, {text}");
            }
        }
    }

    #[gpui::test]
    fn why_a_tag_was_refused_is_whole_in_its_popover_which_grows_with_it(cx: &mut TestAppContext) {
        const MENU: &str = "dictation-tag-menu";
        const WORDS: &str = "dictation-tag-refused-text";
        let longest = longest_refusal();
        let mut page = tagged("ui-tag-why", cx);
        page.cx.simulate_resize(gpui::size(px(NARROW), px(700.0)));
        testing::click(PLUS, page.cx);
        let mut drawn = |reason: Option<&str>| {
            let reason = reason.map(String::from);
            page.run(|view, _, cx| {
                view.tag_error = reason;
                cx.notify();
            });
            for _ in 0..2 {
                draw(page.cx);
                page.cx.run_until_parked();
            }
            let menu = page.cx.debug_bounds(MENU).expect("the popover");
            let found = [TAG_REFUSED, WORDS].map(|id| page.cx.debug_bounds(id));
            (menu, found)
        };
        let (before, none) = drawn(None);
        assert_eq!(none, [None, None]);
        let shown = ["Not done.", &longest].map(|text| (text, drawn(Some(text))));
        assert_eq!(drawn(None), (before, none), "given back");
        for (text, (menu, [line, words])) in shown {
            let line = line.expect("the failure line");
            let whole = page
                .cx
                .update(|_, cx| failure_height(text, POPOVER_WIDTH, cx));
            let size = gpui::size(px(POPOVER_WIDTH), px(whole));
            assert_eq!(line.size, size, "{text}");
            assert_eq!(words.expect(WORDS).size.height, line.size.height, "{text}");
            assert_eq!(menu.size.width, before.size.width, "{text}");
            let grown = f32::from(menu.size.height - before.size.height);
            assert_eq!(grown, whole + tokens::GAP, "{text}");
            assert_eq!(menu.bottom(), line.bottom(), "{text}: the popover holds it");
            assert!(menu.left() >= px(0.0), "{text}");
            assert!(menu.right() <= px(NARROW), "{text}");
            assert!(menu.bottom() <= px(700.0), "{text}");
            assert_eq!(whole > FAILURE_LINE_HEIGHT, text == longest, "{text}");
        }
    }

    #[gpui::test]
    fn why_a_change_of_the_tags_was_refused_is_whole_in_their_popover(cx: &mut TestAppContext) {
        const LIST: &str = "dictation-tags-manage-list";
        const WORDS: &str = "dictation-tags-manage-refused-text";
        const GAP: f32 = 4.0;
        let longest = longest_refusal();
        let mut page = tagged("ui-manage-why", cx);
        let tag = tag_id(&mut page, "Work");
        page.cx.simulate_resize(gpui::size(px(NARROW), px(700.0)));
        testing::click(MANAGE, page.cx);
        for manage in [
            Manage::Rename(tag.clone()),
            Manage::Delete(tag),
            Manage::DeletePrompts,
            Manage::Rename("gone".into()),
        ] {
            let mut drawn = |reason: Option<&str>| {
                let (manage, reason) = (manage.clone(), reason.map(String::from));
                page.run(|view, _, cx| {
                    (view.manage, view.manage_error) = (manage, reason);
                    cx.notify();
                });
                for _ in 0..2 {
                    draw(page.cx);
                    page.cx.run_until_parked();
                }
                let list = page.cx.debug_bounds(LIST).expect("the popover").size;
                let found = [REASON, WORDS].map(|id| page.cx.debug_bounds(id).map(|b| b.size));
                (list, found)
            };
            let (before, none) = drawn(None);
            assert_eq!(none, [None, None], "{manage:?}");
            let shown = ["Not done.", &longest].map(|text| (text, drawn(Some(text))));
            assert_eq!(drawn(None), (before, none), "{manage:?}: given back");
            for (text, (list, [line, words])) in shown {
                let at = format!("{manage:?}: {text}");
                let whole = page
                    .cx
                    .update(|_, cx| failure_height(text, POPOVER_WIDTH, cx));
                let line = line.expect("the failure line");
                assert_eq!(line, gpui::size(px(POPOVER_WIDTH), px(whole)), "{at}");
                assert_eq!(words.expect(WORDS).height, line.height, "{at}");
                let grown = (f32::from(before.height) + whole + GAP).min(LIST_MAX_HEIGHT);
                assert_eq!(list, gpui::size(before.width, px(grown)), "{at}");
                assert_eq!(whole > FAILURE_LINE_HEIGHT, text == longest, "{at}");
            }
        }
    }

    /// [`logic::section_height`] keeps two lines under the button.
    #[gpui::test]
    fn what_blocks_a_start_fits_the_room_kept_for_it_in_each_language(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        for locale in toolcrab_ui::i18n::available() {
            for key in ["needs_model", "needs_microphone", "not_running"] {
                let key = format!("dictation.section.{key}");
                let text = toolcrab_ui::i18n::text_in(locale, &key, &[]);
                assert_ne!(text, key, "{locale}");
                let whole = cx.update(|cx| failure_height(&text, Drawn::FIRST.width, cx));
                assert!(whole <= 2.0 * logic::LINE_HEIGHT, "{locale}: {text}");
            }
        }
    }

    #[gpui::test]
    fn what_blocks_a_start_is_whole_under_the_button_and_the_top_grows(cx: &mut TestAppContext) {
        use logic::Blocker;
        const TOP: &str = "top";
        const WORDS: &str = "dictation-start-blocked-text";
        const TOO_NARROW: f32 = 100.0;
        let button = logic::BUTTON_HEIGHT + TOP_LINE_GAP;
        let model = Step::Model { done: false };
        let microphone = Step::Microphone {
            done: false,
            can_request: true,
        };
        let mut page = drawn("ui-blocked", |_, _| div().into_any_element(), cx);
        for (step, running, blocker) in [
            (model.clone(), true, Blocker::Model),
            (microphone, true, Blocker::Microphone),
            (model, false, Blocker::NotRunning),
        ] {
            let text = blocker_text(blocker);
            page.run(|view, _, cx| {
                view.model.update(cx, |model, _| {
                    model.model = running.then(Default::default);
                })
            });
            for width in [TOO_NARROW, NARROW, 1200.0] {
                let (view, step) = (page.view.clone(), step.clone());
                page.cx.update(|window, cx| {
                    window.replace_root(cx, |_, _| {
                        testing::Page::new(move |_, cx| {
                            let steps = std::slice::from_ref(&step);
                            let top = view.update(cx, |view, cx| view.top(steps, cx));
                            let top = top.w_full().debug_selector(|| TOP.into());
                            div().size_full().child(top).into_any_element()
                        })
                    });
                });
                page.cx.simulate_resize(gpui::size(px(width), px(700.0)));
                draw(page.cx);
                let [line, words, top] =
                    [START_BLOCKED, WORDS, TOP].map(|id| page.cx.debug_bounds(id).expect(id).size);
                let whole = page.cx.update(|_, cx| failure_height(&text, width, cx));
                let at = format!("{text} at {width}");
                assert_eq!(line, gpui::size(px(width), px(whole)), "{at}");
                assert_eq!(words.height, line.height, "{at}");
                assert_eq!(top.height, px(button + whole), "{at}");
                let wraps = width == TOO_NARROW;
                assert_eq!(whole > FAILURE_LINE_HEIGHT, wraps, "{at}");
            }
        }
    }

    fn failure_bounds(id: &str, page: &mut Page) -> gpui::Bounds<Pixels> {
        let selector: &'static str = Box::leak(format!("dictation-failure-{id}").into_boxed_str());
        page.cx.debug_bounds(selector).expect(selector)
    }

    const NARROW: f32 = 276.0;

    #[gpui::test]
    fn what_a_dictation_failed_on_is_whole_across_its_row(cx: &mut TestAppContext) {
        let failures = [
            (Failure::Audio, false),
            (Failure::Model, false),
            (Failure::Model, true),
        ];
        for (name, width, wraps) in [
            ("ui-row-failed-narrow", NARROW, true),
            ("ui-row-failed-wide", 900.0, false),
        ] {
            let (mut page, ids) = failed(name, &failures, width, cx);
            for (id, (failure, _)) in ids.iter().zip(failures) {
                let line = failure_bounds(id, &mut page);
                let text = t!(failure.text());
                let room = width - 2.0 * ROW_PADDING;
                let whole = page.cx.update(|_, cx| failure_height(&text, room, cx));
                assert_eq!(line.size, gpui::size(px(room), px(whole)), "{text}");
                if failure == Failure::Model {
                    assert_eq!(whole > FAILURE_LINE_HEIGHT, wraps, "{width}");
                }
            }
            assert!(page.cx.debug_bounds("dictation-row-status").is_none());
        }
    }

    #[gpui::test]
    fn the_section_has_room_for_what_five_dictations_failed_on(cx: &mut TestAppContext) {
        for (name, has_words) in [("ui-rows-wordless", false), ("ui-rows-words", true)] {
            let failures = [(Failure::Model, has_words); logic::VISIBLE_ROWS + 1];
            let (mut page, ids) = failed(name, &failures, NARROW, cx);
            let bottom = page.cx.update(|window, _| window.viewport_size().height);
            let newest = failure_bounds(&ids[ids.len() - 1], &mut page);
            let next = failure_bounds(&ids[ids.len() - 2], &mut page);
            let fifth = failure_bounds(&ids[1], &mut page);
            let padding = px(4.0);
            assert!(fifth.bottom() + padding <= bottom, "{fifth:?} {bottom:?}");
            if !has_words {
                let row = WORDLESS_ROW_HEIGHT + ROW_LINE_GAP + tokens::ROW_GAP;
                let pitch = next.bottom() - newest.bottom();
                assert_eq!(pitch, px(row) + newest.size.height);
            }

            let items = page.run(|view, _, cx| view.model.read(cx).items.clone());
            let mut added =
                |count| (page.cx).update(|_, cx| failures_height(&items[..count], NARROW, cx));
            let one = added(1);
            assert!(one > 0.0);
            assert_eq!(added(0), 0.0);
            assert_eq!(added(5), 5.0 * one);
            assert_eq!(added(6), added(5), "more rows scroll");
        }
    }

    #[gpui::test]
    fn the_section_counts_the_speech_models_state_as_drawn(cx: &mut TestAppContext) {
        const STATE: &str = "dictation-step-model-state";
        let (mut page, _) = failed("ui-model-state", &[], NARROW, cx);
        let mut drawn = |state: ModelState| {
            page.run(|view, _, cx| {
                view.model.update(cx, |model, cx| {
                    model.model = Some(state);
                    cx.notify();
                })
            });
            draw(page.cx);
            page.cx.run_until_parked();
            let row = page.cx.debug_bounds(STATE).map(|row| row.size.height);
            let height = page.run(|view, _, cx| view.height(cx));
            (row.map_or(0.0, f32::from), height)
        };
        let (plain, before) = drawn(ModelState::Missing);
        assert!(plain > 0.0 && plain <= logic::MODEL_STATE_HEIGHT, "{plain}");
        let (tall, grown) = drawn(ModelState::Failed(DownloadFailure {
            cause: FailureCause::DiskFull,
            detail: "raw".into(),
        }));
        assert!(tall > 2.0 * FAILURE_LINE_HEIGHT, "{tall}: it wraps");
        let counted = grown - before + logic::MODEL_STATE_HEIGHT;
        assert_eq!(counted, tall, "counted as drawn");
        assert_eq!(drawn(ModelState::Missing), (plain, before), "given back");
        drawn(ModelState::Failed(DownloadFailure {
            cause: FailureCause::DiskFull,
            detail: "raw".into(),
        }));
        let (_, ready) = drawn(ModelState::Ready);
        assert!(ready < before, "the row went, and its room with it");
    }

    #[gpui::test]
    fn a_short_failure_without_words_needs_no_more_room(cx: &mut TestAppContext) {
        let (mut page, _) = failed("ui-row-short", &[(Failure::Audio, false)], 900.0, cx);
        let items = page.run(|view, _, cx| view.model.read(cx).items.clone());
        let added = page.cx.update(|_, cx| failures_height(&items, 900.0, cx));
        assert_eq!(added, 0.0);
    }

    #[gpui::test]
    fn no_second_dictation_is_deleted_while_one_is(cx: &mut TestAppContext) {
        let mut page = tagged("ui-row-delete-twice", cx);
        let shared = page.shared.clone();
        let at = delete_item(MORE, &mut page);
        click_at(at, 2, page.cx);
        page.cx.run_until_parked();
        assert!(has_row(&shared, ROW), "a second click deletes nothing");

        let gate = hold(&shared);
        click_delete(MORE, &mut page);
        let deleting =
            |page: &mut Page| (page.view).read_with(page.cx, |view, _| view.deleting.under_way());
        assert!(deleting(&mut page));
        for more in [MORE, MORE_OTHER] {
            click_delete(more, &mut page);
        }
        let at = delete_item(MORE_OTHER, &mut page);
        page.cx.update(|_, cx| {
            page.view.update(cx, |view, cx| view.delete_row(OTHER, cx));
        });
        assert!(
            page.cx.debug_bounds(MORE).is_some(),
            "stays until the answer"
        );
        drop(gate);
        page.cx.run_until_parked();
        assert!(!deleting(&mut page));
        assert!(!has_row(&shared, ROW));
        assert!(has_row(&shared, OTHER), "only the first one was sent");
        assert_eq!(row_refused(&mut page), None);
        click_at(at, 1, page.cx);
        page.cx.run_until_parked();
        assert!(has_row(&shared, OTHER), "no menu opened meanwhile");
        click_delete(MORE_OTHER, &mut page);
        page.cx.run_until_parked();
        assert!(!has_row(&shared, OTHER), "the next one is taken");
    }

    #[gpui::test]
    fn a_reason_goes_with_its_dictation(cx: &mut TestAppContext) {
        let mut page = tagged("ui-row-delete-gone", cx);
        let shared = page.shared.clone();
        let works = refuse_all(&mut page);
        click_delete(MORE, &mut page);
        page.cx.run_until_parked();
        assert!(row_refused(&mut page).is_some());
        page.cx.update(|_, cx| cx.set_global(works));
        ask(DELETE, json!({ "id": ROW }), &mut page);
        wait_for("the delete", || !has_row(&shared, ROW));
        follow(&shared, page.cx);
        draw(page.cx);
        assert_eq!(row_refused(&mut page), None);
    }

    #[gpui::test]
    fn the_line_that_offers_the_text_model_gives_its_whole_sentence_in_a_tooltip(
        cx: &mut TestAppContext,
    ) {
        let show = |view: &mut DictationSection, cx: &mut Context<DictationSection>| {
            view.open = Some(ROW.into());
            cx.entity().into_any_element()
        };
        let page = drawn("ui-get-model-tip", show, cx);
        let whole = t!(toolcrab_ui::action_row::GET_MODEL);
        assert!(has_tooltip("dictation-get-model-line", &whole, page.cx));
    }

    #[gpui::test]
    fn each_cut_sentence_of_the_section_gives_the_whole_of_it_in_a_tooltip(
        cx: &mut TestAppContext,
    ) {
        type Shows = fn(&mut DictationSection, &mut Context<DictationSection>) -> AnyElement;
        fn hint() -> LanguageHint {
            logic::language_hint(Some("fr"), &["en".into()]).expect("a suggestion")
        }
        let mut page = Page::new("ui-cut-lines", cx);
        let cases: [(&str, String, Shows); 4] = [
            (HINT_TIP, hint().text, |_, cx| {
                language_hint_view(&hint(), None, cx)
            }),
            (
                "dictation-step-line",
                t!("dictation.section.microphone_ask"),
                |view, cx| {
                    let step = Step::Microphone {
                        done: false,
                        can_request: true,
                    };
                    view.step(&step, cx)
                },
            ),
            (
                "dictation-row-status",
                t!("dictation.section.waiting_model"),
                |view, cx| {
                    let row = RowView {
                        text: String::new(),
                        meta: "14:05".into(),
                        status: Status::WaitingForModel,
                        can_copy: false,
                        can_retry: false,
                        edited: false,
                    };
                    view.row(ROW, row, None, false, None, Vec::new(), cx)
                },
            ),
            ("dictation-audio-gone", t!(AUDIO_GONE), |_, cx| {
                cx.entity().into_any_element()
            }),
        ];
        for (selector, whole, shows) in cases {
            page = drawn_over(page, shows);
            assert!(has_tooltip(selector, &whole, page.cx), "{selector}");
        }
    }
}
