//! The "What to say" row of the settings page: per voice command its name, the main built-in
//! phrase of each chosen language, the user's own phrases each with its remove button and, at
//! the edge, "Add phrase", which the phrases never cover: they wrap to more lines in the width
//! left. It opens a form for a new phrase under that command's line. Its
//! microphone button fills the field with what the speech model hears (`Probe`), as the model
//! spells it. The user's own commands follow in the same layout, each with the line of what it
//! does and Edit and Delete after "Add phrase"; "Add command" under them opens the command form
//! (`voice_commands` decides what it offers and sends). One form is open at a time, so a probe
//! has one field to fill.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, IntoElement, ParentElement, Styled,
    Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonGroup, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{ActiveTheme, Disableable, Selectable, Sizable, h_flex, v_flex};
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_ui::{Lucide, host, icon_button, t, tokens, tooltip};

use super::contract::DictationUi;
use super::logic::{MicButton, mic_button, probe_result, voice_phrase_to_add, voice_rows};
use super::panel::sends;
use super::section::refusal_text;
use super::text_actions::offered;
use super::voice_commands::{
    Field, Fields, Kind, Save, action_choices, action_name, does_line, ending_choices,
    ending_label, first_phrase_refusal, phrase_to_add, phrases_command, ready, save_command,
    to_save, without_phrase,
};
use crate::commands::{
    PROBE_CANCEL, PROBE_START, PROBE_STOP, VOICE_COMMAND_REMOVE, VOICE_PHRASE_ADD,
    VOICE_PHRASE_REMOVE,
};
use crate::service::voice::{self, Ending, OwnCommand};
use crate::service::{OwnCommandRow, Probe, RewriterState, UserPhrase};

/// The text field to insert grows from this many lines up to `TEXT_ROWS.1`.
const TEXT_ROWS: (usize, usize) = (2, 6);

/// The command a phrase form adds to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Of {
    Builtin(voice::Command),
    /// An own command, by its id.
    Own(String),
}

/// The form that is open.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Open {
    Phrase(Of),
    /// A new own command.
    New,
    /// The own command of this id.
    Edit(String),
}

/// The forms of a new phrase and of an own command, made on the first draw: an input needs the
/// window.
struct Form {
    open: Option<Open>,
    /// The phrase of the phrase form.
    input: Entity<InputState>,
    name: Entity<InputState>,
    text: Entity<TextareaState>,
    /// The first phrase of a new command.
    first: Entity<InputState>,
    kind: Kind,
    action: Option<String>,
    ending: Ending,
    /// The placeholders as last set, set again when the language changes.
    placeholders: [String; 3],
    /// Why the last Add or Save was refused, or why the probe heard nothing, and where it shows.
    error: Option<(Field, String)>,
    /// The `Probe::seq` whose end the form took or that is older than the form's opening.
    taken: u64,
    _events: Vec<Subscription>,
}

fn placeholders() -> [String; 3] {
    [
        t!("settings.dictation.voice_phrase_placeholder"),
        t!("settings.dictation.voice_command_name"),
        t!("settings.dictation.voice_command_text"),
    ]
}

/// The user's phrases as the service lists them now.
fn own(cx: &App) -> Vec<UserPhrase> {
    cx.try_global::<DictationUi>()
        .map(|ui| ui.0.read(cx).voice_phrases.to_vec())
        .unwrap_or_default()
}

/// The user's own commands as the service lists them now.
fn rows(cx: &App) -> Vec<OwnCommandRow> {
    cx.try_global::<DictationUi>()
        .map(|ui| ui.0.read(cx).voice_commands.to_vec())
        .unwrap_or_default()
}

fn commands(cx: &App) -> Vec<OwnCommand> {
    rows(cx).into_iter().map(|row| row.command).collect()
}

fn rewriter(cx: &App) -> RewriterState {
    cx.try_global::<DictationUi>()
        .map(|ui| ui.0.read(cx).rewriter)
        .unwrap_or_default()
}

