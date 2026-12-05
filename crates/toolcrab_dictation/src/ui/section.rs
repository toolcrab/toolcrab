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
use toolcrab_platform::Capability;
use toolcrab_ui::calendar;
use toolcrab_ui::paste::{FOCUS_POLL, FOCUS_WAIT};
use toolcrab_ui::rows::Rows;
use toolcrab_ui::scroll::ChainScroll as _;
use toolcrab_ui::{Lucide, Presentation, Section, host, icon_button, permission, t, tokens};

use super::DictationModel;
use super::contract::{DictationUi, dictation_settings, model_label, model_state};
use super::language_picker::{add_language, applied_codes};
use super::logic::{
    self, ChipId, LanguageHint, ListSource, Listing, MainButton, Narrow, Player, PromptAction,
    RowKey, RowKind, RowView, Save, Status, Step, blocker_text, day_text, main_button,
    mic_problem_text, row_view, section_height, setup, status_text,
};
use super::panel::{
    self, GroupClick, Levels, Measured, Phase, TICK, action_group, elapsed_text, level_meter,
    translate_to,
};
use super::panel_actions::{
    self, ActionLine, FieldShows, GET_MODEL, GET_MODEL_SETTINGS, Left, ReviewActions, Stamp,
    Translate, run_command, translate_command, undo_command,
};
use crate::commands::{
    AUDIO_GONE, COPY, DELETE, DELETE_PROMPTS, EDIT, EDIT_EMPTY, MIC_ASKED, MIC_BLOCKED, MicAccess,
    PLAY, PLAY_RECORDING, PLAY_STOP, REPLACEMENT_ADD, REPLACEMENT_REMOVE, RETRY, REVIEW_CONTINUE,
    TAG_ADD, TAG_DELETE, TAG_REMOVE, TAG_RENAME, TOGGLE, action_failure_text, mic_access,
    name_refusal, speaker_text,
};
use crate::service::{Dictation, NameError, Tag, tags::PROMPT};
use crate::{ID, Shared};

/// How often the player's bar and time are redrawn while its row plays.
const PLAY_TICK: Duration = Duration::from_millis(100);
/// The editor grows with its text up to this many lines, then scrolls; it stays within
/// `logic::OPEN_TEXT_MAX_HEIGHT`.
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

/// The line under the open paste step (`permission::accessibility_hint`), if any.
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
/// Language settings too; `compact`, the panel's one line with the short sentence.
pub(super) fn language_hint_view(hint: &LanguageHint, compact: bool, cx: &App) -> AnyElement {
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
    if compact {
        return h_flex()
            .w_full()
            .gap_2()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(hint.short.clone()),
            )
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
                    div()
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

/// Why a start from the section (or of a probe) did not happen, when the dispatch says only
/// that it failed.
pub(super) fn refusal_text(running: bool) -> String {
    match mic_access(toolcrab_platform::microphone()) {
        MicAccess::Ask => t!(MIC_ASKED),
        MicAccess::Blocked => t!(MIC_BLOCKED),
        MicAccess::Go if !running => t!("dictation.section.not_running"),
        MicAccess::Go => t!("dictation.section.start_failed"),
    }
}

/// Dispatches the toggle; a refusal is kept on the model, so the section shows it.
fn toggle(model: &Entity<DictationModel>, cx: &mut App) {
    if !host::dispatch(Command::new(TOGGLE, json!({})), cx) {
        let running = model.read(cx).model.is_some();
        model.update(cx, |model, cx| {
            model.refusal = Some(refusal_text(running));
            cx.notify();
        });
    }
}

/// A start or stop from `from` (the section's button, the quick item). When it closes the
/// panel (`host::close_before`), the toggle waits until the focus left Toolcrab, so the app the
/// user dictates into is in front when the recording starts (it is the one pasted into) or
/// stops (the paste needs it in front again).
pub(super) fn toggle_from(from: Presentation, model: Entity<DictationModel>, cx: &mut App) {
    model.update(cx, |model, _| model.refusal = None);
    if !host::close_before(from, TOGGLE, cx) {
        toggle(&model, cx);
        return;
    }
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(toolcrab_platform::PASTE_DELAY)
            .await;
        let mut waited = Duration::ZERO;
        while toolcrab_platform::this_app_is_active() && waited < FOCUS_WAIT {
            cx.background_executor().timer(FOCUS_POLL).await;
            waited += FOCUS_POLL;
        }
        cx.update(|cx| toggle(&model, cx));
    })
    .detach();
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
    /// When `original` was taken (`panel_actions::refreshed`).
    stamp: Stamp,
    field: Entity<TextareaState>,
    /// Why the last Save was refused.
    error: Option<String>,
    _events: Subscription,
}

