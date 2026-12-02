//! The text action rows of the settings page: "Run after stopping", one switch per action the
//! chosen text model is offered, which writes `[dictation] auto_actions`; and the list of the
//! actions, each with "Edit", which opens its form under its line (a name for the user's own,
//! the instruction for every one), then "Add action" with the same form empty. The panel's
//! button of the automatic actions (`auto_menu`, `auto_label`) writes the same setting. The pure
//! decisions come first, the drawing after.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, IntoElement, ParentElement, Styled, Subscription,
    Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_component::scroll::ScrollableElement;
use gpui_component::setting::RenderOptions;
use gpui_component::switch::Switch;
use gpui_component::{ActiveTheme, Selectable, Sizable, h_flex, v_flex};
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_ui::i18n::text_in;
use toolcrab_ui::{host, key, t};

use super::contract::{DictationUi, dictation_settings};
use super::panel_actions::{Label, Named, label};
use crate::commands::{ACTION_ADD, ACTION_REMOVE, ACTION_RESET, ACTION_UPDATE, action_refusal};
use crate::service::actions::{self, AS_PROMPT, CLEAN_UP, MAX_OWN, SUMMARIZE, TRANSLATE};
use crate::service::{Action, ActionError, RewriterState};

/// In the order the service lists them.
const BUILTIN_IDS: [&str; 4] = [CLEAN_UP, AS_PROMPT, SUMMARIZE, TRANSLATE];
/// Up to this many lines show without the scrolling box.
const UNBOXED: usize = 8;
/// Room for several lines and one open form.
const LIST_MAX_HEIGHT: f32 = 320.0;
/// The instruction field grows from this many lines up to `INSTRUCTION_ROWS.1`.
const INSTRUCTION_ROWS: (usize, usize) = (3, 8);

/// The label of built-in action `id` in `locale`.
pub(super) fn builtin_label(locale: &str, id: &str) -> String {
    let named = Named {
        id: id.into(),
        name: id.into(),
        builtin: true,
    };
    match label(&named) {
        Label::Key(key) => text_in(locale, key, &[]),
        Label::Name(name) => name,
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
    /// A check item per action (`auto_switches`).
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

/// The command `save` dispatches; none for `Save::Unchanged`.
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
                        .on_click(move |on, _, cx| switch_auto(&id, *on, cx)),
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

/// Turns the automatic run of action `id` on or off, as Settings and the panel do.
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

/// The lines as they are, or in one box that scrolls past `LIST_MAX_HEIGHT` when there are more
/// than `UNBOXED`. As in `replacements`, only a scroll area of gpui-component sees the wheel
/// inside the settings page.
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
                    .overflow_y_scrollbar()
                    .id(id),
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
    /// Why the last Save was refused.
    error: Option<String>,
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
    fn show(&mut self, open: Option<Open>, window: &mut Window, cx: &mut Context<Self>) {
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
        if self.open.is_none() {
            return;
        }
        let list = offered(cx);
        let editing = self.editing(&list);
        let name = self.name.read(cx).value().to_string();
        let instruction = self.instruction.read(cx).value().to_string();
        let locale = toolcrab_ui::i18n::locale();
        match to_save(&locale, &list, editing.as_ref(), &name, &instruction) {
            Ok(save) => {
                let sent = save_command(save).is_none_or(|command| host::dispatch(command, cx));
                match sent {
                    true => self.show(None, window, cx),
                    false => self.error = Some(t!("dictation.section.not_running")),
                }
            }
            Err(reason) => self.error = Some(reason),
        }
        cx.notify();
    }

    /// Dispatches `command` with the open action and closes the form.
    fn act(&mut self, command: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Open::Action(id)) = self.open.clone() else {
            return;
        };
        if host::dispatch(Command::new(command, json!({ "action": id })), cx) {
            self.show(None, window, cx);
        } else {
            self.error = Some(t!("dictation.section.not_running"));
            cx.notify();
        }
    }
}

/// The control of the actions list; it follows the service's list.
pub fn render_list(_: &RenderOptions, window: &mut Window, cx: &mut App) -> AnyElement {
    let form = window.use_keyed_state("dictation-text-actions", cx, Form::new);
    form.update(cx, |form, cx| form.follow_language(window, cx));
    let list = offered(cx);
    let gone =
        matches!(&form.read(cx).open, Some(Open::Action(id)) if !list.iter().any(|a| &a.id == id));
    if gone {
        form.update(cx, |form, cx| form.show(None, window, cx));
    }
    let locale = toolcrab_ui::i18n::locale();
    let open = form.read(cx).open.clone();
    let lines: Vec<AnyElement> = list
        .iter()
        .enumerate()
        .map(|(i, action)| {
            let target = Open::Action(action.id.clone());
            let is_open = open.as_ref() == Some(&target);
            let toggling = form.clone();
            let head = line(shown_name(&locale, action)).child(
                Button::new(("dictation-text-action-edit", i))
                    .small()
                    .flex_none()
                    .label(t!("dictation.section.edit"))
                    .selected(is_open)
                    .on_click(move |_, window, cx| {
                        toggling.update(cx, |form, cx| form.toggle(target.clone(), window, cx));
                    }),
            );
            v_flex()
                .w_full()
                .gap_1()
                .child(head)
                .when(is_open, |block| {
                    block.child(form_view(&form, Some(action), cx))
                })
                .into_any_element()
        })
        .collect();
    let adding = open == Some(Open::New);
    let bottom = if adding {
        form_view(&form, None, cx)
    } else if can_add(&list) {
        let opening = form.clone();
        h_flex()
            .child(
                Button::new("dictation-text-action-add")
                    .small()
                    .label(t!("settings.dictation.action_add"))
                    .on_click(move |_, window, cx| {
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
    v_flex()
        .w_full()
        .gap_1()
        .children(boxed(lines, "dictation-text-action-list", cx))
        .child(bottom)
        .into_any_element()
}

/// The open form for `action` (`None`: a new one): its fields as `form_shape` says, the line on
/// `{LANG}`, the buttons (Save and Cancel at the edge, Delete or Reset before them) and the
/// reason of a refused Save.
fn form_view(form: &Entity<Form>, action: Option<&Action>, cx: &App) -> AnyElement {
    let shape = form_shape(action);
    let state = form.read(cx);
    let theme = cx.theme();
    let (muted, danger) = (theme.muted_foreground, theme.danger);
    let button = |id: &'static str,
                  key: &'static str,
                  run: fn(&mut Form, &mut Window, &mut Context<Form>)| {
        let form = form.clone();
        Button::new(id)
            .small()
            .flex_none()
            .label(t!(key))
            .on_click(move |_, window, cx| form.update(cx, |form, cx| run(form, window, cx)))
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
            .primary(),
        );
    v_flex()
        .w_full()
        .gap_1()
        .pb_1()
        .when(shape.name, |block| {
            block.child(Input::new(&state.name).small())
        })
        .child(Textarea::new(&state.instruction).small())
        .child(
            div()
                .text_xs()
                .text_color(muted)
                .child(t!("settings.dictation.action_lang_hint")),
        )
        .child(buttons)
        .when_some(state.error.clone(), |block, error| {
            block.child(div().text_xs().text_color(danger).child(error))
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::actions::{MAX_INSTRUCTION_CHARS, MAX_NAME_CHARS};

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