/// The service's probe and whether its model is there, as the button needs them.
fn probe_view(cx: &App) -> (MicButton, Option<Probe>) {
    cx.try_global::<DictationUi>()
        .map(|ui| {
            let model = ui.0.read(cx);
            let probe = model.probe.clone();
            (mic_button(model.model.as_ref(), probe.as_ref()), probe)
        })
        .unwrap_or((MicButton::Hidden, None))
}

impl Form {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholders = placeholders();
        let [phrase_text, name_text, text_text] = placeholders.clone();
        let first_text = phrase_text.clone();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(phrase_text));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder(name_text));
        let first = cx.new(|cx| InputState::new(window, cx).placeholder(first_text));
        let (min, max) = TEXT_ROWS;
        let text = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(min, max)
                .placeholder(text_text)
        });
        let mut events =
            vec![
                cx.subscribe_in(&input, window, |form, _, event: &InputEvent, window, cx| {
                    match event {
                        InputEvent::PressEnter { .. } => form.add(window, cx),
                        InputEvent::Change => form.clear_error(cx),
                        _ => {}
                    }
                }),
                cx.subscribe_in(
                    &text,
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
        for field in [&name, &first] {
            events.push(cx.subscribe_in(
                field,
                window,
                |form, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => form.save(window, cx),
                    InputEvent::Change => form.clear_error(cx),
                    _ => {}
                },
            ));
        }
        if let Some(ui) = cx.try_global::<DictationUi>() {
            let model = ui.0.clone();
            events.push(cx.observe_in(&model, window, |form, _, window, cx| {
                form.take_probe(window, cx);
                cx.notify();
            }));
        }
        Self {
            open: None,
            input,
            name,
            text,
            first,
            kind: Kind::default(),
            action: None,
            ending: Ending::default(),
            placeholders,
            error: None,
            taken: probe_view(cx).1.map_or(0, |p| p.seq),
            _events: events,
        }
    }

    fn clear_error(&mut self, cx: &mut Context<Self>) {
        if self.error.take().is_some() {
            cx.notify();
        }
    }

    /// What the command form holds now.
    fn fields(&self, cx: &App) -> Fields {
        Fields {
            name: self.name.read(cx).value().to_string(),
            kind: self.kind,
            text: self.text.read(cx).value().to_string(),
            action: self.action.clone(),
            ending: self.ending,
            phrase: self.first.read(cx).value().to_string(),
        }
    }

    /// Puts what the probe heard in the open form's phrase field and checks it as Add or Save
    /// would, or says why nothing came; each probe once.
    fn take_probe(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = match &self.open {
            Some(Open::Phrase(_)) => self.input.clone(),
            Some(Open::New) => self.first.clone(),
            Some(Open::Edit(_)) | None => return,
        };
        let (_, probe) = probe_view(cx);
        let Some((seq, result)) = probe_result(probe.as_ref(), self.taken) else {
            return;
        };
        self.taken = seq;
        let reason = match result {
            Ok(text) => {
                field.update(cx, |input, cx| input.set_value(text.clone(), window, cx));
                self.phrase_refusal(&text, cx)
            }
            Err(reason) => Some(reason),
        };
        self.error = reason.map(|reason| (Field::Phrase, reason));
    }

    /// Why `phrase` cannot go to the open form, if so.
    fn phrase_refusal(&self, phrase: &str, cx: &App) -> Option<String> {
        let locale = toolcrab_ui::i18n::locale();
        let (own, commands) = (own(cx), commands(cx));
        match &self.open {
            Some(Open::Phrase(Of::Builtin(command))) => {
                voice_phrase_to_add(&locale, &own, &commands, *command, phrase).err()
            }
            Some(Open::Phrase(Of::Own(id))) => {
                phrase_to_add(&locale, &own, &commands, id, phrase).err()
            }
            Some(Open::New) => first_phrase_refusal(&locale, &own, &commands, phrase),
            Some(Open::Edit(_)) | None => None,
        }
    }

    /// The microphone button's click: start a probe, or stop the one that listens.
    fn mic(&mut self, cx: &mut Context<Self>) {
        let (button, _) = probe_view(cx);
        let command = match button {
            MicButton::Idle => PROBE_START,
            MicButton::Listening => PROBE_STOP,
            MicButton::Hidden | MicButton::Decoding => return,
        };
        self.error = None;
        if !host::dispatch(Command::new(command, json!({})), cx) {
            let running = cx
                .try_global::<DictationUi>()
                .is_some_and(|ui| ui.0.read(cx).model.is_some());
            self.error = Some((Field::Phrase, refusal_text(running)));
        }
        cx.notify();
    }

    fn follow_language(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = placeholders();
        if self.placeholders == now {
            return;
        }
        self.placeholders = now.clone();
        let [phrase, name, text] = now;
        for input in [&self.input, &self.first] {
            let phrase = phrase.clone();
            input.update(cx, |input, cx| input.set_placeholder(phrase, window, cx));
        }
        self.name
            .update(cx, |input, cx| input.set_placeholder(name, window, cx));
        self.text
            .update(cx, |input, cx| input.set_placeholder(text, window, cx));
    }

    /// Opens `open`, a command's form filled with what it has (empty for a new one), or closes
    /// the form with `None`; a probe of the form before is dropped either way.
    fn show(&mut self, open: Option<Open>, window: &mut Window, cx: &mut Context<Self>) {
        if let (_, Some(probe)) = probe_view(cx) {
            self.taken = self.taken.max(probe.seq);
            host::dispatch(Command::new(PROBE_CANCEL, json!({})), cx);
        }
        let fields = match &open {
            Some(Open::Edit(id)) => rows(cx)
                .iter()
                .find(|row| &row.command.id == id)
                .map(Fields::of)
                .unwrap_or_default(),
            _ => Fields::default(),
        };
        self.kind = fields.kind;
        self.action = fields.action;
        self.ending = fields.ending;
        self.error = None;
        for (input, value) in [
            (&self.input, String::new()),
            (&self.name, fields.name),
            (&self.first, String::new()),
        ] {
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        self.text
            .update(cx, |input, cx| input.set_value(fields.text, window, cx));
        let focus = match &open {
            Some(Open::Phrase(_)) => Some(&self.input),
            Some(Open::New | Open::Edit(_)) => Some(&self.name),
            None => None,
        };
        if let Some(focus) = focus {
            focus.update(cx, |input, cx| input.focus(window, cx));
        }
        self.open = open;
        cx.notify();
    }

    /// Opens `open`, or closes it when it is open already.
    fn toggle(&mut self, open: Open, window: &mut Window, cx: &mut Context<Self>) {
        let next = (self.open.as_ref() != Some(&open)).then_some(open);
        self.show(next, window, cx);
    }

    /// Sends `command` and closes the form, or says that the service does not run.
    fn send(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        if host::dispatch(command, cx) {
            self.show(None, window, cx);
        } else {
            self.error = Some((Field::Form, t!("dictation.section.not_running")));
        }
    }

    /// Sends the typed phrase and closes the form; a refused phrase stays with its reason.
    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Open::Phrase(of)) = self.open.clone() else {
            return;
        };
        let phrase = self.input.read(cx).value().to_string();
        let locale = toolcrab_ui::i18n::locale();
        let (own, commands) = (own(cx), commands(cx));
        let command = match &of {
            Of::Builtin(command) => {
                voice_phrase_to_add(&locale, &own, &commands, *command, &phrase).map(|entry| {
                    let args = json!({ "command": command.key(), "phrase": entry.phrase });
                    Command::new(VOICE_PHRASE_ADD, args)
                })
            }
            Of::Own(id) => phrase_to_add(&locale, &own, &commands, id, &phrase)
                .map(|phrases| phrases_command(id, &phrases)),
        };
        match command {
            Ok(command) => self.send(command, window, cx),
            Err(reason) => self.error = Some((Field::Phrase, reason)),
        }
        cx.notify();
    }

    /// Sends the command form and closes it; a refused one stays with its reason.
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editing = match &self.open {
            Some(Open::New) => None,
            Some(Open::Edit(id)) => Some(id.clone()),
            _ => return,
        };
        let fields = self.fields(cx);
        if !ready(&fields, editing.is_none()) {
            return;
        }
        let commands = commands(cx);
        let old = editing.and_then(|id| commands.iter().find(|c| c.id == id).cloned());
        let locale = toolcrab_ui::i18n::locale();
        match to_save(&locale, &own(cx), &commands, old.as_ref(), &fields) {
            Ok(Save::Unchanged) => self.show(None, window, cx),
            Ok(save) => {
                let command = save_command(save).expect("a change sends a command");
                self.send(command, window, cx);
            }
            Err(refused) => self.error = Some(refused),
        }
        cx.notify();
    }

    /// Deletes own command `id`, closing a form about it.
    fn delete(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let about = match &self.open {
            Some(Open::Edit(open) | Open::Phrase(Of::Own(open))) => open == id,
            _ => false,
        };
        let command = Command::new(VOICE_COMMAND_REMOVE, json!({ "id": id }));
        if !host::dispatch(command, cx) {
            self.error = Some((Field::Form, t!("dictation.section.not_running")));
        } else if about {
            self.show(None, window, cx);
        }
        cx.notify();
    }
}