/// "Always write it this way" in the open row of dictation `id`, after a saved edit taught
/// `heard → written` (`logic::replacement_offer`).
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
    /// While recording: pushes the bands to `levels` and redraws every `TICK`. Ends by itself
    /// once the service stops recording, drawn or not, and clears `recording` so a new
    /// recording starts it again.
    meter: Option<Task<()>>,
    /// The meter's bars.
    levels: Levels,
    /// The last draw saw a recording, until `meter` ends by itself: the edge that starts and
    /// stops `meter`.
    recording: bool,
    fields: Option<Fields>,
    narrow: Narrow,
    /// The list's items, made again when its `ListSource` changes.
    listing: Option<Listing>,
    rows: Rows<RowKey>,
    /// The open row whose height the list was last told about.
    measured_open: Option<String>,
    /// The row whose tag popover is open; its "+" stays shown.
    tagging: Option<String>,
    /// The row open to its whole text (`logic::click_open`, `logic::still_open`).
    open: Option<String>,
    /// Why the tag popover's last name was refused.
    tag_error: Option<String>,
    manage: Manage,
    /// Why the last rename was refused.
    rename_error: Option<String>,
    /// The open row's editor (`logic::keeps_editor`).
    editor: Option<Editor>,
    /// Until its row closes, Edit is pressed again, or it is taken or dismissed.
    offer: Option<Offer>,
    /// The open row as last drawn, while the search and chips keep it (`logic::stops_playback`).
    shown_open: Option<String>,
    /// The left edge and width of the open row's progress bar, measured at paint, in window
    /// pixels: a click on the bar seeks by them.
    bar: Rc<Cell<(f32, f32)>>,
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
            manage: Manage::List,
            rename_error: None,
            editor: None,
            offer: None,
            shown_open: None,
            bar: Rc::default(),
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
                |this, _, event: &InputEvent, _, cx| match event {
                    InputEvent::PressEnter { .. } => this.save_rename(cx),
                    InputEvent::Change if this.rename_error.is_some() => {
                        this.rename_error = None;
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
    /// editor has changes its row stays open (`logic::click_open_editing`).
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
        let events = cx.subscribe(&field, |this, _, event: &InputEvent, cx| match event {
            InputEvent::PressEnter {
                secondary: true, ..
            } => this.save_edit(cx),
            InputEvent::Change => {
                if let Some(editor) = this.editor.as_mut().filter(|e| e.error.is_some()) {
                    editor.error = None;
                    cx.notify();
                }
            }
            _ => {}
        });
        let stamp = self.actions_of(d, cx).stamp();
        self.editor = Some(Editor {
            id: id.to_string(),
            original,
            stamp,
            field,
            error: None,
            _events: events,
        });
        self.offer = None;
        cx.notify();
    }

    /// The text actions of `d` (`ReviewActions::of_dictation`).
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
    /// while it is open, else on the saved one; `translate` is the Translate button painted.
    fn action_click(
        &mut self,
        id: &str,
        translate: &Translate,
        click: GroupClick,
        cx: &mut Context<Self>,
    ) {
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
        };
        host::dispatch(command, cx);
    }

    fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        self.editor = None;
        cx.notify();
    }

    /// Save: an empty text keeps the editor with the refusal; the same text just closes it; a
    /// change is sent, and the editor stays when the dispatch fails, so nothing typed is lost.
    fn save_edit(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.editor else {
            return;
        };
        let typed = editor.field.read(cx).value().to_string();
        match logic::save_edit(&editor.original, &typed) {
            Save::Empty => editor.error = Some(t!(EDIT_EMPTY)),
            Save::Unchanged => self.editor = None,
            Save::Send(text) => {
                let args = json!({ "id": editor.id, "text": text });
                if host::dispatch(Command::new(EDIT, args), cx) {
                    let known = {
                        let m = self.model.read(cx);
                        logic::known_replacements(&m.replacements, m.builtin_on, &m.builtin_off)
                    };
                    self.offer = logic::replacement_offer(&editor.original, &text, &known).map(
                        |(heard, written)| Offer {
                            id: editor.id.clone(),
                            heard,
                            written,
                        },
                    );
                    self.editor = None;
                } else if self.model.read(cx).model.is_none() {
                    editor.error = Some(t!("dictation.section.not_running"));
                }
            }
        }
        cx.notify();
    }

    /// Always on the offer: adds its pair and hides it.
    fn take_offer(&mut self, cx: &mut Context<Self>) {
        let from = self.presentation;
        if let Some(offer) = self.offer.take() {
            let args = json!({ "heard": offer.heard, "written": offer.written });
            dispatch_with(from, REPLACEMENT_ADD, args, cx);
        }
        cx.notify();
    }

    fn dismiss_offer(&mut self, cx: &mut Context<Self>) {
        self.offer = None;
        cx.notify();
    }

    fn toggle_chip(&mut self, chip: &ChipId, cx: &mut Context<Self>) {
        self.narrow.toggle(chip);
        self.rows.to_top();
        cx.notify();
    }

    /// A row's tag popover opened (`Some`) or closed: the field starts empty.
    fn set_tagging(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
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
        let from = self.presentation;
        let (Some(id), Some(fields)) = (self.tagging.clone(), &self.fields) else {
            return;
        };
        let typed = fields.new_tag.read(cx).value().to_string();
        match logic::name_to_add(&typed) {
            Ok(name) => {
                dispatch_with(from, TAG_ADD, json!({ "id": id, "tag": name }), cx);
                self.set_tagging(None, window, cx);
            }
            Err(error) => {
                self.tag_error = Some(name_text(&error));
                cx.notify();
            }
        }
    }

    fn start_rename(&mut self, id: &str, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.manage = Manage::Rename(id.to_string());
        self.rename_error = None;
        if let Some(fields) = &self.fields {
            let name = name.to_string();
            fields.rename.update(cx, |input, cx| {
                input.set_value(name, window, cx);
                input.focus(window, cx);
            });
        }
        cx.notify();
    }

    fn save_rename(&mut self, cx: &mut Context<Self>) {
        let from = self.presentation;
        let (Manage::Rename(id), Some(fields)) = (self.manage.clone(), &self.fields) else {
            return;
        };
        let typed = fields.rename.read(cx).value().to_string();
        let tags = self.model.read(cx).tags.clone();
        match logic::name_to_rename(&tags, &id, &typed) {
            Ok(name) => {
                dispatch_with(from, TAG_RENAME, json!({ "tag": id, "name": name }), cx);
                self.manage = Manage::List;
                self.rename_error = None;
            }
            Err(error) => self.rename_error = Some(name_text(&error)),
        }
        cx.notify();
    }

    fn set_manage(&mut self, manage: Manage, cx: &mut Context<Self>) {
        self.manage = manage;
        self.rename_error = None;
        cx.notify();
    }

    /// The click on the main button.
    fn press(&mut self, cx: &mut Context<Self>) {
        toggle_from(self.presentation, self.model.clone(), cx);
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
            // In the hint's place, so the section keeps its height.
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
                        div()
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
                div()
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
    /// (`expandable`) opens it: `text` is then its whole text (`logic::full_text`), wrapped and
    /// scrolling past `logic::OPEN_TEXT_MAX_HEIGHT`, with a chevron before the time saying so,
    /// and `open` holds its editor (in place of the text, when editing) and its controls.
    #[allow(clippy::too_many_arguments)]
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
                .child(div().min_w_0().truncate().text_color(color).child(text))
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
        // An open row's controls and time line go under the buttons on the right, across the
        // whole row, so the player and the learned lines get its full width.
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
                .label(t!("settings.dictation.model_retry"))
                .on_click(move |_, _, cx| dispatch_on(from, RETRY, &id, cx))
        });
        let menu_id = id.to_string();
        let more = icon_button(
            element("more"),
            Lucide::Ellipsis,
            t!("dictation.section.more"),
        )
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            let id = menu_id.clone();
            menu.item(
                PopupMenuItem::new(t!("dictation.section.delete"))
                    .icon(Lucide::Trash)
                    .on_click(move |_, _, cx| dispatch_on(from, DELETE, &id, cx)),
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
            .into_any_element()
    }

    /// The open row of `d`: its editor while editing, and under it the player (or the line that
    /// its audio is gone) with Edit nearest the edge, or Cancel and Save while editing, then the
    /// editor's refusal and the speaker's problem. A click in them does not close the row.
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
        let measured = Measured::of(&actions, &translate, window);
        let fit = measured.fit(
            panel_actions::beside_undo(f64::from(self.actions_width.get()))
                - panel_actions::translate_room(measured.translate()),
        );
        let row_actions = logic::row_actions(d, &actions, typed.as_deref(), fit);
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
            Player::Gone => div()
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
                let measured = self.bar.clone();
                let measure = canvas(
                    move |bounds, _, _| {
                        measured.set((f32::from(bounds.origin.x), f32::from(bounds.size.width)));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full();
                let bar = self.bar.clone();
                let track = div()
                    .id(element("seek"))
                    .relative()
                    .flex_1()
                    .min_w(px(SEEK_MIN_WIDTH))
                    .h(px(logic::OPEN_CONTROLS_HEIGHT))
                    .flex()
                    .items_center()
                    .child(
                        Progress::new(element("progress"))
                            .xsmall()
                            .value(logic::progress(at_ms, duration_ms) * 100.0),
                    )
                    .child(measure)
                    .when(can_play, |track| {
                        track.cursor_pointer().on_mouse_down(
                            MouseButton::Left,
                            move |event, _, cx| {
                                let (left, width) = bar.get();
                                let x = f32::from(event.position.x) - left;
                                if let Some(from_ms) = logic::seek_ms(x, width, duration_ms) {
                                    dispatch_with(
                                        from,
                                        PLAY,
                                        json!({ "id": id, "from_ms": from_ms }),
                                        cx,
                                    );
                                }
                            },
                        )
                    });
                let time = div()
                    .flex_none()
                    .whitespace_nowrap()
                    .text_size(px(tokens::TEXT_SMALL))
                    .text_color(theme.muted_foreground)
                    .font_features(FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
                    .child(logic::play_time(at_ms, duration_ms));
                // No `min_w_0`: the player never shrinks under Play, the shortest bar and the
                // time, so the buttons wrap to a line of their own instead of covering the time.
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
                .on_click(cx.listener(move |view, _, window, cx| view.start_edit(&id, window, cx)))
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
                match line {
                    ActionLine::GetModel => h_flex()
                        .h(px(logic::OPEN_CONTROLS_HEIGHT))
                        .gap_1()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(tokens::TEXT_SMALL))
                                .text_color(theme.muted_foreground)
                                .child(t!(GET_MODEL)),
                        )
                        .child(
                            Button::new(element("get-model"))
                                .xsmall()
                                .outline()
                                .label(t!(GET_MODEL_SETTINGS))
                                .on_click(|_, _, cx| host::show_settings(ID, cx)),
                        )
                        .into_any_element(),
                    ActionLine::Failed(error) => {
                        let text = action_failure_text(&toolcrab_ui::i18n::locale(), &error);
                        small(text.unwrap_or_default(), theme.muted_foreground).into_any_element()
                    }
                }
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
        for (i, pair) in taught.into_iter().enumerate() {
            let text = t!(
                "dictation.section.learned",
                heard = pair.heard.as_str(),
                written = pair.written.as_str()
            );
            let heard = pair.heard;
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
                        Button::new(element(&format!("learned-remove-{i}")))
                            .xsmall()
                            .outline()
                            .label(t!("dictation.section.learned_remove"))
                            .on_click(move |_, _, cx| {
                                let args = json!({ "heard": heard });
                                dispatch_with(from, REPLACEMENT_REMOVE, args, cx);
                            }),
                    ),
            );
        }
        let mut field = None;
        if let Some(editor) = editor {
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
                            .on_click(cx.listener(|view, _, _, cx| view.cancel_edit(cx))),
                    )
                    .child(
                        Button::new(element("edit-save"))
                            .xsmall()
                            .primary()
                            .label(t!("dictation.section.save"))
                            .disabled(locked)
                            .on_click(cx.listener(|view, _, _, cx| view.save_edit(cx))),
                    ),
            );
            if let Some(error) = &editor.error {
                controls = controls.child(small(error.clone(), theme.danger));
            }
            field = Some(
                keep_open(div().max_h(px(logic::OPEN_TEXT_MAX_HEIGHT)))
                    .child(Textarea::new(&editor.field).small())
                    .into_any_element(),
            );
        }
        if let (Some(problem), Player::Controls { .. }) = (&model.speaker, &player) {
            let text = speaker_text(&toolcrab_ui::i18n::locale(), problem);
            controls = controls.child(small(text, theme.warning));
        }
        (answer.or(field), keep_open(controls).into_any_element())
    }

    /// The line of text actions of the open row of `d` (`action_group`), measured for the next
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
            actions,
            measured,
            translate,
            &prefix,
            (Anchor::TopLeft, LIST_MAX_HEIGHT),
            on_click,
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
    /// Open while `tagging` names the row, so the view can close it.
    fn tag_popover(&self, id: &str, cx: &Context<Self>) -> AnyElement {
        let view = cx.entity().downgrade();
        let row = id.to_string();
        let opened = view.clone();
        let focus = self
            .fields
            .as_ref()
            .map(|fields| fields.new_tag.focus_handle(cx));
        Popover::new(SharedString::from(format!("dictation-tags-{id}")))
            .anchor(Anchor::TopRight)
            .trigger(icon_button(
                SharedString::from(format!("dictation-tag-{id}")),
                Lucide::Plus,
                t!("dictation.section.tags"),
            ))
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
        let field = self.fields.as_ref().map(|fields| {
            h_flex()
                .gap_1()
                .items_center()
                .child(div().flex_1().child(Input::new(&fields.new_tag).xsmall()))
                .child(
                    Button::new("dictation-tag-add")
                        .xsmall()
                        .primary()
                        .label(t!("dictation.section.add_tag"))
                        .on_click(cx.listener(|view, _, window, cx| view.add_new_tag(window, cx))),
                )
        });
        let close = h_flex().justify_end().child(
            icon_button("dictation-tag-close", Lucide::X, t!("menus.window.close"))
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
    fn manage_popover(&self, cx: &Context<Self>) -> AnyElement {
        let view = cx.entity().downgrade();
        let opened = view.clone();
        Popover::new("dictation-tags-manage")
            .anchor(Anchor::TopRight)
            .trigger(icon_button(
                "dictation-tags-manage-open",
                Lucide::Ellipsis,
                t!("dictation.section.manage_tags"),
            ))
            .on_open_change(move |_, _, cx| {
                let _ = opened.update(cx, |view, cx| view.set_manage(Manage::List, cx));
            })
            .content(move |_, _, cx| {
                view.update(cx, |view, cx| view.manage_menu(cx))
                    .unwrap_or_else(|_| div().into_any_element())
            })
            .into_any_element()
    }

    fn manage_menu(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let from = self.presentation;
        let tags = logic::system_first(&self.model.read(cx).tags);
        let divider = tags.len() > 1;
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
                        let error = self
                            .rename_error
                            .clone()
                            .map(|error| small(error, theme.danger));
                        let field = self.fields.as_ref().map(|fields| {
                            div().flex_1().child(Input::new(&fields.rename).xsmall())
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
                                            .ghost()
                                            .label(t!("dictation.section.cancel"))
                                            .on_click(cx.listener(|view, _, _, cx| {
                                                view.set_manage(Manage::List, cx)
                                            })),
                                    )
                                    .child(
                                        Button::new(element("rename-save"))
                                            .xsmall()
                                            .primary()
                                            .label(t!("dictation.section.save"))
                                            .on_click(
                                                cx.listener(|view, _, _, cx| view.save_rename(cx)),
                                            ),
                                    ),
                            )
                            .children(error)
                            .into_any_element()
                    }
                    Manage::Delete(id) if *id == tag_id => {
                        let delete_id = tag_id.clone();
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
                                            .on_click(cx.listener(|view, _, _, cx| {
                                                view.set_manage(Manage::List, cx)
                                            })),
                                    )
                                    .child(
                                        Button::new(element("delete-confirm"))
                                            .xsmall()
                                            .danger()
                                            .label(t!("dictation.section.delete"))
                                            .on_click(cx.listener(move |view, _, _, cx| {
                                                dispatch_with(
                                                    from,
                                                    TAG_DELETE,
                                                    json!({ "tag": delete_id }),
                                                    cx,
                                                );
                                                view.set_manage(Manage::List, cx);
                                            })),
                                    ),
                            )
                            .into_any_element()
                    }
                    _ => {
                        let muted = theme.muted_foreground;
                        let (rename_id, rename_name, delete_id) =
                            (tag_id.clone(), name.clone(), tag_id.clone());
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
                                .on_click(cx.listener(
                                    move |view, _, window, cx| {
                                        view.start_rename(&rename_id, &rename_name, window, cx)
                                    },
                                )),
                            )
                            .child(
                                icon_button(
                                    element("delete"),
                                    Lucide::Trash,
                                    t!("dictation.section.delete"),
                                )
                                .on_click(cx.listener(
                                    move |view, _, _, cx| {
                                        view.set_manage(Manage::Delete(delete_id.clone()), cx)
                                    },
                                )),
                            )
                            .into_any_element()
                    }
                }
            })
            .collect();
        v_flex()
            .id("dictation-tags-manage-list")
            .w(px(POPOVER_WIDTH))
            .max_h(px(LIST_MAX_HEIGHT))
            .overflow_y_chained()
            .gap_1()
            .children(rows)
            .into_any_element()
    }

    /// The built-in tag in the tags popover: its name and use, no Rename or Delete, and while
    /// finished prompts exist "Delete all prompts", asked once in place; a line under it while
    /// `divider` (user tags follow).
    fn prompt_entry(&self, count: usize, divider: bool, cx: &Context<Self>) -> AnyElement {
        let from = self.presentation;
        let theme = cx.theme();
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
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.set_manage(Manage::List, cx)
                                    })),
                            )
                            .child(
                                Button::new("dictation-prompts-delete-confirm")
                                    .xsmall()
                                    .danger()
                                    .label(t!("dictation.section.delete"))
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        dispatch_with(from, DELETE_PROMPTS, json!({}), cx);
                                        view.set_manage(Manage::List, cx);
                                    })),
                            ),
                    )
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
                            .on_click(cx.listener(|view, _, _, cx| {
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
        let model = self.model.read(cx);
        let untagged = self.listing.as_ref().map_or(0, |listing| listing.untagged);
        let chips = logic::chips(&model.tags, untagged, &self.narrow);
        let search = div()
            .h(px(tokens::SEARCH_HEIGHT))
            .flex_none()
            .child(Input::new(&fields.search).small().cleanable(true));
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
        let steps = steps(cx);
        let setup = self.setup_block(&steps, cx);
        let top = self.top(&steps, cx);
        let filters = has_rows.then(|| self.filters(cx)).flatten();
        let hint = language_hint(cx).map(|hint| language_hint_view(&hint, false, cx));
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
