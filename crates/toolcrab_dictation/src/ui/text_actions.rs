//! The text action rows of the settings page: "Run after stopping", one switch per action the
//! chosen text model is offered, which writes `[dictation] auto_actions`; and the list of the
//! actions, each with "Edit", which opens its form under its line (a name for the user's own, the
//! instruction for every one), then "Add action" with the same form empty. The panel's button of
//! the automatic actions ([`auto_menu`], [`auto_label`]) writes the same setting. The pure
//! decisions come first, the drawing after.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement, Styled, Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_component::setting::RenderOptions;
use gpui_component::switch::Switch;
use gpui_component::{ActiveTheme, Disableable, Selectable, Sizable, h_flex, v_flex};
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_core::notice::Label;
use toolcrab_ui::attention::Tone;
use toolcrab_ui::failure_line::failure_line;
use toolcrab_ui::i18n::text_in;
use toolcrab_ui::scroll::ChainScroll as _;
use toolcrab_ui::{host, key, t};

use super::contract::{DictationUi, dictation_settings};
use super::panel_actions::{Named, label};
use super::sending::{Change, send_and_wait};
use crate::commands::{ACTION_ADD, ACTION_REMOVE, ACTION_RESET, ACTION_UPDATE, action_refusal};
use crate::service::actions::{self, AS_PROMPT, CLEAN_UP, MAX_OWN, SUMMARIZE, TRANSLATE};
use crate::service::{Action, ActionError, RewriterState};
use toolcrab_ui::clicks::OnFirstClick;

/// In the order the service lists them.
const BUILTIN_IDS: [&str; 4] = [CLEAN_UP, AS_PROMPT, SUMMARIZE, TRANSLATE];
/// Up to this many lines show without the scrolling box.
const UNBOXED: usize = 8;
/// Room for several lines and one open form.
const LIST_MAX_HEIGHT: f32 = 320.0;
/// The instruction field grows from this many lines up to `INSTRUCTION_ROWS.1`.
const INSTRUCTION_ROWS: (usize, usize) = (3, 8);
/// The [`failure_line`] under the list, of a refused change whose action is gone.
const LIST_REFUSED: &str = "dictation-text-action-refused";
/// The [`failure_line`] of a refused Save, Delete or Reset, at the end of the open form.
const FORM_REFUSED: &str = "dictation-text-action-form-refused";

/// The label of built-in action `id` in `locale`.
pub(super) fn builtin_label(locale: &str, id: &str) -> String {
    let named = Named {
        id: id.into(),
        name: id.into(),
        builtin: true,
    };
    match label(&named) {
        Label::Key { key, .. } => text_in(locale, key, &[]),
        Label::Plain(name) => name,
    }
}

/// The name `action` is shown by in `locale`: a built-in one's label, the user's own name.
pub fn shown_name(locale: &str, action: &Action) -> String {
    match action.builtin {
        true => builtin_label(locale, &action.id),
        false => action.name.clone(),
    }
}

/// The switches of "Run after stopping": each of `offered` in its order, on while `chosen`
/// (the setting) holds its id.
pub fn auto_switches<'a>(offered: &'a [Action], chosen: &[String]) -> Vec<(&'a Action, bool)> {
    offered
        .iter()
        .map(|action| (action, chosen.contains(&action.id)))
        .collect()
}

/// The panel's menu of the automatic actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoMenu<'a> {
    /// The text model is ready yet offers no action: nothing to switch, no button.
    Hidden,
    /// Without the text model: one item that leads to its download.
    GetModel,
    /// A check item per action ([`auto_switches`]).
    Switches(Vec<(&'a Action, bool)>),
}

/// The menu for `rewriter`, the actions `offered` and the setting `chosen`.
pub fn auto_menu<'a>(
    rewriter: RewriterState,
    offered: &'a [Action],
    chosen: &[String],
) -> AutoMenu<'a> {
    match rewriter {
        RewriterState::Absent => AutoMenu::GetModel,
        RewriterState::Ready if offered.is_empty() => AutoMenu::Hidden,
        RewriterState::Ready => AutoMenu::Switches(auto_switches(offered, chosen)),
    }
}

/// What the panel's button of the automatic actions says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoLabel<'a> {
    /// Nothing runs after Stop.
    Off,
    /// `first` runs first, `more` others after it.
    On { first: &'a Action, more: usize },
}

/// The label for `menu`: by the switched-on actions in the order shown, the order they run in;
/// an id the setting holds that no offered action has runs nothing, so it counts for nothing.
pub fn auto_label<'a>(menu: &AutoMenu<'a>) -> AutoLabel<'a> {
    let AutoMenu::Switches(switches) = menu else {
        return AutoLabel::Off;
    };
    let mut on = switches
        .iter()
        .filter(|(_, on)| *on)
        .map(|(action, _)| *action);
    match on.next() {
        Some(first) => AutoLabel::On {
            first,
            more: on.count(),
        },
        None => AutoLabel::Off,
    }
}

/// The words of `label` in `locale`: "Auto action", "Clean up", "Clean up +2".
pub fn auto_text(locale: &str, label: AutoLabel) -> String {
    match label {
        AutoLabel::Off => text_in(locale, key!("dictation.panel.auto_none"), &[]),
        AutoLabel::On { first, more: 0 } => shown_name(locale, first),
        AutoLabel::On { first, more } => text_in(
            locale,
            key!("dictation.panel.auto_more"),
            &[("action", &shown_name(locale, first)), ("count", &more)],
        ),
    }
}

/// The list to store when the switch of `id` turns `on`: the switched-on ids in the order
/// shown, so they run in it. A built-in id `offered` lacks (one the chosen text model is not
/// offered) keeps its place while `chosen` holds it; an id of no action is dropped.
pub fn auto_actions_after(
    offered: &[Action],
    chosen: &[String],
    id: &str,
    on: bool,
) -> Vec<String> {
    let own = offered.iter().filter(|a| !a.builtin).map(|a| a.id.as_str());
    BUILTIN_IDS
        .into_iter()
        .chain(own)
        .filter(|candidate| match *candidate == id {
            true => on,
            false => chosen.iter().any(|c| c == candidate),
        })
        .map(String::from)
        .collect()
}

/// What the form shows besides the instruction field, Save and Cancel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormShape {
    pub name: bool,
    pub delete: bool,
    pub reset: bool,
}

/// The form of `action`, `None` for a new one: a built-in one has no name field, no Delete,
/// and Reset once its instruction was changed; the user's own one a name and Delete.
pub fn form_shape(action: Option<&Action>) -> FormShape {
    match action {
        None => FormShape {
            name: true,
            delete: false,
            reset: false,
        },
        Some(a) if a.builtin => FormShape {
            name: false,
            delete: false,
            reset: a.edited,
        },
        Some(_) => FormShape {
            name: true,
            delete: true,
            reset: false,
        },
    }
}

/// What Save sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Save {
    Add {
        name: String,
        instruction: String,
    },
    /// Only what changed.
    Update {
        action: String,
        name: Option<String>,
        instruction: Option<String>,
    },
    /// Nothing changed: the form just closes.
    Unchanged,
}

/// Whether the user can add another action of their own to `offered`.
pub fn can_add(offered: &[Action]) -> bool {
    offered.iter().filter(|a| !a.builtin).count() < MAX_OWN
}

/// The spelling of the action other than `except` that has `name` (cleaned) ignoring case: a
/// built-in one by its English name or its label in `locale`, which is then the spelling.
fn taken(locale: &str, offered: &[Action], name: &str, except: Option<&str>) -> Option<String> {
    let key = name.to_lowercase();
    let same = |other: &str| {
        other
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
            == key
    };
    let builtin = BUILTIN_IDS.into_iter().find_map(|id| {
        let local = builtin_label(locale, id);
        let english = offered.iter().find(|a| a.id == id).map(|a| a.name.clone());
        [Some(local.clone()), english, Some(builtin_label("en", id))]
            .into_iter()
            .flatten()
            .any(|other| same(&other))
            .then_some(local)
    });
    builtin.or_else(|| {
        offered
            .iter()
            .filter(|a| !a.builtin && Some(a.id.as_str()) != except)
            .find(|a| same(&a.name))
            .map(|a| a.name.clone())
    })
}