/// The reason under `field`, when the form's refusal is about it.
fn reason(state: &Form, field: Field, cx: &App) -> Option<Div> {
    let (at, text) = state.error.as_ref()?;
    (*at == field).then(|| {
        div()
            .text_xs()
            .text_color(cx.theme().danger)
            .child(text.clone())
    })
}

/// A phrase of the user's with its remove button, `None` for one that cannot go.
fn chip(n: usize, phrase: String, remove: Option<Command>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .min_w_0()
        .gap_1()
        .pl_2()
        .when(remove.is_none(), |chip| chip.pr_2())
        .items_center()
        .border_1()
        .border_color(theme.border)
        .rounded(theme.radius)
        .child(div().min_w_0().child(phrase))
        .when_some(remove, |chip, command| {
            chip.child(
                icon_button(
                    ("dictation-voice-phrase-remove", n),
                    Lucide::X,
                    t!("settings.dictation.voice_phrase_remove"),
                )
                .flex_none()
                .on_click(move |_, _, cx| {
                    host::dispatch(command.clone(), cx);
                }),
            )
        })
        .into_any_element()
}

/// The microphone button of a phrase field; none without a model to hear with.
fn mic_view(form: &Entity<Form>, mic: MicButton) -> Option<Button> {
    let hearing = form.clone();
    (mic != MicButton::Hidden).then(|| {
        let (icon, tip) = match mic {
            MicButton::Listening => (
                Lucide::CircleStop,
                t!("settings.dictation.voice_phrase_listening"),
            ),
            MicButton::Decoding => (Lucide::Mic, t!("settings.dictation.voice_phrase_decoding")),
            _ => (Lucide::Mic, t!("settings.dictation.voice_phrase_say")),
        };
        Button::new("dictation-voice-phrase-say")
            .small()
            .flex_none()
            .icon(icon)
            .tooltip(tooltip::text(tip))
            .map(|button| match mic {
                MicButton::Listening => button.danger(),
                _ => button.ghost(),
            })
            .loading(mic == MicButton::Decoding)
            .on_click(move |_, _, cx| hearing.update(cx, |form, cx| form.mic(cx)))
    })
}

