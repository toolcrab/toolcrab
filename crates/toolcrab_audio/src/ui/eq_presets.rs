//! The cells for the user's presets in an equalizer row: "Save preset", whose popover asks for
//! the name of a new one, and "Edit presets", whose popover lists, renames and
//! deletes them.

use std::collections::HashMap;

use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, Context, Div, Entity, FocusHandle, Focusable, KeyBinding, Role,
    ScrollHandle, SharedString, Stateful, StyleRefinement, Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Enter, Input, InputEvent, InputState};
use gpui_component::popover::Popover;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use toolcrab_ui::scroll::ChainScroll;
use toolcrab_ui::{t, tokens, tooltip};

use super::eq_mode;
use super::logic::{EqChip, EqShown, EqTarget};
use super::{AudioModel, BALANCE_ROW_HEIGHT, MixerSection, chip_cell};
use crate::AudioHandle;
use crate::commands::reserved_names;
use crate::service::{
    AudioApp, EqChoice, MAX_NAME_CHARS, MAX_PRESETS, Preset, PresetChangeError, PresetError,
    PresetSource,
};

const POPOVER_WIDTH: f32 = 260.0;
/// The list needs room for a name beside the buttons, and must fit the narrowest panel.
const LIST_WIDTH: f32 = 300.0;
/// The component's space between a popover and its content, and between it and the window's edge.
const POPOVER_PADDING: f32 = 12.0;
const POPOVER_MARGIN: f32 = 4.0;
/// Room for the focus ring of a control in the list, which its scroll area would cut.
const RING_SPACE: f32 = 4.0;
/// The list of "Edit presets" while one of its lines is in a `LineState`.
const OPEN_LINE_CONTEXT: &str = "EqPresetLine";

/// Escape while a line of the list is open: closes the line and leaves the list.
#[derive(Clone, PartialEq, Debug, gpui::Action)]
#[action(namespace = audio, no_json)]
struct CloseLine;

pub(super) fn key_bindings() -> impl Iterator<Item = KeyBinding> {
    [KeyBinding::new(
        "escape",
        CloseLine,
        Some(OPEN_LINE_CONTEXT),
    )]
    .into_iter()
}

/// What the equalizer row on screen needs to save a preset and to list the saved ones.
pub(super) struct EqPresets {
    name: Entity<InputState>,
    /// The popover of "Save preset", while it is open.
    saving: Option<Saving>,
    /// The popover of "Edit presets", while it is open; never together with `saving`.
    editing: Option<Editing>,
    save_button: FocusHandle,
    edit_button: FocusHandle,
    /// The list in the popover of "Edit presets".
    list: FocusHandle,
    /// The button `Editing::last`.
    line_button: FocusHandle,
    /// "Cancel" of the question whether to delete a preset.
    keep_button: FocusHandle,
    /// The name form's button "Save" or "Replace".
    confirm: FocusHandle,
    /// The last press was on a popover's button that may have closed it (`takes_press`).
    answered: bool,
    _name_events: Subscription,
}

struct Saving {
    target: EqTarget,
    note: Option<Note>,
}

struct Editing {
    target: EqTarget,
    /// The preset whose line is open; one at a time.
    line: Option<(u32, LineState)>,
    /// The preset and the button on its line that the focus goes back to.
    last: Option<(u32, LineButton)>,
    /// Scrolls the lines, item by item.
    scroll: ScrollHandle,
    /// Tells which line the focus is in.
    line_focus: HashMap<u32, FocusHandle>,
    seen: Seen,
}

/// What the list last scrolled for.
#[derive(Default, PartialEq)]
struct Seen {
    focus: Option<FocusHandle>,
    open: Option<u32>,
    note: Option<Note>,
}

/// A button on a closed line of the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineButton {
    Rename,
    Delete,
}

/// What a line of the list shows in place of the preset's name and buttons.
enum LineState {
    Rename {
        note: Option<Note>,
    },
    /// Asks whether to delete the preset.
    Delete {
        note: Option<Note>,
    },
}

/// What stands under the name field until the next typing, or under the question to delete.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Note {
    Error(String),
    /// The user's preset `id` has this name already: replace it?
    Replace {
        id: u32,
        name: String,
    },
}

impl Note {
    fn text(&self) -> String {
        match self {
            Self::Error(text) => text.clone(),
            Self::Replace { name, .. } => {
                t!("audio.equalizer.presets.replace_question", name = name)
            }
        }
    }
}