/// What Save of the form of `editing` (`None`: a new action) with `name` and `instruction` typed
/// sends, or the sentence in `locale` why it is refused. A built-in action keeps its name.
pub fn to_save(
    locale: &str,
    offered: &[Action],
    editing: Option<&Action>,
    name: &str,
    instruction: &str,
) -> Result<Save, String> {
    let refuse = |error: ActionError| action_refusal(locale, &error);
    if let Some(action) = editing.filter(|a| a.builtin) {
        let instruction = actions::clean_instruction(instruction).map_err(refuse)?;
        return Ok(match instruction == action.instruction {
            true => Save::Unchanged,
            false => Save::Update {
                action: action.id.clone(),
                name: None,
                instruction: Some(instruction),
            },
        });
    }
    let name = actions::clean_name(name).map_err(refuse)?;
    if let Some(other) = taken(locale, offered, &name, editing.map(|a| a.id.as_str())) {
        return Err(refuse(ActionError::NameTaken(other)));
    }
    let instruction = actions::clean_instruction(instruction).map_err(refuse)?;
    let Some(action) = editing else {
        if !can_add(offered) {
            return Err(refuse(ActionError::TooMany));
        }
        return Ok(Save::Add { name, instruction });
    };
    let name = (name != action.name).then_some(name);
    let instruction = (instruction != action.instruction).then_some(instruction);
    Ok(match (name, instruction) {
        (None, None) => Save::Unchanged,
        (name, instruction) => Save::Update {
            action: action.id.clone(),
            name,
            instruction,
        },
    })
}

/// The command `save` dispatches; none for [`Save::Unchanged`].
fn save_command(save: Save) -> Option<Command> {
    match save {
        Save::Add { name, instruction } => Some(Command::new(
            ACTION_ADD,
            json!({ "name": name, "instruction": instruction }),
        )),
        Save::Update {
            action,
            name,
            instruction,
        } => {
            let mut args = json!({ "action": action });
            if let Some(name) = name {
                args["name"] = json!(name);
            }
            if let Some(instruction) = instruction {
                args["instruction"] = json!(instruction);
            }
            Some(Command::new(ACTION_UPDATE, args))
        }
        Save::Unchanged => None,
    }
}

/// The actions as the service offers them now.
pub(super) fn offered(cx: &App) -> Vec<Action> {
    cx.try_global::<DictationUi>()
        .map(|ui| ui.0.read(cx).actions.to_vec())
        .unwrap_or_default()
}

/// The control of "Run after stopping"; it follows the service's list and the setting.
///
/// Decision record: `docs/adr/0040-launcher-double-click.md`.
pub fn render_auto(_: &RenderOptions, _: &mut Window, cx: &mut App) -> AnyElement {
    let locale = toolcrab_ui::i18n::locale();
    let list = offered(cx);
    let chosen = dictation_settings(cx).auto_actions;
    let lines: Vec<AnyElement> = auto_switches(&list, &chosen)
        .into_iter()
        .enumerate()
        .map(|(i, (action, on))| {
            let id = action.id.clone();
            line(shown_name(&locale, action))
                .child(
                    Switch::new(("dictation-auto-action", i))
                        .small()
                        .checked(on)
                        .on_first_click(move |on, _, cx| switch_auto(&id, *on, cx))
                        .debug_selector(move || format!("dictation-auto-action-{i}")),
                )
                .into_any_element()
        })
        .collect();
    v_flex()
        .w_full()
        .gap_1()
        .children(boxed(lines, "dictation-auto-action-list", cx))
        .into_any_element()
}

/// Turns the automatic run of action `id` on or off.
pub(super) fn switch_auto(id: &str, on: bool, cx: &mut App) {
    let chosen = dictation_settings(cx).auto_actions;
    let list = auto_actions_after(&offered(cx), &chosen, id, on);
    host::store("dictation.auto_actions", json!(list), cx);
}

/// One line of a list: `name` taking the room, the controls added after it at the edge.
fn line(name: String) -> gpui::Div {
    h_flex()
        .w_full()
        .min_h_6()
        .gap_2()
        .items_center()
        .child(div().flex_1().min_w_0().truncate().text_sm().child(name))
}

/// The lines as they are, or in one box that scrolls past [`LIST_MAX_HEIGHT`] when there are more
/// than [`UNBOXED`].
fn boxed(lines: Vec<AnyElement>, id: &'static str, cx: &App) -> Vec<AnyElement> {
    if lines.len() <= UNBOXED {
        return lines;
    }
    let theme = cx.theme();
    vec![
        div()
            .w_full()
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius)
            .child(
                v_flex()
                    .w_full()
                    .max_h(px(LIST_MAX_HEIGHT))
                    .gap_1()
                    .px_2()
                    .py_1()
                    .children(lines)
                    .id(id)
                    .overflow_y_chained()
                    .scrollbar(),
            )
            .into_any_element(),
    ]
}

/// The form that is open.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Open {
    New,
    Action(String),
}

/// The fields of the form, made on the first draw: an input needs the window.
struct Form {
    open: Option<Open>,
    name: Entity<InputState>,
    instruction: Entity<TextareaState>,
    /// The placeholders as last set, set again when the language changes.
    placeholders: [String; 2],
    /// Why the last Save, Delete or Reset was refused; without an open form, of one whose action
    /// is gone.
    error: Option<String>,
    /// The change under way of the open form; until it ends the form is read-only and another one
    /// is ignored.
    sending: Change,
    _events: Vec<Subscription>,
}

fn placeholders() -> [String; 2] {
    [
        t!("settings.dictation.action_name"),
        t!("settings.dictation.action_instruction"),
    ]
}