/// A form under a line, past the name's column.
fn indented(form: impl IntoElement) -> Div {
    h_flex()
        .w_full()
        .gap_3()
        .items_start()
        .child(div().w_40().flex_none())
        .child(form)
}

/// The open phrase form: its field, the microphone, Add and Cancel, and the reason of a refusal.
fn phrase_form(form: &Entity<Form>, mic: MicButton, cx: &App) -> Div {
    let state = form.read(cx);
    let (adding, closing) = (form.clone(), form.clone());
    indented(
        v_flex()
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&state.input).small()),
                    )
                    .children(mic_view(form, mic))
                    .child(
                        Button::new("dictation-voice-phrase-add")
                            .small()
                            .primary()
                            .flex_none()
                            .label(t!("settings.dictation.voice_phrase_save"))
                            .on_click(move |_, window, cx| {
                                adding.update(cx, |form, cx| form.add(window, cx));
                            }),
                    )
                    .child(
                        Button::new("dictation-voice-phrase-cancel")
                            .small()
                            .ghost()
                            .flex_none()
                            .label(t!("settings.dictation.voice_phrase_cancel"))
                            .on_click(move |_, window, cx| {
                                closing.update(cx, |form, cx| form.show(None, window, cx));
                            }),
                    ),
            )
            .children(reason(state, Field::Phrase, cx))
            .children(reason(state, Field::Form, cx)),
    )
}