impl EqPresets {
    pub(super) fn new(window: &mut Window, cx: &mut Context<MixerSection>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx));
        Self {
            _name_events: cx.subscribe_in(&name, window, MixerSection::on_preset_name),
            name,
            saving: None,
            editing: None,
            save_button: cx.focus_handle(),
            edit_button: cx.focus_handle(),
            list: cx.focus_handle(),
            line_button: cx.focus_handle(),
            keep_button: cx.focus_handle(),
            confirm: cx.focus_handle(),
            answered: false,
        }
    }

    /// Gives the focus to the open list when the control that lost it was in there; `around` is
    /// the nearest part around that control still on screen.
    pub(super) fn keep_in_list(
        &self,
        around: &FocusHandle,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> bool {
        let inside = self.editing.is_some() && self.list.contains(around, window);
        if inside {
            window.focus(&self.list, cx);
        }
        inside
    }

    /// Whether a press on the mixer, the `clicks`th in a row, is the rest of a double click on a
    /// popover's button and so means nothing to what the popover covered.
    pub(super) fn takes_press(&mut self, clicks: usize) -> bool {
        self.answered &= clicks > 1;
        self.answered
    }

    /// The preset whose line in the list is open.
    fn open_line(&self) -> Option<u32> {
        Some(self.editing.as_ref()?.line.as_ref()?.0)
    }

    /// The preset whose line is a name field.
    fn renaming(&self) -> Option<u32> {
        match self.editing.as_ref()?.line.as_ref()? {
            (id, LineState::Rename { .. }) => Some(*id),
            (_, LineState::Delete { .. }) => None,
        }
    }

    /// What stands under the name field or the question on screen.
    fn note(&self) -> Option<&Note> {
        if let Some(saving) = &self.saving {
            return saving.note.as_ref();
        }
        match &self.editing.as_ref()?.line.as_ref()?.1 {
            LineState::Rename { note } | LineState::Delete { note } => note.as_ref(),
        }
    }

    fn set_note(&mut self, new: Option<Note>) {
        if let Some(saving) = &mut self.saving {
            saving.note = new;
        } else if let Some(Editing {
            line: Some((_, LineState::Rename { note } | LineState::Delete { note })),
            ..
        }) = &mut self.editing
        {
            *note = new;
        }
    }

    /// Puts `name` into the name field, selected.
    fn fill_name(&self, name: String, window: &mut Window, cx: &mut Context<MixerSection>) {
        self.name.update(cx, |field, cx| {
            field.set_placeholder(t!("audio.equalizer.presets.name"), window, cx);
            field.set_value(name, window, cx);
            field.select_all(window, cx);
        });
    }
}

/// The user's preset whose curve `shown` plays, or for an own curve the one its edit started
/// from (`origin`).
fn source_preset(shown: &EqShown, origin: Option<u32>) -> Option<u32> {
    match shown.playing {
        EqChoice::Saved(saved) => Some(saved.id),
        EqChoice::Custom | EqChoice::Points if shown.own.is_some() => origin,
        _ => None,
    }
}

/// Why a preset was not saved, renamed, replaced or deleted, for the line under its name.
/// The service words a `Refused` in English only, so its detail goes to the log.
pub(super) fn error_text(error: &PresetChangeError) -> String {
    match error {
        PresetChangeError::Flat => t!("audio.equalizer.presets.save_flat_tooltip"),
        PresetChangeError::Refused(why) => {
            log::warn!("equalizer preset not changed: {why}");
            t!("audio.equalizer.presets.refused")
        }
        PresetChangeError::Preset(error) => match error {
            PresetError::Empty => t!("audio.equalizer.presets.empty"),
            PresetError::TooLong => t!("audio.equalizer.presets.too_long", count = MAX_NAME_CHARS),
            PresetError::Control => t!("audio.equalizer.presets.control"),
            PresetError::Taken(_) => t!("audio.equalizer.presets.taken"),
            PresetError::Reserved => t!("audio.equalizer.presets.reserved"),
            PresetError::Full => t!("audio.equalizer.presets.full", count = MAX_PRESETS),
            PresetError::Unknown => t!("audio.equalizer.presets.gone"),
        },
    }
}

/// The name field for a screen reader; an error is read with it, as the focus stays there.
fn field_name(note: Option<&Note>) -> String {
    let name = t!("audio.equalizer.presets.name");
    match note {
        Some(Note::Error(error)) => format!("{name}. {error}"),
        _ => name,
    }
}

/// The label of the popover's main button, and its name for a screen reader, which hears the
/// question with the button that answers it.
fn confirm_names(note: Option<&Note>) -> (String, String) {
    match note {
        Some(note @ Note::Replace { .. }) => {
            let label = t!("audio.equalizer.presets.replace");
            let name = format!("{label}. {}", note.text());
            (label, name)
        }
        _ => {
            let label = t!("audio.equalizer.presets.save_button");
            (label.clone(), label)
        }
    }
}

impl AudioModel {
    /// Keeps which of the user's presets the edit of `target`'s curve that comes now starts from.
    pub(super) fn note_eq_origin(&mut self, target: &EqTarget) {
        if let Some(shown) = self.equalizer_shown(target) {
            let view = self.eq_views.entry(target.clone()).or_default();
            view.origin = source_preset(&shown, view.origin);
        }
    }
}