impl Form {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholders = placeholders();
        let [name_text, instruction_text] = placeholders.clone();
        let name = cx.new(|cx| InputState::new(window, cx).placeholder(name_text));
        let (min, max) = INSTRUCTION_ROWS;
        let instruction = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(min, max)
                .placeholder(instruction_text)
        });
        let mut events = vec![
            cx.subscribe_in(
                &name,
                window,
                |form, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => form.save(window, cx),
                    InputEvent::Change => form.clear_error(cx),
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &instruction,
                window,
                |form, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter {
                        secondary: true, ..
                    } => form.save(window, cx),
                    InputEvent::Change => form.clear_error(cx),
                    _ => {}
                },
            ),
        ];
        if let Some(ui) = cx.try_global::<DictationUi>() {
            let model = ui.0.clone();
            events.push(cx.observe(&model, |_, _, cx| cx.notify()));
        }
        Self {
            open: None,
            name,
            instruction,
            placeholders,
            error: None,
            sending: Change::default(),
            _events: events,
        }
    }

    fn clear_error(&mut self, cx: &mut Context<Self>) {
        if self.error.take().is_some() {
            cx.notify();
        }
    }

    fn follow_language(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = placeholders();
        if self.placeholders == now {
            return;
        }
        self.placeholders = now.clone();
        let [name, instruction] = now;
        self.name
            .update(cx, |input, cx| input.set_placeholder(name, window, cx));
        self.instruction.update(cx, |input, cx| {
            input.set_placeholder(instruction, window, cx)
        });
    }

    /// The action whose form is open; `None` for a new one or none open.
    fn editing(&self, list: &[Action]) -> Option<Action> {
        match &self.open {
            Some(Open::Action(id)) => list.iter().find(|a| &a.id == id).cloned(),
            _ => None,
        }
    }

    /// Opens `open` filled with what its action has (empty for a new one), or closes the form.
    /// Does nothing while a change of the open form is under way: its refusal shows there, with
    /// what was typed.
    ///
    /// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
    fn show(&mut self, open: Option<Open>, window: &mut Window, cx: &mut Context<Self>) {
        if self.sending.under_way() {
            return;
        }
        let list = offered(cx);
        self.open = open;
        let action = self.editing(&list);
        let (name, instruction) = action.as_ref().map_or((String::new(), String::new()), |a| {
            (a.name.clone(), a.instruction.clone())
        });
        self.name
            .update(cx, |input, cx| input.set_value(name, window, cx));
        self.instruction
            .update(cx, |input, cx| input.set_value(instruction, window, cx));
        if self.open.is_some() {
            match form_shape(action.as_ref()).name {
                true => self.name.update(cx, |input, cx| input.focus(window, cx)),
                false => self
                    .instruction
                    .update(cx, |input, cx| input.focus(window, cx)),
            }
        }
        self.error = None;
        cx.notify();
    }

    /// Opens `open`, or closes it when it is open already.
    fn toggle(&mut self, open: Open, window: &mut Window, cx: &mut Context<Self>) {
        let next = (self.open.as_ref() != Some(&open)).then_some(open);
        self.show(next, window, cx);
    }

    /// Sends the form and closes it; a refused one stays with its reason.
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.is_none() || self.sending.under_way() {
            return;
        }
        let list = offered(cx);
        let editing = self.editing(&list);
        let name = self.name.read(cx).value().to_string();
        let instruction = self.instruction.read(cx).value().to_string();
        let locale = toolcrab_ui::i18n::locale();
        match to_save(&locale, &list, editing.as_ref(), &name, &instruction) {
            Ok(save) => match save_command(save) {
                Some(command) => self.send(command, window, cx),
                None => self.show(None, window, cx),
            },
            Err(reason) => self.error = Some(reason),
        }
        cx.notify();
    }

    /// Sends `command` with the open action.
    fn act(&mut self, command: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Open::Action(id)) = self.open.clone() else {
            return;
        };
        self.send(Command::new(command, json!({ "action": id })), window, cx);
    }

    /// Whether the action whose form is open is no longer in `list`.
    fn gone(&self, list: &[Action]) -> bool {
        matches!(&self.open, Some(Open::Action(id)) if !list.iter().any(|a| &a.id == id))
    }

    /// Sends `command` and closes the form; a refused one stays with its reason, unless its action
    /// is gone: the reason alone stays then.
    fn send(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        send_and_wait(
            self,
            |form| Some((&mut form.sending, &mut form.error)),
            command,
            window,
            cx,
            |form, outcome, window, cx| match outcome {
                Ok(()) => form.show(None, window, cx),
                Err(reason) => {
                    if form.gone(&offered(cx)) {
                        form.show(None, window, cx);
                    }
                    form.error = Some(reason);
                }
            },
        );
    }
}

/// The control of the actions list; it follows the service's list.
pub fn render_list(_: &RenderOptions, window: &mut Window, cx: &mut App) -> AnyElement {
    let form = window.use_keyed_state("dictation-text-actions", cx, Form::new);
    form.update(cx, |form, cx| form.follow_language(window, cx));
    if form.read(cx).gone(&offered(cx)) {
        form.update(cx, |form, cx| form.show(None, window, cx));
    }
    list_view(&form, cx)
}

fn list_view(form: &Entity<Form>, cx: &App) -> AnyElement {
    let list = offered(cx);
    let locale = toolcrab_ui::i18n::locale();
    let open = form.read(cx).open.clone();
    let busy = form.read(cx).sending.under_way();
    let lines: Vec<AnyElement> = list
        .iter()
        .enumerate()
        .map(|(i, action)| {
            let target = Open::Action(action.id.clone());
            let is_open = open.as_ref() == Some(&target);
            let toggling = form.clone();
            let head = line(shown_name(&locale, action)).child(
                Button::new(("dictation-text-action-edit", i))
                    .debug_selector(move || format!("dictation-text-action-edit-{i}"))
                    .small()
                    .flex_none()
                    .label(t!("dictation.section.edit"))
                    .selected(is_open)
                    .disabled(busy)
                    .on_first_click(move |_, window, cx| {
                        toggling.update(cx, |form, cx| form.toggle(target.clone(), window, cx));
                    }),
            );
            v_flex()
                .w_full()
                .gap_1()
                .child(head)
                .when(is_open, |block| {
                    block.child(form_view(form, Some(action), cx))
                })
                .into_any_element()
        })
        .collect();
    let adding = open == Some(Open::New);
    let bottom = if adding {
        form_view(form, None, cx)
    } else if can_add(&list) {
        let opening = form.clone();
        h_flex()
            .child(
                Button::new("dictation-text-action-add")
                    .debug_selector(|| "dictation-text-action-add".into())
                    .small()
                    .label(t!("settings.dictation.action_add"))
                    .disabled(busy)
                    .on_first_click(move |_, window, cx| {
                        opening.update(cx, |form, cx| form.show(Some(Open::New), window, cx));
                    }),
            )
            .into_any_element()
    } else {
        let full = action_refusal(&locale, &ActionError::TooMany);
        div()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(full)
            .into_any_element()
    };
    let refused = form.read(cx).error.clone().filter(|_| open.is_none());
    v_flex()
        .w_full()
        .gap_1()
        .children(boxed(lines, "dictation-text-action-list", cx))
        .children(refused.map(|reason| failure_line(LIST_REFUSED, Tone::Error, reason, cx)))
        .child(bottom)
        .into_any_element()
}