/// A dropdown of `options` that shows `shown`, the current one checked; a pick goes to `set`.
fn choice<T: Clone + PartialEq + 'static>(
    id: &'static str,
    shown: String,
    current: T,
    options: Vec<(T, String)>,
    form: &Entity<Form>,
    set: fn(&mut Form, T),
) -> impl IntoElement {
    let form = form.clone();
    Button::new(id)
        .small()
        .outline()
        .dropdown_caret(true)
        .label(shown)
        .dropdown_menu(move |menu, _, _| {
            options.iter().fold(menu, |menu, (value, label)| {
                let (value, form) = (value.clone(), form.clone());
                menu.item(
                    PopupMenuItem::new(label.clone())
                        .checked(value == current)
                        .on_click(move |_, _, cx| {
                            form.update(cx, |form, cx| {
                                set(form, value.clone());
                                cx.notify();
                            })
                        }),
                )
            })
        })
}

/// A muted `label` before its `control`.
fn labeled(label: String, control: impl IntoElement, cx: &App) -> Div {
    h_flex()
        .gap_2()
        .items_center()
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(control)
}

/// The open command form, `new` or of the command being edited: its name, what it does and,
/// for a new one, its first phrase; Cancel and Save at the edge, each refusal under its field.
fn command_form(form: &Entity<Form>, new: bool, mic: MicButton, cx: &App) -> Div {
    let locale = toolcrab_ui::i18n::locale();
    let state = form.read(cx);
    let fields = state.fields(cx);
    let kinds = {
        let form = form.clone();
        ButtonGroup::new("dictation-voice-command-kind")
            .small()
            .outline()
            .child(
                Button::new("dictation-voice-command-insert")
                    .label(t!("settings.dictation.voice_command_insert"))
                    .selected(state.kind == Kind::Insert),
            )
            .child(
                Button::new("dictation-voice-command-stop")
                    .label(t!("settings.dictation.voice_command_stop"))
                    .selected(state.kind == Kind::Stop),
            )
            .on_click(move |clicked, _, cx| {
                let kind = match clicked.contains(&1) {
                    true => Kind::Stop,
                    false => Kind::Insert,
                };
                form.update(cx, |form, cx| {
                    form.kind = kind;
                    form.error = None;
                    cx.notify();
                });
            })
    };
    let effect = match state.kind {
        Kind::Insert => v_flex()
            .w_full()
            .gap_1()
            .child(Textarea::new(&state.text).small())
            .children(reason(state, Field::Text, cx)),
        Kind::Stop => {
            let offered = offered(cx);
            let actions = action_choices(&locale, rewriter(cx), &offered);
            let none = t!("settings.dictation.voice_command_no_action");
            let then_run = (!actions.is_empty()).then(|| {
                let shown = state
                    .action
                    .as_ref()
                    .map_or(none.clone(), |id| action_name(&locale, &offered, id));
                let options = std::iter::once((None, none.clone()))
                    .chain(actions.into_iter().map(|(id, name)| (Some(id), name)))
                    .collect();
                let control = choice(
                    "dictation-voice-command-action",
                    shown,
                    state.action.clone(),
                    options,
                    form,
                    |form, action| form.action = action,
                );
                labeled(t!("settings.dictation.voice_command_then_run"), control, cx)
            });
            let panel = toolcrab_platform::capabilities()
                .offers(Some(toolcrab_platform::Capability::OverlayWindows));
            let endings = ending_choices(sends(), panel)
                .into_iter()
                .map(|e| (e, ending_label(&locale, e)))
                .collect();
            let and_then = choice(
                "dictation-voice-command-ending",
                ending_label(&locale, state.ending),
                state.ending,
                endings,
                form,
                |form, ending| form.ending = ending,
            );
            h_flex()
                .w_full()
                .flex_wrap()
                .gap_x_4()
                .gap_y_1()
                .items_center()
                .children(then_run)
                .child(labeled(
                    t!("settings.dictation.voice_command_and_then"),
                    and_then,
                    cx,
                ))
        }
    };
    let first = new.then(|| {
        v_flex()
            .w_full()
            .gap_1()
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&state.first).small()),
                    )
                    .children(mic_view(form, mic)),
            )
            .children(reason(state, Field::Phrase, cx))
    });
    let (saving, closing) = (form.clone(), form.clone());
    let buttons = h_flex()
        .w_full()
        .justify_end()
        .gap_2()
        .child(
            Button::new("dictation-voice-command-cancel")
                .small()
                .flex_none()
                .label(t!("dictation.section.cancel"))
                .on_click(move |_, window, cx| {
                    closing.update(cx, |form, cx| form.show(None, window, cx));
                }),
        )
        .child(
            Button::new("dictation-voice-command-save")
                .small()
                .primary()
                .flex_none()
                .label(t!("dictation.section.save"))
                .disabled(!ready(&fields, new))
                .on_click(move |_, window, cx| {
                    saving.update(cx, |form, cx| form.save(window, cx));
                }),
        );
    indented(
        v_flex()
            .flex_1()
            .min_w_0()
            .gap_1()
            .pb_1()
            .child(Input::new(&state.name).small())
            .children(reason(state, Field::Name, cx))
            .child(h_flex().child(kinds))
            .child(effect)
            .children(first)
            .child(buttons)
            .children(reason(state, Field::Form, cx)),
    )
}