impl MixerSection {
    /// Closes a popover when its equalizer leaves the screen, and the list with its last preset.
    pub(super) fn sync_eq_presets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.eq_target(cx);
        self.eq_presets
            .saving
            .take_if(|saving| target.as_ref() != Some(&saving.target));
        self.eq_presets
            .editing
            .take_if(|editing| target.as_ref() != Some(&editing.target));
        if self.model.read(cx).presets.list().is_empty()
            && self.eq_presets.editing.take().is_some()
            && self.eq_presets.list.contains_focused(window, cx)
        {
            window.focus(&self.eq_presets.save_button, cx);
        }
        // Agents delete presets too.
        let gone = (self.eq_presets.open_line())
            .is_some_and(|id| self.model.read(cx).presets.get(id).is_none());
        if gone && let Some(editing) = &mut self.eq_presets.editing {
            editing.line = None;
            if self.eq_presets.list.contains_focused(window, cx) {
                window.focus(&self.eq_presets.list, cx);
            }
        }
        self.show_line(window, cx);
    }

    /// Scrolls the list to a line that opened, closed or got a note, and to the one the focus
    /// moved to. A press of the mouse gives a button no focus, so none moves from under it.
    fn show_line(&mut self, window: &Window, cx: &Context<Self>) {
        let now = Seen {
            focus: window.focused(cx),
            open: self.eq_presets.open_line(),
            note: self.eq_presets.note().cloned(),
        };
        let at_last = self.eq_presets.line_button.is_focused(window);
        let Some(editing) = &mut self.eq_presets.editing else {
            return;
        };
        let list = self.model.read(cx).presets.list();
        (editing.line_focus).retain(|id, _| list.iter().any(|preset| preset.id == *id));
        for preset in list {
            (editing.line_focus.entry(preset.id)).or_insert_with(|| cx.focus_handle());
        }
        if editing.seen == now {
            return;
        }
        let changed = editing.seen.open != now.open || editing.seen.note != now.note;
        let id = if changed && now.open.is_some() {
            now.open
        } else if at_last {
            editing.last.map(|(id, _)| id)
        } else {
            let mut lines = editing.line_focus.iter();
            let line = lines.find(|(_, focus)| focus.contains_focused(window, cx));
            line.map(|(id, _)| *id)
        };
        if let Some(at) = id.and_then(|id| list.iter().position(|preset| preset.id == id)) {
            editing.scroll.scroll_to_item(at);
        }
        editing.seen = now;
    }

    fn open_edit(&mut self, target: &EqTarget, cx: &mut Context<Self>) {
        self.eq_presets.saving = None;
        self.eq_presets.editing = Some(Editing {
            target: target.clone(),
            line: None,
            last: None,
            scroll: ScrollHandle::new(),
            line_focus: HashMap::new(),
            seen: Seen::default(),
        });
        cx.notify();
    }

    fn close_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.eq_presets.editing = None;
        window.focus(&self.eq_presets.edit_button, cx);
        cx.notify();
    }

    /// Turns the line of preset `id` into a name field; another open line closes unsaved.
    fn open_rename(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let presets = &self.model.read(cx).presets;
        let Some(name) = presets.get(id).map(|preset| preset.name.clone()) else {
            return;
        };
        let Some(editing) = &mut self.eq_presets.editing else {
            return;
        };
        editing.line = Some((id, LineState::Rename { note: None }));
        editing.last = Some((id, LineButton::Rename));
        self.eq_presets.fill_name(name, window, cx);
        window.focus(&self.eq_presets.name.focus_handle(cx), cx);
        cx.notify();
    }

    /// Asks on the line of preset `id` whether to delete it; another open line closes unsaved.
    fn ask_delete(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editing) = &mut self.eq_presets.editing else {
            return;
        };
        editing.line = Some((id, LineState::Delete { note: None }));
        editing.last = Some((id, LineButton::Delete));
        window.focus(&self.eq_presets.keep_button, cx);
        cx.notify();
    }

    /// Deletes preset `id`. The focus goes to "Delete" on the line that takes its place, or on
    /// the new last line; with no line left the list closes. A refusal stays with its text.
    fn delete_preset(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.eq_presets.answered = true;
        let model = self.model.read(cx);
        let handle = model.handle.clone();
        let list = model.presets.list();
        let at = list.iter().position(|preset| preset.id == id);
        if let Err(error) = handle.delete_preset(id) {
            (self.eq_presets).set_note(Some(Note::Error(error_text(&error))));
            return cx.notify();
        }
        let left = handle.presets();
        let left = left.list();
        let next = at.and_then(|at| left.get(at)).or(left.last());
        match (next, &mut self.eq_presets.editing) {
            (Some(next), Some(editing)) => {
                editing.last = Some((next.id, LineButton::Delete));
                self.close_line(window, cx);
            }
            _ => {
                self.eq_presets.editing = None;
                window.focus(&self.eq_presets.save_button, cx);
            }
        }
        self.model.update(cx, |model, cx| model.refresh(cx));
        cx.notify();
    }

    /// Closes the open line; the focus goes to the button `Editing::last`.
    fn close_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editing) = &mut self.eq_presets.editing {
            editing.line = None;
        }
        window.focus(&self.eq_presets.line_button, cx);
        cx.notify();
    }

    /// Gives preset `id` the typed name and closes its line; a refusal stays with its text.
    fn save_rename(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.eq_presets.name.read(cx).value();
        let handle = self.model.read(cx).handle.clone();
        match handle.rename_preset(id, &typed, &reserved_names()) {
            Ok(_) => {
                self.model.update(cx, |model, cx| model.refresh(cx));
                self.close_line(window, cx);
            }
            Err(error) => {
                (self.eq_presets).set_note(Some(Note::Error(error_text(&error))));
                window.focus(&self.eq_presets.name.focus_handle(cx), cx);
                cx.notify();
            }
        }
    }

    fn open_save(&mut self, target: &EqTarget, window: &mut Window, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let Some(shown) = model.equalizer_shown(target) else {
            return;
        };
        let origin = model.eq_views.get(target).and_then(|view| view.origin);
        let name = source_preset(&shown, origin)
            .and_then(|id| model.presets.get(id))
            .map(|preset| preset.name.clone())
            .unwrap_or_default();
        self.eq_presets.editing = None;
        self.eq_presets.saving = Some(Saving {
            target: target.clone(),
            note: None,
        });
        self.eq_presets.fill_name(name, window, cx);
        cx.notify();
    }

    fn close_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.eq_presets.saving = None;
        window.focus(&self.eq_presets.save_button, cx);
        cx.notify();
    }

    fn on_preset_name(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::PressEnter { .. } => {
                self.key_guard.spend("enter");
                match self.eq_presets.renaming() {
                    Some(id) => self.save_rename(id, window, cx),
                    None => self.save_as_new(window, cx),
                }
            }
            InputEvent::Change => {
                self.eq_presets.set_note(None);
                cx.notify();
            }
            _ => {}
        }
    }

    /// "Cancel" under the name field was pressed.
    fn cancel_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.eq_presets.answered = true;
        match self.eq_presets.open_line() {
            Some(_) => self.close_line(window, cx),
            None => self.close_save(window, cx),
        }
    }

    /// "Save" or "Replace" under the name field was pressed while `drawn` stood there.
    fn press_confirm(
        &mut self,
        drawn: Option<&Note>,
        event: &gpui::ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.eq_presets.answered = true;
        let note = self.eq_presets.note();
        let asks = matches!(note, Some(Note::Replace { .. }));
        // Only a click of its own, on the question as the user saw it, answers it.
        if !asks || (note == drawn && !second_click(event)) {
            self.confirm_name(window, cx);
        }
    }

    /// Saves the open line's name or a new preset, or replaces the one the question names.
    fn confirm_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.eq_presets.renaming() {
            return self.save_rename(id, window, cx);
        }
        let asked = match self.eq_presets.saving.as_ref().map(|saving| &saving.note) {
            Some(Some(Note::Replace { id, .. })) => Some(*id),
            _ => None,
        };
        let typed = self.eq_presets.name.read(cx).value();
        // Agents change presets too: the question holds only for the preset it named.
        let presets = self.model.read(cx).handle.presets();
        match asked.filter(|id| presets.by_name(&typed).map(|preset| preset.id) == Some(*id)) {
            Some(id) => self.save_with(window, cx, |handle, source| {
                handle.replace_preset(id, source)
            }),
            None => self.save_as_new(window, cx),
        }
    }

    /// Saves under the typed name, or asks when one of the user's presets has it.
    fn save_as_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.eq_presets.name.read(cx).value();
        self.save_with(window, cx, |handle, source| {
            handle.save_preset(&typed, source, &reserved_names())
        });
    }

    /// Runs `save` for the popover's target, which plays the preset afterwards, and closes the
    /// popover; a refusal stays with its text.
    fn save_with(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        save: impl FnOnce(&AudioHandle, PresetSource) -> Result<Preset, PresetChangeError>,
    ) {
        let Some(target) = self.eq_presets.saving.as_ref().map(|s| s.target.clone()) else {
            return;
        };
        let model = self.model.read(cx);
        let app = match &target {
            EqTarget::Master => None,
            EqTarget::App(key) => match model.eq_app(key).and_then(AudioApp::key) {
                Some(id) => Some(id),
                None => return self.close_save(window, cx),
            },
        };
        let source = app
            .as_deref()
            .map_or(PresetSource::Master, PresetSource::App);
        let handle = model.handle.clone();
        let shown = model.equalizer_shown(&target);
        let note = match save(&handle, source) {
            Ok(preset) => {
                self.forget_sent_points();
                self.model.update(cx, |model, cx| {
                    if let Some(shown) = shown {
                        let chip = EqChip::Choice(preset.saved().into());
                        let view = model.eq_views.entry(target).or_default();
                        *view = eq_mode::view_after_pick(chip, &shown, *view);
                    }
                    model.refresh(cx);
                });
                return self.close_save(window, cx);
            }
            Err(PresetChangeError::Preset(PresetError::Taken(name))) => {
                match handle.presets().by_name(&name) {
                    Some(preset) => Note::Replace {
                        id: preset.id,
                        name,
                    },
                    None => Note::Error(error_text(&PresetError::Taken(name).into())),
                }
            }
            Err(error) => Note::Error(error_text(&error)),
        };
        let focus = match note {
            Note::Replace { .. } => self.eq_presets.confirm.clone(),
            Note::Error(_) => self.eq_presets.name.focus_handle(cx),
        };
        window.focus(&focus, cx);
        self.eq_presets.set_note(Some(note));
        cx.notify();
    }

    /// The cells for the user's presets between the chips of `target`'s row and "Reset"
    /// (counted in `logic::master_eq_cells`).
    pub(super) fn render_preset_cells(
        &self,
        target: &EqTarget,
        shown: &EqShown,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let mut cells = vec![self.render_save_cell(target, shown, cx)];
        if !self.model.read(cx).presets.list().is_empty() {
            cells.push(self.render_edit_cell(target, cx));
        }
        cells
    }

    fn render_edit_cell(&self, target: &EqTarget, cx: &Context<Self>) -> AnyElement {
        let editing = self.eq_presets.editing.as_ref();
        let open = editing.is_some_and(|editing| editing.target == *target);
        let button = cell_button(
            "eq-edit-presets",
            t!("audio.equalizer.presets.edit"),
            t!("audio.equalizer.presets.edit_tooltip"),
            &self.eq_presets.edit_button,
        );
        let target = target.clone();
        let popover = cell_popover(
            "eq-edit-popover",
            button,
            move |this, _, cx| this.open_edit(&target, cx),
            Self::close_edit,
            |this, window, cx| {
                this.render_edit_list(list_height_limit(window), cx)
                    .into_any_element()
            },
            cx,
        )
        .track_focus(&self.eq_presets.list)
        .w(px(LIST_WIDTH))
        .open(open);
        chip_cell().child(popover).into_any_element()
    }

    /// The popover of "Edit presets": its heading and a line per preset, in the order of the chips.
    /// The lines scroll when they do not fit in `most`.
    fn render_edit_list(&self, most: f32, cx: &Context<Self>) -> Stateful<Div> {
        let heading = t!("audio.equalizer.presets.edit_tooltip");
        let presets = self.model.read(cx).presets.list();
        let lines = div()
            .id("eq-edit-lines")
            .min_h_0()
            .flex_shrink_1()
            // The scrollbar stands in the popover's padding, not over the buttons.
            .mr(px(-POPOVER_PADDING))
            .pr(px(POPOVER_PADDING))
            .ml(px(-RING_SPACE))
            .pl(px(RING_SPACE))
            .children(
                presets
                    .iter()
                    .map(|preset| self.render_edit_line(preset, cx)),
            )
            .overflow_y_chained()
            .scrollbar();
        let lines = match &self.eq_presets.editing {
            Some(editing) => lines.track_scroll(&editing.scroll),
            None => lines,
        };
        v_flex()
            .debug_selector(|| "eq-edit-list".into())
            .id("eq-edit-list")
            .role(Role::List)
            .aria_label(heading.clone())
            .track_focus(&self.eq_presets.list)
            .max_h(px(most))
            .child(
                div()
                    .flex_none()
                    .pb(px(RING_SPACE / 2.0))
                    .text_size(px(tokens::TEXT_BODY))
                    .child(heading),
            )
            .when(self.eq_presets.open_line().is_some(), |list| {
                list.key_context(OPEN_LINE_CONTEXT).on_action(cx.listener(
                    |this, _: &CloseLine, window, cx| {
                        // Held, it would close the list next.
                        this.key_guard.spend("escape");
                        this.close_line(window, cx);
                    },
                ))
            })
            .child(lines)
    }

    /// The line of `preset` in the list. Its name gives way to the buttons after it.
    fn render_edit_line(&self, preset: &Preset, cx: &Context<Self>) -> Stateful<Div> {
        let id = preset.id;
        let editing = self.eq_presets.editing.as_ref();
        let focus = editing.and_then(|editing| editing.line_focus.get(&id));
        let frame = edit_line(preset).when_some(focus, |line, focus| line.track_focus(focus));
        match editing.and_then(|editing| editing.line.as_ref()) {
            Some((open, LineState::Rename { .. })) if *open == id => {
                return frame.child(self.render_name_form(cx));
            }
            Some((open, LineState::Delete { .. })) if *open == id => {
                return frame.child(self.render_delete_question(preset, cx));
            }
            _ => {}
        }
        let name = SharedString::from(preset.name.clone());
        let whole = name.clone();
        let rename = self
            .line_button(("eq-rename", id), (id, LineButton::Rename))
            .label(t!("audio.equalizer.presets.rename"))
            .accessibility_label(rename_name(preset))
            .on_click(cx.listener(move |this, event, window, cx| {
                // The second half of a double click on "Save" of the line above lands here.
                if !second_click(event) {
                    this.open_rename(id, window, cx)
                }
            }));
        let delete = self
            .line_button(("eq-delete", id), (id, LineButton::Delete))
            .label(t!("audio.equalizer.presets.delete"))
            .accessibility_label(delete_name(preset))
            .on_click(cx.listener(move |this, event, window, cx| {
                if !second_click(event) {
                    this.ask_delete(id, window, cx)
                }
            }));
        frame.child(
            h_flex()
                .h(px(BALANCE_ROW_HEIGHT))
                .gap_1()
                .child(
                    div()
                        .id(("eq-edit-name", id))
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(tokens::TEXT_BODY))
                        .tooltip(move |window, cx| {
                            Tooltip::new(tooltip::text(&whole)).build(window, cx)
                        })
                        .child(name),
                )
                .child(rename)
                .child(delete),
        )
    }

    /// The frame of `button` on a closed line.
    fn line_button(&self, id: (&'static str, u32), button: (u32, LineButton)) -> Button {
        let last = self.eq_presets.editing.as_ref().and_then(|e| e.last);
        Button::new(id)
            .debug_selector(move || format!("{}-{}", id.0, id.1))
            .small()
            .ghost()
            .border_1()
            .flex_none()
            .when(last == Some(button), |this| {
                this.track_focus(&self.eq_presets.line_button)
            })
    }

    /// The question whether to delete `preset`, with why it was refused, "Cancel" and "Delete".
    fn render_delete_question(&self, preset: &Preset, cx: &Context<Self>) -> Div {
        let id = preset.id;
        let question = t!(
            "audio.equalizer.presets.delete_question",
            name = preset.name
        );
        let question = SharedString::from(question);
        v_flex()
            .gap_2()
            .child(
                div()
                    .debug_selector(|| "eq-delete-question".into())
                    .id("eq-delete-question")
                    .role(Role::Alert)
                    .aria_label(question.clone())
                    .text_size(px(tokens::TEXT_BODY))
                    .child(question),
            )
            .children(self.eq_presets.note().map(|note| render_note(note, cx)))
            .child(
                h_flex()
                    .gap_1()
                    .justify_end()
                    .child(
                        Button::new("eq-delete-cancel")
                            .debug_selector(|| "eq-delete-cancel".into())
                            .small()
                            .ghost()
                            .track_focus(&self.eq_presets.keep_button)
                            .label(t!("audio.equalizer.presets.cancel"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.eq_presets.answered = true;
                                this.close_line(window, cx)
                            })),
                    )
                    .child(
                        Button::new("eq-delete-confirm")
                            .debug_selector(|| "eq-delete-confirm".into())
                            .small()
                            .danger()
                            .label(t!("audio.equalizer.presets.delete"))
                            .accessibility_label(delete_name(preset))
                            .on_click(cx.listener(move |this, event, window, cx| {
                                // The second half of a double click answers no question.
                                if !second_click(event) {
                                    this.delete_preset(id, window, cx)
                                }
                            })),
                    ),
            )
    }

    fn render_save_cell(
        &self,
        target: &EqTarget,
        shown: &EqShown,
        cx: &Context<Self>,
    ) -> AnyElement {
        let open = self
            .eq_presets
            .saving
            .as_ref()
            .is_some_and(|saving| saving.target == *target);
        let nothing_to_save = !shown.on();
        let button = cell_button(
            "eq-save-preset",
            t!("audio.equalizer.presets.save"),
            if nothing_to_save {
                t!("audio.equalizer.presets.save_flat_tooltip")
            } else {
                t!("audio.equalizer.presets.save_tooltip")
            },
            &self.eq_presets.save_button,
        );
        // A popover opens for a disabled trigger too.
        if nothing_to_save && !open {
            return chip_cell().child(button.disabled(true)).into_any_element();
        }
        let target = target.clone();
        let popover = cell_popover(
            "eq-save-popover",
            button,
            move |this, window, cx| this.open_save(&target, window, cx),
            Self::close_save,
            |this, _, cx| this.render_save_form(cx),
            cx,
        )
        .track_focus(&self.eq_presets.name.focus_handle(cx))
        .w(px(POPOVER_WIDTH))
        .open(open);
        chip_cell().child(popover).into_any_element()
    }

    fn render_save_form(&self, cx: &Context<Self>) -> AnyElement {
        v_flex()
            .debug_selector(|| "eq-save-form".into())
            .gap_2()
            .child(
                div()
                    .text_size(px(tokens::TEXT_BODY))
                    .child(t!("audio.equalizer.presets.save_tooltip")),
            )
            .child(self.render_name_form(cx))
            .into_any_element()
    }

    /// The name field with its note, "Cancel" and "Save": for a new preset or an open line.
    fn render_name_form(&self, cx: &Context<Self>) -> Div {
        let note = self.eq_presets.note();
        let line = note.map(|note| render_note(note, cx));
        let drawn = note.cloned();
        let (label, name) = confirm_names(note);
        v_flex()
            .gap_2()
            .child(
                div()
                    .debug_selector(|| "eq-save-name".into())
                    // Passed on, the key would reach the field as text and take what is selected.
                    .on_action(|_: &Enter, _, _| {})
                    .child(
                        Input::new(&self.eq_presets.name)
                            .small()
                            .aria_label(field_name(note)),
                    ),
            )
            .children(line)
            .child(
                h_flex()
                    .gap_1()
                    .justify_end()
                    .child(
                        Button::new("eq-save-cancel")
                            .debug_selector(|| "eq-save-cancel".into())
                            .small()
                            .ghost()
                            .label(t!("audio.equalizer.presets.cancel"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.cancel_name(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("eq-save-confirm")
                            .debug_selector(|| "eq-save-confirm".into())
                            .small()
                            .primary()
                            .track_focus(&self.eq_presets.confirm)
                            .label(label)
                            .accessibility_label(name)
                            .on_click(cx.listener(
                                move |this, event: &gpui::ClickEvent, window, cx| {
                                    this.press_confirm(drawn.as_ref(), event, window, cx)
                                },
                            )),
                    ),
            )
    }
}

/// The button that fills a cell for the user's presets.
fn cell_button(id: &'static str, label: String, tip: String, focus: &FocusHandle) -> Button {
    Button::new(id)
        .debug_selector(|| id.into())
        .label(label)
        .ghost()
        .xsmall()
        .w_full()
        .border_1()
        .track_focus(focus)
        .tooltip(tooltip::text(tip))
}

/// The popover of a cell, under its `button`; `open` and `close` run when the user asks for it.
fn cell_popover(
    id: &'static str,
    button: Button,
    open: impl Fn(&mut MixerSection, &mut Window, &mut Context<MixerSection>) + 'static,
    close: impl Fn(&mut MixerSection, &mut Window, &mut Context<MixerSection>) + 'static,
    content: impl Fn(&mut MixerSection, &mut Window, &mut Context<MixerSection>) -> AnyElement + 'static,
    cx: &Context<MixerSection>,
) -> Popover {
    let (changed, shown) = (cx.entity().downgrade(), cx.entity().downgrade());
    Popover::new(id)
        .anchor(Anchor::TopLeft)
        .trigger(button)
        .trigger_style(StyleRefinement::default().w_full())
        .on_open_change(move |opens, window, cx| {
            let _ = changed.update(cx, |this, cx| {
                if *opens {
                    open(this, window, cx);
                } else {
                    // Held, it would close what is around the mixer next.
                    this.key_guard.spend("escape");
                    close(this, window, cx);
                }
            });
        })
        .content(move |_, window, cx| {
            shown
                .update(cx, |this, cx| content(this, window, cx))
                .unwrap_or_else(|_| div().into_any_element())
        })
}

/// The most height the list of "Edit presets" takes: its popover fits in `window`.
fn list_height_limit(window: &Window) -> f32 {
    let frame = window.client_inset().unwrap_or_default();
    let room = f32::from(window.viewport_size().height - frame * 2.0);
    room - 2.0 * (POPOVER_PADDING + POPOVER_MARGIN)
}

/// The frame of the line of `preset` in the list of "Edit presets", open or not.
fn edit_line(preset: &Preset) -> Stateful<Div> {
    let id = preset.id;
    div()
        .debug_selector(move || format!("eq-edit-line-{id}"))
        .id(("eq-edit-line", id))
        .py(px(RING_SPACE / 2.0))
        .role(Role::ListItem)
        .aria_label(preset.name.clone())
}

fn render_note(note: &Note, cx: &gpui::App) -> Stateful<Div> {
    let theme = cx.theme();
    let text = SharedString::from(note.text());
    let color = match note {
        Note::Error(_) => theme.danger,
        Note::Replace { .. } => theme.foreground,
    };
    div()
        .debug_selector(|| "eq-save-note".into())
        .id("eq-save-note")
        .role(Role::Alert)
        .aria_label(text.clone())
        .text_size(px(tokens::TEXT_BODY))
        .text_color(color)
        .child(text)
}

/// The later part of a double click: the first one may have put another button here.
fn second_click(event: &gpui::ClickEvent) -> bool {
    event.click_count() > 1
}

/// "Rename" on the line of `preset` for a screen reader.
fn rename_name(preset: &Preset) -> String {
    t!("audio.equalizer.presets.rename_of", name = preset.name)
}

/// "Delete" of `preset`, on its line and under the question, for a screen reader.
fn delete_name(preset: &Preset) -> String {
    t!("audio.equalizer.presets.delete_of", name = preset.name)
}

#[cfg(test)]
pub(super) mod tests {
    use toolcrab_ui::i18n::{LANGUAGES, text_in};

    use super::*;
    use crate::service::{EqSetting, SavedCurve, SavedEq};
    use crate::ui::graph_view::tests::width;
    use crate::ui::logic::EQ_CHIP_MIN_WIDTH;
    use crate::ui::tests::node_of;

    impl EqPresets {
        pub(in crate::ui) fn typed(&self, cx: &gpui::App) -> String {
            self.name.read(cx).value().to_string()
        }

        pub(in crate::ui) fn set_typed(&self, name: &str, window: &mut Window, cx: &mut gpui::App) {
            let name = name.to_string();
            self.name
                .update(cx, |field, cx| field.set_value(name, window, cx));
        }

        pub(in crate::ui) fn open(&self) -> bool {
            self.saving.is_some()
        }

        pub(in crate::ui) fn note_text(&self) -> Option<String> {
            self.note().map(Note::text)
        }
    }

    pub(in crate::ui) fn at_edit_button(section: &MixerSection, window: &Window) -> bool {
        section.eq_presets.edit_button.is_focused(window)
    }

    /// The focus is on the list itself, on none of its controls.
    pub(in crate::ui) fn at_list(section: &MixerSection, window: &Window) -> bool {
        section.eq_presets.list.is_focused(window)
    }

    /// The preset on whose "Rename" the focus is, of the lines that were open.
    pub(in crate::ui) fn at_rename(section: &MixerSection, window: &Window) -> Option<u32> {
        at_line_button(section, LineButton::Rename, window)
    }

    /// The same for "Delete".
    pub(in crate::ui) fn at_delete(section: &MixerSection, window: &Window) -> Option<u32> {
        at_line_button(section, LineButton::Delete, window)
    }

    fn at_line_button(section: &MixerSection, button: LineButton, window: &Window) -> Option<u32> {
        let presets = &section.eq_presets;
        let focused = presets.line_button.is_focused(window);
        let (id, last) = presets.editing.as_ref()?.last?;
        (focused && last == button).then_some(id)
    }

    /// The focus is on "Cancel" of the question whether to delete.
    pub(in crate::ui) fn at_keep(section: &MixerSection, window: &Window) -> bool {
        section.eq_presets.keep_button.is_focused(window)
    }

    pub(in crate::ui) fn at_save_button(section: &MixerSection, window: &Window) -> bool {
        section.eq_presets.save_button.is_focused(window)
    }

    #[test]
    fn every_refusal_has_its_own_words() {
        let preset = |error| error_text(&PresetChangeError::Preset(error));
        assert_eq!(preset(PresetError::Empty), "Type a name.");
        assert_eq!(preset(PresetError::TooLong), "Use at most 24 characters.");
        assert_eq!(
            preset(PresetError::Control),
            "The name has a hidden character. Type it again."
        );
        assert_eq!(
            preset(PresetError::Taken("Night".into())),
            "You already have a preset with this name."
        );
        assert_eq!(
            preset(PresetError::Reserved),
            "Toolcrab already uses this name. Choose another."
        );
        assert_eq!(
            preset(PresetError::Full),
            "You have 12 presets. That is the limit. Delete one to save another."
        );
        assert_eq!(
            preset(PresetError::Unknown),
            "This preset does not exist any more."
        );
        assert_eq!(
            error_text(&PresetChangeError::Flat),
            "Change the curve first"
        );
        let refused = PresetChangeError::Refused("the master is off".into());
        assert_eq!(error_text(&refused), t!("audio.equalizer.presets.refused"));
    }

    #[test]
    fn a_screen_reader_hears_the_error_with_the_field_and_the_question_with_replace() {
        let error = Note::Error("Type a name.".into());
        let ask = Note::Replace {
            id: 1,
            name: "Night".into(),
        };
        assert_eq!(field_name(None), "Preset name");
        assert_eq!(field_name(Some(&error)), "Preset name. Type a name.");
        assert_eq!(field_name(Some(&ask)), "Preset name");
        let save = ("Save".to_string(), "Save".to_string());
        assert_eq!(confirm_names(None), save);
        assert_eq!(confirm_names(Some(&error)), save);
        let (label, name) = confirm_names(Some(&ask));
        assert_eq!(label, "Replace");
        assert_eq!(
            name,
            "Replace. “Night” already exists. Replace it? It changes in every app that uses it."
        );
    }

    #[test]
    fn a_curve_comes_from_the_preset_that_plays_or_that_its_edit_started_from() {
        let saved = EqChoice::Saved(SavedEq {
            id: 3,
            curve: SavedCurve::Bands([1; 10]),
        });
        let master = |choice| EqShown::of_master(EqSetting::default().with_choice(choice));
        let follows = |choice| EqShown {
            own: None,
            follow_offered: true,
            ..master(choice)
        };
        for (shown, origin, from) in [
            (master(saved), None, Some(3)),
            (master(saved), Some(5), Some(3)),
            (follows(saved), Some(5), Some(3)),
            (master(EqChoice::Custom), Some(5), Some(5)),
            (master(EqChoice::Points), Some(5), Some(5)),
            (master(EqChoice::Custom), None, None),
            (follows(EqChoice::Custom), Some(5), None),
            (master(EqChoice::default()), Some(5), None),
        ] {
            assert_eq!(source_preset(&shown, origin), from, "{shown:?}, {origin:?}");
        }
    }

    #[test]
    fn a_line_of_the_list_is_an_item_named_by_the_whole_name() {
        let name = "Evening headphones quiet";
        let mut presets = crate::service::Presets::default();
        let curve = SavedCurve::Bands([1; 10]);
        presets.save(name, curve, &[]).unwrap();
        let node = node_of(&edit_line(&presets.list()[0]));
        assert_eq!(node.role(), Role::ListItem);
        assert_eq!(node.label(), Some(name));
        let rename = rename_name(&presets.list()[0]);
        assert_eq!(rename, "Rename Evening headphones quiet");
        let delete = delete_name(&presets.list()[0]);
        assert_eq!(delete, "Delete Evening headphones quiet");
    }

    #[test]
    fn the_buttons_of_a_line_leave_room_for_a_name_in_every_language() {
        // Each button has 8 points of padding and a border on both sides, and a gap before it.
        let around = 2.0 * (8.0 + 1.0) + 4.0;
        let inner = LIST_WIDTH - 2.0 * 12.0;
        for language in LANGUAGES {
            let label = |key| {
                let key = format!("audio.equalizer.presets.{key}");
                width(&text_in(language.code, &key, &[]), 14.0) + around
            };
            let left = inner - label("rename") - label("delete");
            let name = width("Night", 14.0);
            assert!(left >= name, "{}: {left}", language.code);
        }
    }

    #[test]
    fn the_labels_of_the_cells_fit_the_narrowest_one_in_every_language() {
        // The button's padding and border on both sides; its text is 12 points.
        let room = EQ_CHIP_MIN_WIDTH - 2.0 * (4.0 + 1.0);
        for language in LANGUAGES {
            for key in ["save", "edit"] {
                let key = format!("audio.equalizer.presets.{key}");
                let label = text_in(language.code, &key, &[]);
                let wide = width(&label, 12.0);
                assert!(wide <= room, "{}: {wide} of {room}: {label}", language.code);
            }
        }
    }
}