/// The open form for `action` (`None`: a new one): its fields as [`form_shape`] says, the line on
/// `{LANG}`, the buttons (Save and Cancel at the edge, Delete or Reset before them) and the
/// reason of a refused Save. While a change is under way nothing in it can be used.
fn form_view(form: &Entity<Form>, action: Option<&Action>, cx: &App) -> AnyElement {
    let shape = form_shape(action);
    let state = form.read(cx);
    let busy = state.sending.under_way();
    let muted = cx.theme().muted_foreground;
    let button = |id: &'static str,
                  key: &'static str,
                  run: fn(&mut Form, &mut Window, &mut Context<Form>)| {
        let form = form.clone();
        Button::new(id)
            .debug_selector(|| id.into())
            .small()
            .flex_none()
            .label(t!(key))
            .disabled(busy)
            .on_first_click(move |_, window, cx| form.update(cx, |form, cx| run(form, window, cx)))
    };
    let buttons = h_flex()
        .w_full()
        .justify_end()
        .gap_2()
        .when(shape.delete, |row| {
            row.child(button(
                "dictation-text-action-delete",
                key!("dictation.section.delete"),
                |form, window, cx| form.act(ACTION_REMOVE, window, cx),
            ))
        })
        .when(shape.reset, |row| {
            row.child(button(
                "dictation-text-action-reset",
                key!("settings.dictation.action_reset"),
                |form, window, cx| form.act(ACTION_RESET, window, cx),
            ))
        })
        .child(button(
            "dictation-text-action-cancel",
            key!("dictation.section.cancel"),
            |form, window, cx| form.show(None, window, cx),
        ))
        .child(
            button(
                "dictation-text-action-save",
                key!("dictation.section.save"),
                |form, window, cx| form.save(window, cx),
            )
            .loading(busy)
            .primary(),
        );
    v_flex()
        .w_full()
        .gap_1()
        .pb_1()
        .when(shape.name, |block| {
            block.child(Input::new(&state.name).small().readonly(busy))
        })
        .child(Textarea::new(&state.instruction).small().readonly(busy))
        .child(
            div()
                .text_xs()
                .text_color(muted)
                .child(t!("settings.dictation.action_lang_hint")),
        )
        .child(buttons)
        .when_some(state.error.clone(), |block, error| {
            block.child(failure_line(FORM_REFUSED, Tone::Error, error, cx))
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui::{KeyUpEvent, Keystroke, TestAppContext};
    use toolcrab_core::setting;
    use toolcrab_ui::failure_line::{FAILURE_LINE_HEIGHT, failure_height};
    use toolcrab_ui::host::Host;
    use toolcrab_ui::testing::TestSettings;

    use super::super::sending::testing::{
        Page, click, click_at, draw, fill, follow, hold, install, middle, press, turn_off, window,
    };
    use super::*;
    use crate::Shared;
    use crate::commands::refusal_text;
    use crate::service::actions::{MAX_INSTRUCTION_CHARS, MAX_NAME_CHARS};
    use crate::service::testing::{rig, wait_for};
    use crate::service::{Cause, Error, Fault};

    #[gpui::test]
    fn a_refused_change_keeps_the_form_open_with_its_reason(cx: &mut TestAppContext) {
        let shared = install(rig("ui-action-form"), cx);
        let cx = window(cx);
        let form = cx.update(|window, cx| cx.new(|cx| Form::new(window, cx)));
        let error = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            form.read_with(cx, |form, _| (form.open.clone(), form.error.clone()))
        };
        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                form.show(Some(Open::New), window, cx);
                form.name
                    .update(cx, |input, cx| input.set_value("Mine", window, cx));
                form.instruction
                    .update(cx, |input, cx| input.set_value("Do it", window, cx));
                form.save(window, cx);
                form.save(window, cx);
            });
        });
        assert_eq!(error(cx), (None, None), "saved once: nothing to say");
        wait_for("the action", || {
            shared.read_snapshot(|s| s.actions.iter().any(|a| !a.builtin)) == Some(true)
        });
        follow(&shared, cx);
        let list = cx.update(|_, cx| super::offered(cx));
        let mine = list.iter().find(|a| !a.builtin).unwrap().id.clone();

        let locale = toolcrab_ui::i18n::locale();
        let open = Some(Open::Action(mine));
        let act = |command: &'static str, id: &Option<Open>, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                form.update(cx, |form, cx| {
                    form.show(id.clone(), window, cx);
                    form.act(command, window, cx);
                });
            });
            error(cx)
        };
        for (command, id, refusal) in [
            (ACTION_RESET, open.clone(), ActionError::NotBuiltin),
            (
                ACTION_REMOVE,
                Some(Open::Action(CLEAN_UP.into())),
                ActionError::Builtin,
            ),
            (
                ACTION_REMOVE,
                Some(Open::Action("gone".into())),
                ActionError::Unknown("gone".into()),
            ),
        ] {
            let reason = action_refusal(&locale, &refusal);
            let stays = id
                .clone()
                .filter(|_| !matches!(refusal, ActionError::Unknown(_)));
            assert_eq!(act(command, &id, cx), (stays, Some(reason)), "{refusal:?}");
        }
        assert_eq!(act(ACTION_REMOVE, &open, cx), (None, None));
        turn_off(cx);
        let off = Some(t!("dictation.section.not_running"));
        let new = Some(Open::New);
        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                form.show(new.clone(), window, cx);
                form.send(Command::new(ACTION_ADD, json!({})), window, cx);
            });
        });
        assert_eq!(error(cx), (new, off));
    }

    const EDIT_FIRST: &str = "dictation-text-action-edit-0";
    const EDIT_SECOND: &str = "dictation-text-action-edit-1";
    const ADD: &str = "dictation-text-action-add";

    fn listed(cx: &mut TestAppContext) -> (Entity<Form>, &mut gpui::VisualTestContext) {
        let mut made = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let form = cx.new(|cx| Form::new(window, cx));
            made = Some(form.clone());
            Page::new(move |_, cx| list_view(&form, cx))
        });
        (made.unwrap(), cx)
    }

    #[gpui::test]
    fn no_other_form_opens_while_one_is_sent(cx: &mut TestAppContext) {
        let shared = install(rig("ui-action-openers"), cx);
        follow(&shared, cx);
        let ids: Vec<String> =
            cx.update(|cx| super::offered(cx).into_iter().map(|a| a.id).collect());
        let [first, second] = [0, 1].map(|n| Some(Open::Action(ids[n].clone())));
        let (form, cx) = listed(cx);
        let state = |cx: &mut gpui::VisualTestContext| {
            form.read_with(cx, |form, cx| {
                let typed = form.instruction.read(cx).value().to_string();
                (form.open.clone(), typed, form.error.clone())
            })
        };
        let idle = [EDIT_SECOND, ADD].map(|button| fill(button, cx));
        for refused in [true, false] {
            click(EDIT_FIRST, cx);
            cx.update(|window, cx| {
                form.update(cx, |form, cx| {
                    let field = form.instruction.clone();
                    field.update(cx, |input, cx| input.set_value("Mine", window, cx));
                });
            });
            let sent = (first.clone(), "Mine".to_string(), None);
            assert_eq!(state(cx), sent);
            let gate = hold(&shared);
            cx.update(|window, cx| {
                form.update(cx, |form, cx| match refused {
                    true => form.act(ACTION_REMOVE, window, cx),
                    false => form.save(window, cx),
                });
            });
            for (button, idle) in [EDIT_SECOND, ADD].into_iter().zip(idle) {
                assert_ne!(fill(button, cx), idle, "{button} looks disabled");
            }
            for button in [EDIT_SECOND, ADD, EDIT_FIRST] {
                click(button, cx);
                assert_eq!(state(cx), sent, "{button}");
            }
            drop(gate);
            cx.run_until_parked();
            let after = match refused {
                true => {
                    let locale = toolcrab_ui::i18n::locale();
                    let reason = action_refusal(&locale, &ActionError::Builtin);
                    (first.clone(), "Mine".to_string(), Some(reason))
                }
                false => (None, String::new(), None),
            };
            assert_eq!(state(cx), after);
            click(EDIT_SECOND, cx);
            assert_eq!(state(cx).0, second, "opens again");
            click(ADD, cx);
            assert_eq!(state(cx).0, Some(Open::New), "opens again");
        }
        let at = middle(EDIT_SECOND, cx);
        click_at(at, 2, cx);
        assert_eq!(
            state(cx).0,
            Some(Open::New),
            "the second click opens nothing"
        );
    }

    #[gpui::test]
    fn a_form_whose_action_goes_while_it_is_sent_still_says_why(cx: &mut TestAppContext) {
        let shared = install(rig("ui-action-gone"), cx);
        let ask = |name: &str, args: serde_json::Value, cx: &mut App| {
            host::ask(Command::new(name, args), cx).unwrap();
        };
        let mine = || {
            shared
                .read_snapshot(|s| s.actions.iter().find(|a| !a.builtin).map(|a| a.id.clone()))
                .flatten()
        };
        cx.update(|cx| {
            ask(
                ACTION_ADD,
                json!({ "name": "Mine", "instruction": "Do it" }),
                cx,
            )
        });
        wait_for("the action", || mine().is_some());
        follow(&shared, cx);
        let id = mine().unwrap();
        let (form, cx) = listed(cx);
        let gate = hold(&shared);
        cx.update(|window, cx| {
            ask(ACTION_REMOVE, json!({ "action": id }), cx);
            form.update(cx, |form, cx| {
                form.show(Some(Open::Action(id.clone())), window, cx);
                form.act(ACTION_REMOVE, window, cx);
            });
        });
        drop(gate);
        wait_for("the remove", || mine().is_none());
        follow(&shared, cx);
        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                assert!(form.gone(&super::offered(cx)));
                form.show(None, window, cx);
                assert!(form.open.is_some(), "waits for its answer");
            });
        });
        cx.run_until_parked();
        let reason = action_refusal(&toolcrab_ui::i18n::locale(), &ActionError::Unknown(id));
        form.read_with(cx, |form, _| {
            assert_eq!((&form.open, &form.error), (&None, &Some(reason)));
        });
        draw(cx);
        assert!(cx.debug_bounds("dictation-text-action-refused").is_some());
        click(ADD, cx);
        assert!(cx.debug_bounds("dictation-text-action-refused").is_none());
    }

    /// A short reason and the longest one of all languages: under the list without an open form,
    /// at the end of the form of a new action, of a listed one, and of one in the scrolling box.
    #[gpui::test]
    fn why_a_change_was_refused_is_whole_and_moves_what_follows(cx: &mut TestAppContext) {
        const CANCEL: &str = "dictation-text-action-cancel";
        const ROW: &str = "row";
        const GAP: f32 = 4.0;
        const BOX_SIDES: f32 = 18.0;
        install(rig("ui-action-why"), cx);
        let error = Error::Failed(Fault {
            cause: Cause::NoPermission,
            reason: "raw".into(),
        });
        let longest = toolcrab_ui::i18n::available()
            .into_iter()
            .map(|locale| refusal_text(locale, &error))
            .max_by_key(|text| text.chars().count())
            .unwrap();
        let first = Some(Open::Action(CLEAN_UP.into()));
        for (open, own, line, words, above, below) in [
            (
                None,
                0,
                LIST_REFUSED,
                "dictation-text-action-refused-text",
                EDIT_SECOND,
                Some(ADD),
            ),
            (
                Some(Open::New),
                0,
                FORM_REFUSED,
                "dictation-text-action-form-refused-text",
                CANCEL,
                None,
            ),
            (
                first.clone(),
                0,
                FORM_REFUSED,
                "dictation-text-action-form-refused-text",
                CANCEL,
                Some(EDIT_SECOND),
            ),
            (
                first,
                UNBOXED,
                FORM_REFUSED,
                "dictation-text-action-form-refused-text",
                CANCEL,
                Some(EDIT_SECOND),
            ),
        ] {
            cx.update(|cx| {
                let model = cx.global::<DictationUi>().0.clone();
                model.update(cx, |model, _| model.actions = offered(false, own).into());
            });
            for width in [276.0, 1200.0] {
                let mut made = None;
                let (_, cx) = cx.add_window_view(|window, cx| {
                    let form = cx.new(|cx| Form::new(window, cx));
                    made = Some(form.clone());
                    Page::new(move |_, cx| {
                        let row = div().w_full().debug_selector(|| ROW.into());
                        div()
                            .size_full()
                            .child(row.child(list_view(&form, cx)))
                            .into_any_element()
                    })
                });
                let form = made.unwrap();
                cx.simulate_resize(gpui::size(px(width), px(900.0)));
                cx.update(|window, cx| {
                    form.update(cx, |form, cx| form.show(open.clone(), window, cx));
                });
                let mut drawn = |reason: Option<&str>| {
                    form.update(cx, |form, _| form.error = reason.map(String::from));
                    for _ in 0..2 {
                        draw(cx);
                        cx.run_until_parked();
                    }
                    [ROW, above, below.unwrap_or(ROW), line, words].map(|id| cx.debug_bounds(id))
                };
                let before = drawn(None);
                assert_eq!(before[3..], [None, None]);
                let shown = ["Not done.", &longest].map(|text| (text, drawn(Some(text))));
                assert_eq!(drawn(None), before, "given back");
                let boxed = own > 0;
                let room = if boxed { width - BOX_SIDES } else { width };
                for (text, after) in shown {
                    let at = format!("{open:?}, {own} own, {width}: {text}");
                    let [row, above, below_now, line, words] = after.map(|b| b.expect(&at));
                    let whole = cx.update(|_, cx| failure_height(text, room, cx));
                    assert_eq!(line.size, gpui::size(px(room), px(whole)), "{at}");
                    assert_eq!(words.size.height, line.size.height, "{at}");
                    assert!(line.top() >= above.bottom(), "{at}");
                    let grown = px(whole + GAP);
                    if below.is_some() {
                        let moved = below_now.top() - before[2].unwrap().top();
                        assert_eq!(moved, grown, "{at}: what follows");
                    }
                    if !boxed {
                        let taller = row.size.height - before[0].unwrap().size.height;
                        assert_eq!(taller, grown, "{at}: the row");
                    }
                    let wraps = text == longest && width < 1200.0;
                    assert_eq!(whole > FAILURE_LINE_HEIGHT, wraps, "{at}");
                }
            }
        }
    }

    /// The list is a box that scrolls; the form of its last action is open and its Save refused.
    #[gpui::test]
    fn why_a_save_was_refused_at_the_end_of_the_box_is_in_view(cx: &mut TestAppContext) {
        const SAVE: &str = "dictation-text-action-save";
        const BORDER: f32 = 1.0;
        const GAP: f32 = 4.0;
        install(rig("ui-action-why-in-view"), cx);
        let actions = offered(false, UNBOXED);
        let last = Open::Action(actions.last().unwrap().id.clone());
        cx.update(|cx| {
            let model = cx.global::<DictationUi>().0.clone();
            model.update(cx, |model, _| model.actions = actions.into());
        });
        let (form, cx) = listed(cx);
        cx.simulate_resize(gpui::size(px(400.0), px(900.0)));
        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                form.show(Some(last.clone()), window, cx);
                let name = form.name.clone();
                name.update(cx, |input, cx| input.set_value("", window, cx));
            });
        });
        let seen = |cx: &mut gpui::VisualTestContext| {
            let bottom = middle(ADD, cx).y - cx.debug_bounds(ADD).unwrap().size.height / 2.0;
            let bottom = bottom - px(GAP + BORDER);
            (bottom - px(LIST_MAX_HEIGHT), bottom)
        };
        let (top, bottom) = seen(cx);
        assert_eq!(top, px(BORDER), "the box is the first thing in the window");
        assert!(middle(SAVE, cx).y > bottom, "the form is under the fold");
        let position = gpui::point(px(100.0), (top + bottom) / 2.0);
        cx.simulate_mouse_move(position, None, gpui::Modifiers::none());
        cx.simulate_event(gpui::ScrollEvent {
            position,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-5_000.0))),
            ..Default::default()
        });
        assert!(middle(SAVE, cx).y < bottom, "scrolled to the end");

        click(SAVE, cx);
        assert!(form.read_with(cx, |form, _| form.error.is_some()));
        cx.update(|window, cx| window.simulate_next_frame(cx));
        draw(cx);
        let line = cx.debug_bounds(FORM_REFUSED).expect("the reason");
        assert!(line.top() >= top && line.bottom() <= bottom, "{line:?}");
        assert_eq!(form.read_with(cx, |form, _| form.open.clone()), Some(last));
    }

    #[gpui::test]
    fn a_form_whose_change_is_under_way_takes_no_text_and_no_click(cx: &mut TestAppContext) {
        const DELETE: &str = "dictation-text-action-delete";
        const CANCEL: &str = "dictation-text-action-cancel";
        const SAVE: &str = "dictation-text-action-save";
        let shared = install(rig("ui-action-busy"), cx);
        let mut made = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let form = cx.new(|cx| Form::new(window, cx));
            made = Some(form.clone());
            Page::new(move |_, cx| match form.read(cx).open.clone() {
                Some(_) => form_view(&form, Some(&own("mine", "Mine")), cx),
                None => div().into_any_element(),
            })
        });
        let form = made.unwrap();
        let open = Some(Open::New);
        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                form.show(open.clone(), window, cx);
                let instruction = form.instruction.clone();
                instruction.update(cx, |input, cx| input.set_value("Do it", window, cx));
            });
        });
        let state = |cx: &mut gpui::VisualTestContext| {
            form.read_with(cx, |form, cx| {
                let name = form.name.read(cx).value().to_string();
                (form.open.clone(), name)
            })
        };
        press("a", cx);
        assert_eq!(state(cx), (open.clone(), "a".into()), "typing works before");
        let idle = [DELETE, CANCEL, SAVE].map(|button| fill(button, cx));

        let gate = hold(&shared);
        click(SAVE, cx);
        assert!(form.read_with(cx, |form, _| form.sending.under_way()));
        for (button, idle) in [DELETE, CANCEL, SAVE].into_iter().zip(idle) {
            assert_ne!(fill(button, cx), idle, "{button} looks disabled");
            click(button, cx);
            assert_eq!(state(cx), (open.clone(), "a".into()), "{button}");
        }
        press("x", cx);
        press("enter", cx);
        assert_eq!(state(cx), (open, "a".into()), "read-only");
        drop(gate);
        cx.run_until_parked();
        assert_eq!(state(cx), (None, String::new()), "saved");
        let mine = shared.read_snapshot(|s| s.actions.iter().filter(|a| !a.builtin).count());
        assert_eq!(mine, Some(1));
    }

    /// Clicks 2 and 3 of a row begun elsewhere, then a row of three; whether each one acts.
    const ROW: [(usize, bool); 5] = [(2, false), (3, false), (1, true), (2, false), (3, false)];

    /// Clicks [`ROW`] on the place of `button`: only click 1 turns the open form from `before`
    /// into `after`.
    fn turns_once(
        button: &'static str,
        [before, after]: [Option<Open>; 2],
        form: &Entity<Form>,
        cx: &mut gpui::VisualTestContext,
    ) {
        let at = middle(button, cx);
        let mut expected = before;
        for (click_count, acts) in ROW {
            if acts {
                expected = after.clone();
            }
            click_at(at, click_count, cx);
            cx.run_until_parked();
            let open = form.read_with(cx, |form, _| form.open.clone());
            assert_eq!(open, expected, "{button}: click {click_count}");
        }
    }

    /// The own actions "Mine" and "Other" added; their ids.
    fn add_two(shared: &Shared, cx: &mut TestAppContext) -> [String; 2] {
        cx.update(|cx| {
            for name in ["Mine", "Other"] {
                let args = json!({ "name": name, "instruction": "Do it" });
                host::ask(Command::new(ACTION_ADD, args), cx).unwrap();
            }
        });
        wait_for("the actions", || own_ids(shared).len() == 2);
        follow(shared, cx);
        own_ids(shared).try_into().unwrap()
    }

    fn own_ids(shared: &Shared) -> Vec<String> {
        let own = shared.read_snapshot(|s| {
            let own = s.actions.iter().filter(|a| !a.builtin);
            own.map(|a| a.id.clone()).collect()
        });
        own.unwrap()
    }

    #[gpui::test]
    fn a_double_click_on_what_opens_a_form_opens_it_once(cx: &mut TestAppContext) {
        let shared = install(rig("ui-action-row-open"), cx);
        follow(&shared, cx);
        let second = cx.update(|cx| super::offered(cx)[1].id.clone());
        let (form, cx) = listed(cx);
        for (button, open) in [(EDIT_SECOND, Open::Action(second)), (ADD, Open::New)] {
            turns_once(button, [None, Some(open)], &form, cx);
            cx.update(|window, cx| form.update(cx, |form, cx| form.show(None, window, cx)));
        }
    }

    #[gpui::test]
    fn a_double_click_on_a_button_of_the_form_counts_once(cx: &mut TestAppContext) {
        let shared = install(rig("ui-action-row-form"), cx);
        let [mine, _] = add_two(&shared, cx);
        cx.update(|cx| cx.set_global(toolcrab_ui::testing::quiet_host()));
        for (action, buttons) in [
            (
                own(&mine, "Mine"),
                &["dictation-text-action-delete", "dictation-text-action-save"][..],
            ),
            (
                builtin(CLEAN_UP, "Clean up", true),
                &["dictation-text-action-reset"][..],
            ),
        ] {
            let open = Some(Open::Action(action.id.clone()));
            let mut made = None;
            let (_, cx) = cx.add_window_view(|window, cx| {
                let form = cx.new(|cx| Form::new(window, cx));
                form.update(cx, |form, cx| {
                    form.show(open.clone(), window, cx);
                    let field = form.instruction.clone();
                    field.update(cx, |input, cx| input.set_value("Changed", window, cx));
                });
                made = Some(form.clone());
                Page::new(move |_, cx| form_view(&form, Some(&action), cx))
            });
            let form = made.unwrap();
            for button in buttons {
                for (click_count, acts) in ROW {
                    form.update(cx, |form, _| form.error = None);
                    click_at(middle(button, cx), click_count, cx);
                    cx.run_until_parked();
                    let (now, refused) =
                        form.read_with(cx, |form, _| (form.open.clone(), form.error.is_some()));
                    assert_eq!(now, open, "{button}: a refused form stays");
                    assert_eq!(refused, acts, "{button}: click {click_count}");
                }
            }
            turns_once("dictation-text-action-cancel", [open, None], &form, cx);
        }
    }

    #[gpui::test]
    fn a_double_click_on_delete_removes_one_action(cx: &mut TestAppContext) {
        for n in [0, 1] {
            let shared = install(rig(&format!("ui-action-row-delete-{n}")), cx);
            let ids = add_two(&shared, cx);
            let (form, cx) = listed(cx);
            cx.update(|window, cx| {
                let open = Some(Open::Action(ids[n].clone()));
                form.update(cx, |form, cx| form.show(open, window, cx));
            });
            let at = middle("dictation-text-action-delete", cx);
            for click_count in [1, 2, 3] {
                click_at(at, click_count, cx);
                cx.run_until_parked();
                follow(&shared, cx);
            }
            assert_eq!(own_ids(&shared), [ids[1 - n].clone()], "deleted {n}");
            assert_eq!(form.read_with(cx, |form, _| form.open.clone()), None);
        }
    }

    #[gpui::test]
    fn an_automatic_switch_takes_the_first_click_of_a_row_and_each_key(cx: &mut TestAppContext) {
        let shared = install(rig("ui-auto-row"), cx);
        follow(&shared, cx);
        cx.update(|cx| {
            let works = cx.remove_global::<Host>();
            cx.set_global(Host {
                store: |name, value, cx| {
                    let specs = crate::settings();
                    let spec = specs.iter().find(|spec| spec.name() == name).unwrap();
                    setting::put(&mut cx.global_mut::<TestSettings>().0, spec, &value).unwrap();
                },
                ..works
            });
        });
        let id = cx.update(|cx| super::offered(cx)[1].id.clone());
        let (_, cx) = cx.add_window_view(|_, _| {
            Page::new(|window, cx| render_auto(&RenderOptions::new(), window, cx))
        });
        let chosen = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| dictation_settings(cx).auto_actions.clone())
        };
        let (on, off) = (vec![id], Vec::<String>::new());
        let at = middle("dictation-auto-action-1", cx);
        for click_count in [2, 3] {
            click_at(at, click_count, cx);
            assert_eq!(chosen(cx), off, "begun elsewhere, {click_count}");
        }
        for click_count in [1, 2, 3] {
            click_at(at, click_count, cx);
            assert_eq!(chosen(cx), on, "a triple click, {click_count}");
        }
        click_at(at, 1, cx);
        assert_eq!(chosen(cx), off, "a click of its own");
        for (key, expected) in [("space", &on), ("enter", &off)] {
            press(key, cx);
            let keystroke = Keystroke::parse(key).unwrap();
            cx.simulate_event(KeyUpEvent { keystroke });
            assert_eq!(&chosen(cx), expected, "{key}");
        }
    }

    fn builtin(id: &str, name: &str, edited: bool) -> Action {
        Action {
            id: id.into(),
            name: name.into(),
            instruction: format!("shipped {id}"),
            builtin: true,
            edited,
        }
    }

    fn own(id: &str, name: &str) -> Action {
        Action {
            id: id.into(),
            name: name.into(),
            instruction: format!("do {name}"),
            builtin: false,
            edited: false,
        }
    }

    /// The built-in actions, without `AS_PROMPT` when `small` (the smallest text model), then
    /// `count` of the user's own.
    fn offered(small: bool, count: usize) -> Vec<Action> {
        let mut list = vec![builtin(CLEAN_UP, "Clean up", false)];
        if !small {
            list.push(builtin(AS_PROMPT, "As a prompt", false));
        }
        list.push(builtin(SUMMARIZE, "Summarize", true));
        list.push(builtin(TRANSLATE, "Translate", false));
        list.extend((0..count).map(|n| own(&format!("a{n:04x}"), &format!("Mine {n}"))));
        list
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|id| id.to_string()).collect()
    }

    #[test]
    fn a_switch_per_offered_action_in_its_order_on_while_the_setting_holds_it() {
        let list = offered(false, 2);
        let switches = |chosen: &[&str]| -> Vec<(String, bool)> {
            auto_switches(&list, &ids(chosen))
                .into_iter()
                .map(|(a, on)| (a.id.clone(), on))
                .collect()
        };
        let all_off: Vec<(String, bool)> = list.iter().map(|a| (a.id.clone(), false)).collect();
        assert_eq!(switches(&[]), all_off);
        let on = switches(&["a0001", "summarize", "gone"]);
        assert_eq!(
            on.iter()
                .filter(|(_, on)| *on)
                .map(|(id, _)| id.as_str())
                .collect::<Vec<_>>(),
            ["summarize", "a0001"],
            "the order shown, a stale id has no switch"
        );
        assert_eq!(
            auto_switches(&offered(true, 0), &ids(&["as_prompt"])).len(),
            3
        );
        assert!(
            auto_switches(&offered(true, 0), &ids(&["as_prompt"]))
                .iter()
                .all(|(a, on)| a.id != AS_PROMPT && !on),
            "not offered on the smallest model: no switch"
        );
        assert_eq!(
            auto_switches(&offered(false, MAX_OWN), &[]).len(),
            4 + MAX_OWN
        );
        assert!(
            auto_switches(&[], &ids(&["clean_up"])).is_empty(),
            "service not running"
        );
    }

    #[test]
    fn a_turned_switch_writes_the_ids_in_the_order_shown() {
        let list = offered(false, 2);
        assert_eq!(
            auto_actions_after(&list, &[], "summarize", true),
            ["summarize"]
        );
        assert_eq!(
            auto_actions_after(&list, &ids(&["a0001", "summarize"]), "clean_up", true),
            ["clean_up", "summarize", "a0001"],
            "the order shown, not the order clicked"
        );
        assert_eq!(
            auto_actions_after(&list, &ids(&["clean_up", "a0000"]), "a0000", false),
            ["clean_up"]
        );
        assert_eq!(
            auto_actions_after(&list, &ids(&["clean_up"]), "a0001", true),
            ["clean_up", "a0001"],
            "the user's last"
        );
        assert_eq!(
            auto_actions_after(&list, &ids(&["clean_up"]), "clean_up", true),
            ["clean_up"],
            "once"
        );
        assert_eq!(
            auto_actions_after(
                &list,
                &ids(&["a0001", "translate", "summarize"]),
                "clean_up",
                true
            ),
            ["clean_up", "summarize", "translate", "a0001"],
            "Translate after Summarize, before the user's own"
        );
        assert_eq!(
            auto_actions_after(&list, &[], "translate", true),
            ["translate"]
        );
    }

    /// The label of `menu` as (first id, others); `None` for `AutoLabel::Off`.
    fn label_of(menu: &AutoMenu) -> Option<(String, usize)> {
        match auto_label(menu) {
            AutoLabel::Off => None,
            AutoLabel::On { first, more } => Some((first.id.clone(), more)),
        }
    }

    #[test]
    fn the_panel_menu_offers_the_download_without_the_model_and_nothing_without_actions() {
        let list = offered(false, 1);
        let chosen = ids(&["clean_up"]);
        assert_eq!(
            auto_menu(RewriterState::Absent, &list, &chosen),
            AutoMenu::GetModel
        );
        assert_eq!(
            auto_menu(RewriterState::Absent, &[], &[]),
            AutoMenu::GetModel,
            "the download leads to the actions"
        );
        assert_eq!(
            auto_menu(RewriterState::Ready, &[], &chosen),
            AutoMenu::Hidden
        );
        assert_eq!(
            auto_menu(RewriterState::Ready, &list, &chosen),
            AutoMenu::Switches(auto_switches(&list, &chosen)),
            "the same switches as Settings"
        );
        assert_eq!(
            label_of(&auto_menu(RewriterState::Absent, &list, &chosen)),
            None,
            "nothing runs without the model"
        );
        assert_eq!(label_of(&AutoMenu::Hidden), None);
    }

    #[test]
    fn the_panel_label_names_the_first_action_on_and_counts_the_others() {
        let list = offered(false, 3);
        let label =
            |chosen: &[&str]| label_of(&auto_menu(RewriterState::Ready, &list, &ids(chosen)));
        assert_eq!(label(&[]), None);
        assert_eq!(label(&["summarize"]), Some(("summarize".into(), 0)));
        assert_eq!(
            label(&["clean_up", "summarize"]),
            Some(("clean_up".into(), 1))
        );
        assert_eq!(
            label(&["a0002", "as_prompt"]),
            Some(("as_prompt".into(), 1)),
            "named in the order shown, built-ins first"
        );
        assert_eq!(
            label(&["clean_up", "as_prompt", "summarize", "a0000", "a0002"]),
            Some(("clean_up".into(), 4))
        );
        assert_eq!(
            label(&["a0009"]),
            None,
            "an action deleted since runs nothing"
        );
        assert_eq!(
            label(&["a0009", "a0001"]),
            Some(("a0001".into(), 0)),
            "a deleted one is not counted"
        );
        let small = offered(true, 0);
        assert_eq!(
            label_of(&auto_menu(
                RewriterState::Ready,
                &small,
                &ids(&["as_prompt", "summarize"])
            )),
            Some(("summarize".into(), 0)),
            "a built-in the model is not offered does not run"
        );
    }

    #[test]
    fn stale_ids_are_dropped_and_a_built_in_the_model_lacks_keeps_its_place() {
        let list = offered(false, 1);
        assert_eq!(
            auto_actions_after(
                &list,
                &ids(&["a0bad", "summarize", "not_yet"]),
                "clean_up",
                true
            ),
            ["clean_up", "summarize"],
            "ids of deleted or unknown actions go at the next write"
        );
        let small = offered(true, 1);
        assert_eq!(
            auto_actions_after(&small, &ids(&["summarize", "as_prompt"]), "clean_up", true),
            ["clean_up", "as_prompt", "summarize"],
            "kept for a larger model, at its place"
        );
        assert_eq!(
            auto_actions_after(&small, &ids(&["as_prompt", "a0000"]), "a0000", false),
            ["as_prompt"]
        );
        assert_eq!(
            auto_actions_after(&small, &[], "clean_up", false),
            Vec::<String>::new()
        );
        assert_eq!(
            auto_actions_after(&[], &ids(&["a0000", "clean_up"]), "summarize", true),
            ["clean_up", "summarize"],
            "no list: only the built-in ones are known"
        );
    }

    #[test]
    fn the_form_of_a_built_in_own_or_new_action_shows_what_fits() {
        let fresh = builtin(CLEAN_UP, "Clean up", false);
        let edited = builtin(SUMMARIZE, "Summarize", true);
        let mine = own("a0000", "Mine");
        assert_eq!(
            form_shape(None),
            FormShape {
                name: true,
                delete: false,
                reset: false
            }
        );
        assert_eq!(
            form_shape(Some(&fresh)),
            FormShape {
                name: false,
                delete: false,
                reset: false
            }
        );
        assert_eq!(
            form_shape(Some(&edited)),
            FormShape {
                name: false,
                delete: false,
                reset: true
            }
        );
        let mut own_edited = mine.clone();
        own_edited.edited = true;
        for action in [&mine, &own_edited] {
            assert_eq!(
                form_shape(Some(action)),
                FormShape {
                    name: true,
                    delete: true,
                    reset: false
                }
            );
        }
    }

    fn add(list: &[Action], name: &str, instruction: &str) -> Result<Save, String> {
        to_save("en", list, None, name, instruction)
    }

    #[test]
    fn a_new_action_takes_names_up_to_the_limit_and_cleans_them() {
        let list = offered(false, 0);
        let at_limit = "n".repeat(MAX_NAME_CHARS);
        assert_eq!(
            add(&list, &format!("  {at_limit} "), " fix it "),
            Ok(Save::Add {
                name: at_limit.clone(),
                instruction: "fix it".into()
            })
        );
        assert_eq!(
            add(&list, &"n".repeat(MAX_NAME_CHARS + 1), "fix it"),
            Err("An action name has at most 40 characters.".into())
        );
        assert_eq!(
            add(&list, "Two   words", "x"),
            Ok(Save::Add {
                name: "Two words".into(),
                instruction: "x".into()
            })
        );
        assert_eq!(add(&list, "  ", "x"), Err("An action needs a name.".into()));
        assert_eq!(
            add(&list, &"ж".repeat(MAX_NAME_CHARS), "x").map(|_| ()),
            Ok(()),
            "characters, not bytes"
        );
    }

    #[test]
    fn instructions_up_to_the_limit_after_trimming() {
        let list = offered(false, 0);
        let at_limit = "i".repeat(MAX_INSTRUCTION_CHARS);
        assert!(add(&list, "A", &format!("\n {at_limit} \n")).is_ok());
        assert_eq!(
            add(&list, "A", &"i".repeat(MAX_INSTRUCTION_CHARS + 1)),
            Err("An instruction has at most 4000 characters.".into())
        );
        assert_eq!(
            add(&list, "A", " \n "),
            Err("An action needs an instruction.".into())
        );
        let clean = builtin(CLEAN_UP, "Clean up", false);
        assert_eq!(
            to_save(
                "en",
                &list,
                Some(&clean),
                "",
                &"i".repeat(MAX_INSTRUCTION_CHARS + 1)
            ),
            Err("An instruction has at most 4000 characters.".into()),
            "a built-in one too"
        );
    }

    #[test]
    fn up_to_twenty_actions_of_ones_own() {
        assert!(can_add(&offered(false, 0)));
        assert!(can_add(&offered(false, MAX_OWN - 1)));
        assert!(add(&offered(false, MAX_OWN - 1), "New", "x").is_ok());
        assert!(!can_add(&offered(false, MAX_OWN)));
        assert_eq!(
            add(&offered(false, MAX_OWN), "New", "x"),
            Err("You can have at most 20 actions of your own.".into())
        );
        let list = offered(false, MAX_OWN);
        let last = list.last().unwrap();
        assert!(
            to_save("en", &list, Some(last), "Renamed", "x").is_ok(),
            "a full list can still be edited"
        );
    }

    #[test]
    fn a_name_of_another_action_is_refused_in_any_case_and_language() {
        let list = offered(false, 2);
        assert_eq!(
            add(&list, "CLEAN   up", "x"),
            Err("An action “Clean up” exists already.".into())
        );
        assert_eq!(
            add(&list, " mine 1 ", "x"),
            Err("An action “Mine 1” exists already.".into())
        );
        let uk = |list: &[Action], name: &str| to_save("uk", list, None, name, "x");
        assert_eq!(
            uk(&list, " почистити "),
            Err(action_refusal(
                "uk",
                &ActionError::NameTaken("Почистити".into())
            )),
            "the built-in label in the language shown, any case"
        );
        assert_eq!(
            uk(&list, "Clean Up"),
            Err(action_refusal(
                "uk",
                &ActionError::NameTaken("Почистити".into())
            )),
            "the English name the service checks, said by the label shown"
        );
        assert!(
            add(&list, "Почистити", "x").is_ok(),
            "only the language shown"
        );
        let small = offered(true, 0);
        assert!(
            add(&small, "as a PROMPT", "x").is_err(),
            "not offered, still there"
        );
        assert!(uk(&small, "як промпт").is_err());
        assert!(
            add(&list, "Clean up more", "x").is_ok(),
            "a longer name is another"
        );
    }

    #[test]
    fn an_edit_sends_only_what_changed_and_may_keep_or_recase_its_own_name() {
        let list = offered(false, 2);
        let mine = &list[4];
        assert_eq!(mine.name, "Mine 0");
        assert_eq!(
            to_save("en", &list, Some(mine), "Mine 0", "do Mine 0"),
            Ok(Save::Unchanged)
        );
        assert_eq!(
            to_save("en", &list, Some(mine), " MINE 0", "do Mine 0"),
            Ok(Save::Update {
                action: "a0000".into(),
                name: Some("MINE 0".into()),
                instruction: None
            }),
            "its own name in another case is no clash"
        );
        assert_eq!(
            to_save("en", &list, Some(mine), "Mine 0", " other "),
            Ok(Save::Update {
                action: "a0000".into(),
                name: None,
                instruction: Some("other".into())
            })
        );
        assert!(to_save("en", &list, Some(mine), "mine 1", "x").is_err());
        assert!(to_save("en", &list, Some(mine), "Summarize", "x").is_err());
        assert!(
            to_save("en", &list, Some(mine), "translate", "x").is_err(),
            "Translate's name is taken"
        );
    }

    #[test]
    fn a_built_in_action_changes_only_its_instruction() {
        let list = offered(false, 0);
        let clean = &list[0];
        assert_eq!(
            to_save("en", &list, Some(clean), "anything", "shipped clean_up"),
            Ok(Save::Unchanged),
            "the name field is not there: whatever it holds is ignored"
        );
        assert_eq!(
            to_save("en", &list, Some(clean), "", "Fix the typos"),
            Ok(Save::Update {
                action: CLEAN_UP.into(),
                name: None,
                instruction: Some("Fix the typos".into())
            })
        );
    }

    #[test]
    fn a_save_dispatches_the_command_that_fits() {
        let add = save_command(Save::Add {
            name: "N".into(),
            instruction: "I".into(),
        })
        .unwrap();
        assert_eq!(add.name, ACTION_ADD);
        assert_eq!(add.args, json!({ "name": "N", "instruction": "I" }));
        let update = save_command(Save::Update {
            action: "a0000".into(),
            name: None,
            instruction: Some("I".into()),
        })
        .unwrap();
        assert_eq!(update.name, ACTION_UPDATE);
        assert_eq!(
            update.args,
            json!({ "action": "a0000", "instruction": "I" })
        );
        let rename = save_command(Save::Update {
            action: "a0000".into(),
            name: Some("N".into()),
            instruction: None,
        })
        .unwrap();
        for command in [&add, &update, &rename] {
            assert_eq!(crate::commands::accepts(command), Ok(()));
        }
        assert!(save_command(Save::Unchanged).is_none());
    }

    #[test]
    fn a_built_in_action_is_shown_by_its_label_in_the_language() {
        let clean = builtin(CLEAN_UP, "Clean up", false);
        assert_eq!(shown_name("uk", &clean), "Почистити");
        assert_eq!(shown_name("en", &clean), "Clean up");
        assert_eq!(shown_name("uk", &own("a0000", "Моя")), "Моя");
        let translate = builtin(TRANSLATE, "Translate", false);
        assert_eq!(shown_name("en", &translate), "Translate");
        assert_eq!(shown_name("uk", &translate), "Перекласти");
        assert_eq!(builtin_label("ru", TRANSLATE), "Перевести");
        for id in BUILTIN_IDS {
            assert_ne!(builtin_label("en", id), id, "{id} has a label, not its id");
        }
    }

    #[test]
    fn the_panel_label_reads_neutral_one_name_or_a_name_and_the_count_of_the_rest() {
        let list = offered(false, 3);
        let text = |locale: &str, chosen: &[&str]| {
            let menu = auto_menu(RewriterState::Ready, &list, &ids(chosen));
            auto_text(locale, auto_label(&menu))
        };
        assert_eq!(text("en", &[]), "Auto action");
        assert_eq!(text("en", &["clean_up"]), "Clean up");
        assert_eq!(text("en", &["clean_up", "a0001"]), "Clean up +1");
        assert_eq!(
            text(
                "en",
                &["clean_up", "as_prompt", "summarize", "a0000", "a0001"]
            ),
            "Clean up +4"
        );
        assert_eq!(
            text("en", &["a0002"]),
            "Mine 2",
            "the user's own by its name"
        );
        assert_eq!(text("en", &["a0009"]), "Auto action", "a deleted one");
        assert_eq!(text("uk", &["clean_up", "summarize"]), "Почистити +1");
        assert_eq!(text("uk", &[]), "Автодія");
        let absent = auto_menu(RewriterState::Absent, &list, &ids(&["clean_up"]));
        assert_eq!(auto_text("en", auto_label(&absent)), "Auto action");
    }
}