/// The "Add phrase" button that opens the phrase form of `of`.
fn add_phrase(n: usize, of: Of, form: &Entity<Form>) -> Button {
    let opening = form.clone();
    Button::new(("dictation-voice-phrase-open", n))
        .small()
        .ghost()
        .flex_none()
        .icon(Lucide::Plus)
        .label(t!("settings.dictation.voice_phrase_add"))
        .on_click(move |_, window, cx| {
            opening.update(cx, |form, cx| {
                form.show(Some(Open::Phrase(of.clone())), window, cx)
            });
        })
}

/// The width of an own command's Edit and Delete, kept empty on the built-in lines while there
/// are own ones, so every "Add phrase" stands at one place.
fn slot_width() -> gpui::Pixels {
    px(2.0 * tokens::ICON_BUTTON + 4.0)
}

/// One command's line: its `name` (and what it does) in the name's column, `phrases` taking
/// the room, then `edge` at the edge.
fn line(name: impl IntoElement, phrases: Vec<AnyElement>, edge: Vec<AnyElement>) -> Div {
    h_flex()
        .w_full()
        .gap_3()
        .items_start()
        .child(div().w_40().flex_none().child(name))
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .flex_wrap()
                .gap_x_2()
                .gap_y_1()
                .items_center()
                .children(phrases),
        )
        .children(edge)
}

