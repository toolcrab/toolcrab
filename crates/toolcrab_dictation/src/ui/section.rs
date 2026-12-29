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
    MouseButton, SharedString, StyledText, Subscription, Task, Window, canvas, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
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
    self, ChipId, LanguageHint, ListSource, Listing, MainButton, Narrow, Player, PromptAction,
    RowActions, RowKey, RowKind, RowView, Save, Status, Step, blocker_text, day_text, main_button,
    mic_problem_text, row_view, section_height, setup, status_text,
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
use toolcrab_ui::clicks::first_click;

/// The language suggestion's sentence, with its tooltip.
pub(super) const HINT_TIP: &str = "dictation-hint-tip";
/// How often the player's bar and time are redrawn while its row plays.
const PLAY_TICK: Duration = Duration::from_millis(100);
/// The editor grows with its text up to this many lines, then scrolls; it stays within
/// [`logic::OPEN_TEXT_MAX_HEIGHT`].
const EDITOR_ROWS: usize = 6;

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

/// The section's height now, from the model.
pub fn wanted_height(cx: &App) -> f32 {
    let Some(ui) = cx.try_global::<DictationUi>() else {
        return section_height(&[], 0, 0, 0, false);
    };
    let model = ui.0.read(cx);
    let notes = usize::from(model.refusal.is_some()) + usize::from(model.mic.is_some());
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
    section_height(&steps, notes, items.len(), days, chips) + hint + paste_hint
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
        .info()
        .small()
        .label(hint.add.clone())
        .on_click(move |_, _, cx| add_language(code, cx));
    let dismiss = icon_button(
        "dictation-hint-dismiss",
        Lucide::X,
        t!("dictation.language_hint.dismiss"),
    )
    .on_click(|_, _, cx| {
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
        .info()
        .outline()
        .small()
        .label(t!("dictation.language_hint.settings"))
        .on_click(|_, _, cx| host::show_settings(ID, cx));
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
    Section {
        id: ID,
        title_key: toolcrab_ui::key!("dictation.section.title"),
        icon: Lucide::MicAudioLines.into(),
        view: AnyView::from(view),
        height: Rc::new(wanted_height),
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
    /// The row whose Delete was refused, and why; until the next one or until the dictation is
    /// gone.
    delete_refused: Option<(String, String)>,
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
            delete_refused: None,
            changing: Change::default(),
            acting: Change::default(),
            offer: None,
            shown_open: None,
            bar: toolcrab_ui::seek::SeekTrack::default(),
            actions_width: Rc::default(),
            _model: observed,
        }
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
        self.set_delete_refused(None);
        let id = id.to_string();
        let command = Command::new(DELETE, json!({ "id": id }));
        self.deleting = send_detached(command, cx, |view: &mut Self, reason, _| {
            view.set_delete_refused(Some((id, reason)));
        });
    }

    /// The rows it stood under and stands under now are measured again: they may be out of view.
    fn set_delete_refused(&mut self, refused: Option<(String, String)>) {
        let before = std::mem::replace(&mut self.delete_refused, refused);
        for (id, _) in before.iter().chain(&self.delete_refused) {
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
        .on_click(cx.listener(|view, _, _, cx| view.press(cx)));
        let paused = model.paused;
        let recording = state == MainButton::Stop;
        let pause = recording.then(|| {
            let (icon, tooltip, command) = panel::pause_control(paused);
            let from = self.presentation;
            Button::new("dictation-pause")
                .large()
                .h(px(logic::BUTTON_HEIGHT))
                .w(px(logic::BUTTON_HEIGHT))
                .icon(icon)
                .tooltip(toolcrab_ui::tooltip::text(t!(tooltip)))
                .on_click(move |_, _, cx| dispatch_with(from, command, json!({}), cx))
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
        let mut block = v_flex().gap_1().child(row);
        if let MainButton::Dictate {
            blocked: Some(blocker),
        } = state
        {
            block = block.child(small(blocker_text(blocker), theme.warning));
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
        if let Some(problem) = &model.mic {
            block = block.child(small(mic_problem_text(problem), theme.warning));
        }
        if let Some(refusal) = &model.refusal {
            block = block.child(small(refusal.clone(), theme.danger));
        }
        block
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
                    .ghost()
                    .xsmall()
                    .label(t!("dictation.section.change"))
                    .tooltip(toolcrab_ui::tooltip::text(t!(
                        "dictation.section.change_tooltip"
                    )))
                    .on_click(|_, _, cx| host::show_settings(ID, cx));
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
                        .on_click(|_, _, cx| allow_microphone(cx))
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
                        .on_click(|_, _, cx| allow_microphone(cx))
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
                        .on_click(|_, _, cx| permission::ask(permission::Asked::Accessibility, cx))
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
                        .small()
                        .label(t!("dictation.section.set_key"))
                        .on_click(|_, _, cx| host::show_settings(ID, cx))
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
            block = block.child(model_state(
                h_flex()
                    .pl(px(16.0 + tokens::GAP))
                    .min_h(px(logic::MODEL_STATE_HEIGHT)),
                cx,
            ));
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
    /// open), More and Copy nearest the edge. A click on the text of a row with words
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
        let from = self.presentation;
        let (editing, controls) = match open {
            Some((editing, controls)) => (editing, Some(controls)),
            None => (None, None),
        };
        let open = controls.is_some();
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let status_id = SharedString::from(format!("dictation-status-{id}"));
        let status = status_text(&row.status).map(|text| {
            let color = match row.status {
                Status::Failed(_) => theme.danger,
                _ => muted,
            };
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
                        .text_color(color)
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
            .flex_1()
            .min_w_0()
            .gap_0p5()
            .children(text)
            .children(meta_inside)
            .when(expandable, |body| body.cursor_pointer().on_click(toggle()));
        let meta_below = meta_below.map(|meta| {
            meta.id(element("meta"))
                .when(expandable, |meta| meta.cursor_pointer().on_click(toggle()))
        });
        let retry = row.can_retry.then(|| {
            let id = id.to_string();
            Button::new(element("retry"))
                .xsmall()
                .label(t!("settings.model.retry"))
                .on_click(move |_, _, cx| dispatch_on(from, RETRY, &id, cx))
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
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            let (id, view) = (menu_id.clone(), view.clone());
            menu.item(
                PopupMenuItem::new(t!("dictation.section.delete"))
                    .icon(Lucide::Trash)
                    .on_click(first_click(move |_, _, cx| {
                        let _ = view.update(cx, |view, cx| view.delete_row(&id, cx));
                    })),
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
            .disabled(!row.can_copy || acting)
            .on_click(move |_, _, cx| dispatch_on(from, COPY, &copy_id, cx));
        let refused = self
            .delete_refused
            .as_ref()
            .filter(|(refused, _)| refused == id)
            .map(|(_, reason)| {
                div()
                    .debug_selector(|| "dictation-delete-refused".into())
                    .text_size(px(tokens::TEXT_SMALL))
                    .text_color(theme.danger)
                    .child(reason.clone())
            });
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
        let small = |text: String, color| {
            div()
                .text_size(px(tokens::TEXT_SMALL))
                .text_color(color)
                .child(text)
        };
        let keep_open = |block: gpui::Div| {
            block.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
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
                    .on_click(move |_, _, cx| dispatch_with(from, PLAY_STOP, json!({}), cx))
                } else {
                    let tooltip = if can_play {
                        t!("dictation.section.play")
                    } else {
                        t!(PLAY_RECORDING)
                    };
                    let id = id.clone();
                    icon_button(element("play"), Lucide::Play, tooltip)
                        .disabled(!can_play)
                        .on_click(move |_, _, cx| dispatch_on(from, PLAY, &id, cx))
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
                .on_click(first_click(cx.listener(move |view, _, window, cx| {
                    view.start_edit(&id, window, cx)
                })))
        });
        let review_open = model.review.is_some();
        let go_on = (editor.is_none()
            && logic::can_continue(d, model.recording, review_open, actions.acting()))
        .then(|| {
            let id = d.id.clone();
            Button::new(element("continue"))
                .xsmall()
                .ghost()
                .label(t!("dictation.panel.continue"))
                .on_click(move |_, _, cx| dispatch_on(from, REVIEW_CONTINUE, &id, cx))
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
                        false,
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
                            .xsmall()
                            .info()
                            .label(t!("dictation.section.replace_always"))
                            .on_click(cx.listener(|view, _, _, cx| view.take_offer(cx))),
                    )
                    .child(
                        icon_button(
                            element("replace-dismiss"),
                            Lucide::X,
                            t!("dictation.section.replace_dismiss"),
                        )
                        .on_click(cx.listener(|view, _, _, cx| view.dismiss_offer(cx))),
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
                            .on_click(first_click(cx.listener(move |view, _, _, cx| {
                                let args = json!({ "heard": heard });
                                let command = Command::new(REPLACEMENT_REMOVE, args);
                                view.send_from_row(&row, command, cx);
                            }))),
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
                            .xsmall()
                            .ghost()
                            .label(t!("dictation.section.cancel"))
                            .disabled(saving)
                            .on_click(cx.listener(|view, _, _, cx| view.cancel_edit(cx))),
                    )
                    .child(
                        Button::new(element("edit-save"))
                            .xsmall()
                            .primary()
                            .label(t!("dictation.section.save"))
                            .loading(saving)
                            .disabled(locked || saving)
                            .on_click(
                                cx.listener(|view, _, window, cx| view.save_edit(window, cx)),
                            ),
                    ),
            );
            if let Some(error) = &editor.error {
                controls = controls.child(small(error.clone(), theme.danger));
            }
            field = Some(
                keep_open(div().max_h(px(logic::OPEN_TEXT_MAX_HEIGHT)))
                    .child(Textarea::new(&editor.field).small().readonly(saving))
                    .into_any_element(),
            );
        }
        if let (Some(problem), Player::Controls { .. }) = (&model.speaker, &player) {
            let text = speaker_text(&toolcrab_ui::i18n::locale(), problem);
            controls = controls.child(small(text, theme.warning));
        }
        if let Some((_, reason)) = self.refused.as_ref().filter(|(id, _)| *id == d.id) {
            controls = controls.child(small(reason.clone(), theme.danger));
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
            .trigger(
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
                    .on_click(move |checked, _, cx| {
                        if *checked {
                            dispatch_with(from, TAG_ADD, json!({ "id": row, "tag": tag.name }), cx);
                        } else {
                            dispatch_with(
                                from,
                                TAG_REMOVE,
                                json!({ "id": row, "tag": tag.id }),
                                cx,
                            );
                        }
                    })
                    .into_any_element()
            })
            .collect();
        let theme = cx.theme();
        let error = self.tag_error.clone().map(|error| {
            div()
                .text_size(px(tokens::TEXT_SMALL))
                .text_color(theme.danger)
                .child(error)
        });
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
                        .loading(changing)
                        .disabled(changing)
                        .on_click(cx.listener(|view, _, window, cx| view.add_new_tag(window, cx))),
                )
        });
        let close = h_flex().justify_end().child(
            icon_button("dictation-tag-close", Lucide::X, t!("menus.window.close"))
                .debug_selector(|| "dictation-tag-close".into())
                .disabled(changing)
                .on_click(cx.listener(|view, _, window, cx| view.set_tagging(None, window, cx))),
        );
        v_flex()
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
            .trigger(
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
                                            .xsmall()
                                            .disabled(changing)
                                            .ghost()
                                            .label(t!("dictation.section.cancel"))
                                            .on_click(cx.listener(|view, _, _, cx| {
                                                view.set_manage(Manage::List, cx)
                                            })),
                                    )
                                    .child(
                                        Button::new(element("rename-save"))
                                            .xsmall()
                                            .loading(changing)
                                            .disabled(changing)
                                            .primary()
                                            .label(t!("dictation.section.save"))
                                            .on_click(cx.listener(|view, _, window, cx| {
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
                                            .on_click(cx.listener(|view, _, _, cx| {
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
                                            .on_click(first_click(cx.listener(
                                                move |view, _, window, cx| {
                                                    let args = json!({ "tag": delete_id });
                                                    let command = Command::new(TAG_DELETE, args);
                                                    view.send_managed(command, window, cx);
                                                },
                                            ))),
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
                                .on_click(first_click(
                                    cx.listener(move |view, _, window, cx| {
                                        view.start_rename(&rename_id, &rename_name, window, cx)
                                    }),
                                )),
                            )
                            .child(
                                icon_button(
                                    element("delete"),
                                    Lucide::Trash,
                                    t!("dictation.section.delete"),
                                )
                                .debug_selector(move || trash)
                                .disabled(changing)
                                .on_click(first_click(
                                    cx.listener(move |view, _, _, cx| {
                                        view.set_manage(Manage::Delete(delete_id.clone()), cx)
                                    }),
                                )),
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
            .w(px(POPOVER_WIDTH))
            .max_h(px(LIST_MAX_HEIGHT))
            .overflow_y_chained()
            .gap_1()
            .children(rows)
            .children(reason)
            .into_any_element()
    }

    /// Why the last change made in the tags popover was refused.
    fn manage_reason(&self, cx: &App) -> Option<gpui::Div> {
        let reason = self.manage_error.clone()?;
        Some(
            div()
                .debug_selector(|| "dictation-tags-manage-refused".into())
                .text_size(px(tokens::TEXT_SMALL))
                .text_color(cx.theme().danger)
                .child(reason),
        )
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
                                    .on_click(cx.listener(|view, _, _, cx| {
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
                                    .on_click(first_click(cx.listener(|view, _, window, cx| {
                                        let command = Command::new(DELETE_PROMPTS, json!({}));
                                        view.send_managed(command, window, cx);
                                    }))),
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
                            .on_click(first_click(cx.listener(|view, _, _, cx| {
                                view.set_manage(Manage::DeletePrompts, cx)
                            }))),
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
                    .on_click(cx.listener(move |view, _, _, cx| view.toggle_chip(&id, cx)))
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
                        .xsmall()
                        .info()
                        .outline()
                        .label(t!("dictation.section.show_prompts"))
                        .on_click(cx.listener(|view, _, _, cx| {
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
        if (self.delete_refused.as_ref()).is_some_and(|(id, _)| listed.iter().all(|d| d.id != *id))
        {
            self.delete_refused = None;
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
            .size_full()
            .gap(px(tokens::GAP))
            .children(hint)
            .children(setup)
            .child(top)
            .children(filters)
            .child(self.list(cx))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Pixels, Point, TestAppContext, VisualTestContext};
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
    use crate::service::{Error, RewriterState, State};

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
    const REASON: &str = "dictation-tags-manage-refused";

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
    const DELETE_REFUSED: &str = "dictation-delete-refused";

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

    fn delete_refused(page: &mut Page) -> Option<(String, String)> {
        page.view
            .read_with(page.cx, |view, _| view.delete_refused.clone())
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
            assert_eq!(delete_refused(&mut page), None, "no answer yet");
            page.cx.run_until_parked();
            let refused = disk_full().map(|reason| (ROW.to_string(), reason));
            assert_eq!(delete_refused(&mut page), refused, "open: {open:?}");
            draw(page.cx);
            let reason = page.cx.debug_bounds(DELETE_REFUSED).expect("drawn");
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
        assert_eq!(delete_refused(&mut page), None, "a retry clears the reason");
        drop(gate);
        page.cx.run_until_parked();
        draw(page.cx);
        assert!(!has_row(&shared, ROW), "deleted on a retry");
        assert!(page.cx.debug_bounds(MORE).is_none(), "its row is gone");
        assert!(page.cx.debug_bounds(DELETE_REFUSED).is_none());
        assert!(has_row(&shared, OTHER));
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
        assert_eq!(delete_refused(&mut page), None);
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
        assert!(delete_refused(&mut page).is_some());
        page.cx.update(|_, cx| cx.set_global(works));
        ask(DELETE, json!({ "id": ROW }), &mut page);
        wait_for("the delete", || !has_row(&shared, ROW));
        follow(&shared, page.cx);
        draw(page.cx);
        assert_eq!(delete_refused(&mut page), None);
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