/// The row's control for the languages `chosen`; it follows the service's lists.
pub fn render(chosen: &[String], window: &mut Window, cx: &mut App) -> AnyElement {
    let form = window.use_keyed_state("dictation-voice-phrases", cx, Form::new);
    form.update(cx, |form, cx| form.follow_language(window, cx));
    let mine = rows(cx);
    let gone = match &form.read(cx).open {
        Some(Open::Edit(id) | Open::Phrase(Of::Own(id))) => {
            !mine.iter().any(|row| &row.command.id == id)
        }
        _ => false,
    };
    if gone {
        form.update(cx, |form, cx| form.show(None, window, cx));
    }
    let builtin = voice_rows(chosen, &own(cx));
    let locale = toolcrab_ui::i18n::locale();
    let offered = offered(cx);
    let (muted, warning) = {
        let theme = cx.theme();
        (theme.muted_foreground, theme.warning)
    };
    let (mic, _) = probe_view(cx);
    let open = form.read(cx).open.clone();
    let slot = !mine.is_empty();
    let mut chip_n = 0usize;
    let mut lines: Vec<AnyElement> = Vec::new();
    for (i, row) in builtin.into_iter().enumerate() {
        let command = row.command;
        let last = row.builtin.len().saturating_sub(1);
        // One item per phrase, so the line breaks between phrases; one too long wraps itself.
        let mut phrases: Vec<AnyElement> = row
            .builtin
            .into_iter()
            .enumerate()
            .map(|(n, phrase)| {
                let phrase = match n < last {
                    true => format!("{phrase} ·"),
                    false => phrase.to_string(),
                };
                div()
                    .min_w_0()
                    .text_color(muted)
                    .child(phrase)
                    .into_any_element()
            })
            .collect();
        phrases.extend(row.own.into_iter().map(|phrase| {
            chip_n += 1;
            let args = json!({ "command": command.key(), "phrase": phrase });
            let remove = Command::new(VOICE_PHRASE_REMOVE, args);
            chip(chip_n, phrase, Some(remove), cx)
        }));
        let mut edge = vec![add_phrase(i, Of::Builtin(command), &form).into_any_element()];
        if slot {
            edge.push(div().w(slot_width()).flex_none().into_any_element());
        }
        let of = Open::Phrase(Of::Builtin(command));
        lines.push(
            v_flex()
                .w_full()
                .gap_1()
                .child(line(row.name, phrases, edge))
                .when(open.as_ref() == Some(&of), |block| {
                    block.child(phrase_form(&form, mic, cx))
                })
                .into_any_element(),
        );
    }
    let first_own = voice::Command::ALL.len();
    for (i, row) in mine.iter().enumerate() {
        let id = row.command.id.clone();
        let does = does_line(&locale, row, &offered);
        let name = v_flex().min_w_0().child(row.command.name.clone()).child(
            div()
                .text_xs()
                .text_color(if does.warning { warning } else { muted })
                .child(does.text),
        );
        let phrases = row
            .command
            .phrases
            .iter()
            .map(|phrase| {
                chip_n += 1;
                let remove =
                    without_phrase(&row.command, phrase).map(|rest| phrases_command(&id, &rest));
                chip(chip_n, phrase.clone(), remove, cx)
            })
            .collect();
        let editing = Open::Edit(id.clone());
        let is_editing = open.as_ref() == Some(&editing);
        let (toggling, deleting, gone_id) = (form.clone(), form.clone(), id.clone());
        let tools = h_flex()
            .w(slot_width())
            .flex_none()
            .gap_1()
            .justify_end()
            .child(
                icon_button(
                    ("dictation-voice-command-edit", i),
                    Lucide::Pencil,
                    t!("settings.dictation.voice_command_edit"),
                )
                .selected(is_editing)
                .on_click(move |_, window, cx| {
                    toggling.update(cx, |form, cx| form.toggle(editing.clone(), window, cx));
                }),
            )
            .child(
                icon_button(
                    ("dictation-voice-command-delete", i),
                    Lucide::Trash,
                    t!("settings.dictation.voice_command_delete"),
                )
                .on_click(move |_, window, cx| {
                    deleting.update(cx, |form, cx| form.delete(&gone_id, window, cx));
                }),
            );
        let edge = vec![
            add_phrase(first_own + i, Of::Own(id.clone()), &form).into_any_element(),
            tools.into_any_element(),
        ];
        let adding = Open::Phrase(Of::Own(id));
        lines.push(
            v_flex()
                .w_full()
                .gap_1()
                .child(line(name, phrases, edge))
                .when(open.as_ref() == Some(&adding), |block| {
                    block.child(phrase_form(&form, mic, cx))
                })
                .when(is_editing, |block| {
                    block.child(command_form(&form, false, mic, cx))
                })
                .into_any_element(),
        );
    }
    let bottom = match open == Some(Open::New) {
        true => command_form(&form, true, mic, cx).into_any_element(),
        false => {
            let opening = form.clone();
            h_flex()
                .child(
                    Button::new("dictation-voice-command-add")
                        .small()
                        .icon(Lucide::Plus)
                        .label(t!("settings.dictation.voice_command_add"))
                        .on_click(move |_, window, cx| {
                            opening.update(cx, |form, cx| form.show(Some(Open::New), window, cx));
                        }),
                )
                .into_any_element()
        }
    };
    v_flex()
        .w_full()
        .gap_2()
        .text_sm()
        .children(lines)
        .child(bottom)
        .into_any_element()
}
