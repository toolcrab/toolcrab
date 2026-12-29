//! The "What to say" row of the settings page: per voice command its name, the main built-in
//! phrase of each chosen language, the user's own phrases each with its remove button and, at
//! the edge, "Add phrase", which the phrases never cover: they wrap to more lines in the width
//! left. It opens a form for a new phrase under that command's line. Its
//! microphone button fills the field with what the speech model hears ([`Phrase`]), as the model
//! spells it. The user's own commands follow in the same layout, each with the line of what it
//! does and Edit and Delete after "Add phrase"; "Add command" under them opens the command form
//! ([`super::voice_commands`] decides what it offers and sends). One form is open at a time, so a
//! phrase has one field to fill.

use gpui::prelude::FluentBuilder;
use gpui::{
    Anchor, AnyElement, App, AppContext, Context, Div, Entity, InteractiveElement, IntoElement,
    ParentElement, SharedString, Stateful, Styled, Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonGroup, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_component::menu::PopupMenuItem;
use gpui_component::{ActiveTheme, Disableable, Selectable, Sizable, h_flex, v_flex};
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_ui::attention::Tone;
use toolcrab_ui::failure_line::failure_line;
use toolcrab_ui::phrase::{Mic, Phrase};
use toolcrab_ui::{Lucide, icon_button, t, tokens, tooltip};

use super::contract::DictationUi;
use super::logic::{voice_phrase_to_add, voice_rows};
use super::panel::sends;
use super::sending::{Change, send_and_wait, send_detached};
use super::text_actions::offered;
use super::voice_commands::{
    DoesLine, Field, Fields, Kind, Save, action_choices, action_name, does_line, ending_choices,
    ending_label, first_phrase_refusal, phrase_to_add, phrases_command, ready, save_command,
    to_save, without_phrase,
};
use crate::commands::{VOICE_COMMAND_REMOVE, VOICE_PHRASE_ADD, VOICE_PHRASE_REMOVE};
use crate::service::voice::{self, Ending, OwnCommand};
use crate::service::{OwnCommandRow, RewriterState, UserPhrase};
use toolcrab_ui::clicks::{MenuOnFirstClick, OnFirstClick};

/// The [`failure_line`] of a refused change outside the open form.
const ASIDE: &str = "dictation-voice-aside-refused";
/// The [`failure_line`] of the open form, under the field it is about.
const FORM_REFUSED: &str = "dictation-voice-form-refused";
/// The [`failure_line`] of an own command whose text action was deleted, in its [`does_view`].
const ACTION_GONE: &str = "dictation-voice-action-gone";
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
    /// Why the last change was refused, or why no phrase was heard, and where it shows.
    error: Option<(Field, String)>,
    /// Why the last change outside the open form was refused, and the command whose line says so.
    aside_error: Option<(Of, String)>,
    /// The change under way of the open form; until it ends the form is read-only and another one
    /// is ignored.
    sending: Change,
    /// The change under way outside the open form.
    aside: Change,
    phrase: Phrase,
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
                form.take_phrase(window, cx);
                cx.notify();
            }));
        }
        events.push(cx.on_release(|form, cx| form.phrase.cancel(cx)));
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
            aside_error: None,
            sending: Change::default(),
            aside: Change::default(),
            phrase: Phrase::default(),
            _events: events,
        }
    }

    /// Whether a change of the phrases or commands is under way; until it ends no other is sent.
    /// The change of a command's phrases carries all of them, so a second one made from the list
    /// before would undo the first.
    ///
    /// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
    fn under_way(&self) -> bool {
        self.sending.under_way() || self.aside.under_way()
    }

    fn clear_error(&mut self, cx: &mut Context<Self>) {
        if self.error.take().is_some() {
            cx.notify();
        }
    }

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

    /// Puts the phrase this form's microphone heard in the open form's field and checks it as
    /// Add or Save would, or says why nothing came.
    fn take_phrase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = match &self.open {
            Some(Open::Phrase(_)) => self.input.clone(),
            Some(Open::New) => self.first.clone(),
            Some(Open::Edit(_)) | None => return,
        };
        let Some(result) = self.phrase.take(cx) else {
            return;
        };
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

    fn mic(&mut self, cx: &mut Context<Self>) {
        self.error = self
            .phrase
            .click(cx)
            .err()
            .map(|reason| (Field::Phrase, reason));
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
    /// the form with `None`; a phrase of the form before is dropped either way. Does nothing while
    /// a change of the open form is under way: its refusal shows there, with what was typed.
    ///
    /// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
    fn show(&mut self, open: Option<Open>, window: &mut Window, cx: &mut Context<Self>) {
        if self.sending.under_way() {
            return;
        }
        self.phrase.cancel(cx);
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

    /// Sends `command`, a change of the open form, which then closes; a refused one stays with its
    /// reason, unless its command is gone: the row says it then. A phrase the microphone still hears is dropped: the form keeps what was sent.
    /// Nothing is sent while another change is under way.
    fn send(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        if self.under_way() {
            return;
        }
        self.phrase.cancel(cx);
        send_and_wait(
            self,
            |form| Some((&mut form.sending, &mut form.error)),
            command,
            window,
            cx,
            |form, outcome, window, cx| match outcome {
                Ok(()) => form.show(None, window, cx),
                Err(reason) => match form.gone(cx) {
                    Some(id) => {
                        form.show(None, window, cx);
                        form.aside_error = Some((Of::Own(id), reason));
                    }
                    None => form.error = Some((Field::Form, reason)),
                },
            },
        );
    }

    /// Sends `command`, a change of `of` outside the open form, which stays as it is with its own
    /// refusal; the line of `of` says why this one was refused. Nothing is sent while another
    /// change is under way.
    ///
    /// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
    fn send_aside(&mut self, of: Of, command: Command, cx: &mut Context<Self>) {
        if self.under_way() {
            return;
        }
        self.aside_error = None;
        self.aside = send_detached(command, cx, |form: &mut Self, reason, _| {
            form.aside_error = Some((of, reason));
        });
    }

    /// Takes `phrase` from the user's phrases of `of` as they are listed now; the last phrase of an
    /// own command stays.
    fn remove_phrase(&mut self, of: Of, phrase: &str, cx: &mut Context<Self>) {
        let command = match &of {
            Of::Builtin(command) => {
                let args = json!({ "command": command.key(), "phrase": phrase });
                Some(Command::new(VOICE_PHRASE_REMOVE, args))
            }
            Of::Own(id) => commands(cx)
                .iter()
                .find(|c| &c.id == id && c.phrases.iter().any(|p| p == phrase))
                .and_then(|c| without_phrase(c, phrase))
                .map(|rest| phrases_command(id, &rest)),
        };
        if let Some(command) = command {
            self.send_aside(of, command, cx);
        }
    }

    /// Sends the typed phrase and closes the form; a refused phrase stays with its reason.
    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Open::Phrase(of)) = self.open.clone() else {
            return;
        };
        if self.under_way() {
            return;
        }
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
        if self.under_way() || !ready(&fields, editing.is_none()) {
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

    /// The own command the open form is about, once it is no longer listed.
    fn gone(&self, cx: &App) -> Option<String> {
        let Some(Open::Edit(id) | Open::Phrase(Of::Own(id))) = &self.open else {
            return None;
        };
        let listed = rows(cx).iter().any(|row| &row.command.id == id);
        (!listed).then(|| id.clone())
    }

    /// Whether the open form is about own command `id`.
    fn about(&self, id: &str) -> bool {
        match &self.open {
            Some(Open::Edit(open) | Open::Phrase(Of::Own(open))) => open == id,
            _ => false,
        }
    }

    /// Deletes own command `id`, closing a form about it.
    fn delete(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let command = Command::new(VOICE_COMMAND_REMOVE, json!({ "id": id }));
        match self.about(id) {
            true => self.send(command, window, cx),
            false => self.send_aside(Of::Own(id.to_string()), command, cx),
        }
        cx.notify();
    }
}

/// The reason under `field`, when the form's refusal is about it.
fn reason(state: &Form, field: Field, cx: &App) -> Option<Stateful<Div>> {
    let (at, text) = state.error.as_ref()?;
    (*at == field).then(|| failure_line(FORM_REFUSED, Tone::Error, text.clone(), cx))
}

/// A phrase of `of`, the user's, with its remove button unless it is the `only` one it must keep.
fn chip(form: &Entity<Form>, of: Of, phrase: String, only: bool, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let busy = form.read(cx).under_way();
    let owner = match &of {
        Of::Builtin(command) => command.key(),
        Of::Own(id) => id,
    };
    let id = SharedString::from(format!("dictation-voice-phrase-remove-{owner}-{phrase}"));
    h_flex()
        .min_w_0()
        .gap_1()
        .pl_2()
        .when(only, |chip| chip.pr_2())
        .items_center()
        .border_1()
        .border_color(theme.border)
        .rounded(theme.radius)
        .child(div().min_w_0().child(phrase.clone()))
        .when(!only, |chip| {
            let form = form.clone();
            let selector = format!("dictation-voice-phrase-remove-{phrase}");
            chip.child(
                icon_button(id, Lucide::X, t!("settings.dictation.voice_phrase_remove"))
                    .debug_selector(move || selector)
                    .flex_none()
                    .disabled(busy)
                    .on_first_click(move |_, _, cx| {
                        form.update(cx, |form, cx| form.remove_phrase(of.clone(), &phrase, cx));
                    }),
            )
        })
        .into_any_element()
}

/// The microphone button of a phrase field; none without a model to hear with.
fn mic_view(form: &Entity<Form>, mic: Mic, busy: bool) -> Option<Button> {
    let hearing = form.clone();
    let hears = !matches!(mic, Mic::Absent | Mic::NeedsSetup | Mic::SettingUp);
    hears.then(|| {
        let (icon, tip) = match mic {
            Mic::Listening => (
                Lucide::CircleStop,
                t!("settings.dictation.voice_phrase_listening"),
            ),
            Mic::Decoding => (Lucide::Mic, t!("settings.dictation.voice_phrase_decoding")),
            _ => (Lucide::Mic, t!("settings.dictation.voice_phrase_say")),
        };
        Button::new("dictation-voice-phrase-say")
            .debug_selector(|| "dictation-voice-phrase-say".into())
            .small()
            .flex_none()
            .icon(icon)
            .tooltip(tooltip::text(tip))
            .map(|button| match mic {
                Mic::Listening => button.danger(),
                _ => button.ghost(),
            })
            .loading(mic == Mic::Decoding)
            .disabled(busy)
            .on_first_click(move |_, _, cx| hearing.update(cx, |form, cx| form.mic(cx)))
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
/// While a change is under way nothing in it can be used.
fn phrase_form(form: &Entity<Form>, mic: Mic, cx: &App) -> Div {
    let state = form.read(cx);
    let busy = state.sending.under_way();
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
                            .child(Input::new(&state.input).small().readonly(busy)),
                    )
                    .children(mic_view(form, mic, busy))
                    .child(
                        Button::new("dictation-voice-phrase-add")
                            .debug_selector(|| "dictation-voice-phrase-add".into())
                            .small()
                            .primary()
                            .flex_none()
                            .label(t!("settings.dictation.voice_phrase_save"))
                            .loading(busy)
                            .disabled(state.under_way())
                            .on_first_click(move |_, window, cx| {
                                adding.update(cx, |form, cx| form.add(window, cx));
                            }),
                    )
                    .child(
                        Button::new("dictation-voice-phrase-cancel")
                            .debug_selector(|| "dictation-voice-phrase-cancel".into())
                            .small()
                            .ghost()
                            .flex_none()
                            .label(t!("settings.dictation.voice_phrase_cancel"))
                            .disabled(busy)
                            .on_first_click(move |_, window, cx| {
                                closing.update(cx, |form, cx| form.show(None, window, cx));
                            }),
                    ),
            )
            .children(reason(state, Field::Phrase, cx))
            .children(reason(state, Field::Form, cx)),
    )
}

/// A dropdown of `options` that shows `shown`, the current one checked; a pick goes to `set`.
/// While `busy` it does not open.
fn choice<T: Clone + PartialEq + 'static>(
    id: &'static str,
    shown: String,
    current: T,
    options: Vec<(T, String)>,
    form: &Entity<Form>,
    busy: bool,
    set: fn(&mut Form, T),
) -> AnyElement {
    let form = form.clone();
    let button = Button::new(id)
        .debug_selector(|| id.into())
        .small()
        .outline()
        .dropdown_caret(true)
        .label(shown);
    if busy {
        return button.disabled(true).into_any_element();
    }
    button
        .menu_on_first_click(Anchor::TopLeft, move |menu, _, _| {
            options.iter().fold(menu, |menu, (value, label)| {
                let (value, form) = (value.clone(), form.clone());
                menu.item(
                    PopupMenuItem::new(label.clone())
                        .checked(value == current)
                        .on_first_click(move |_, _, cx| {
                            form.update(cx, |form, cx| {
                                set(form, value.clone());
                                cx.notify();
                            })
                        }),
                )
            })
        })
        .into_any_element()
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
/// While a change is under way nothing in it can be used.
///
/// Decision record: `docs/adr/0083-gpui-component-workarounds.md`.
fn command_form(form: &Entity<Form>, new: bool, mic: Mic, cx: &App) -> Div {
    let locale = toolcrab_ui::i18n::locale();
    let state = form.read(cx);
    let busy = state.sending.under_way();
    let fields = state.fields(cx);
    let kinds = [
        (
            Kind::Insert,
            "dictation-voice-command-insert",
            t!("settings.dictation.voice_command_insert"),
        ),
        (
            Kind::Stop,
            "dictation-voice-command-stop",
            t!("settings.dictation.voice_command_stop"),
        ),
    ]
    .map(|(kind, id, label)| {
        let form = form.clone();
        Button::new(id)
            .debug_selector(|| id.into())
            .label(label)
            .selected(state.kind == kind)
            .disabled(busy)
            .on_first_click(move |_, _, cx| {
                form.update(cx, |form, cx| {
                    form.kind = kind;
                    form.error = None;
                    cx.notify();
                });
            })
    });
    let kinds = ButtonGroup::new("dictation-voice-command-kind")
        .small()
        .outline()
        .disabled(busy)
        .children(kinds);
    let effect = match state.kind {
        Kind::Insert => v_flex()
            .w_full()
            .gap_1()
            .child(Textarea::new(&state.text).small().readonly(busy))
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
                    busy,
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
                busy,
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
                            .child(Input::new(&state.first).small().readonly(busy)),
                    )
                    .children(mic_view(form, mic, busy)),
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
                .debug_selector(|| "dictation-voice-command-cancel".into())
                .small()
                .flex_none()
                .label(t!("dictation.section.cancel"))
                .disabled(busy)
                .on_first_click(move |_, window, cx| {
                    closing.update(cx, |form, cx| form.show(None, window, cx));
                }),
        )
        .child(
            Button::new("dictation-voice-command-save")
                .debug_selector(|| "dictation-voice-command-save".into())
                .small()
                .primary()
                .flex_none()
                .label(t!("dictation.section.save"))
                .loading(busy)
                .disabled(state.under_way() || !ready(&fields, new))
                .on_first_click(move |_, window, cx| {
                    saving.update(cx, |form, cx| form.save(window, cx));
                }),
        );
    indented(
        v_flex()
            .flex_1()
            .min_w_0()
            .gap_1()
            .pb_1()
            .child(Input::new(&state.name).small().readonly(busy))
            .children(reason(state, Field::Name, cx))
            .child(h_flex().child(kinds))
            .child(effect)
            .children(first)
            .child(buttons)
            .children(reason(state, Field::Form, cx)),
    )
}

/// The "Add phrase" button that opens the phrase form of `of`; while `busy` it does not.
fn add_phrase(n: usize, of: Of, form: &Entity<Form>, busy: bool) -> Button {
    let opening = form.clone();
    Button::new(("dictation-voice-phrase-open", n))
        .debug_selector(move || format!("dictation-voice-phrase-open-{n}"))
        .small()
        .ghost()
        .flex_none()
        .icon(Lucide::Plus)
        .label(t!("settings.dictation.voice_phrase_add"))
        .disabled(busy)
        .on_first_click(move |_, window, cx| {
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

/// What the own command `id` does, under its name: muted, or the [`failure_line`] when its text
/// action is gone. Its id goes by the command's, so several lines and a new name keep them apart.
fn does_view(id: &str, does: DoesLine, cx: &App) -> Stateful<Div> {
    let id = SharedString::from(format!("dictation-voice-command-does-{id}"));
    let block = div().debug_selector(|| id.to_string()).id(id);
    match does.warning {
        true => block.child(failure_line(ACTION_GONE, Tone::Warning, does.text, cx)),
        false => block
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(does.text),
    }
}

/// The row's control for the languages `chosen`; it follows the service's lists.
///
/// Decision record: `docs/adr/0096-section-and-row-layout.md`.
pub fn render(chosen: &[String], window: &mut Window, cx: &mut App) -> AnyElement {
    let form = window.use_keyed_state("dictation-voice-phrases", cx, Form::new);
    form.update(cx, |form, cx| form.follow_language(window, cx));
    if form.read(cx).gone(cx).is_some() {
        form.update(cx, |form, cx| form.show(None, window, cx));
    }
    view(&form, chosen, cx)
}

fn view(form: &Entity<Form>, chosen: &[String], cx: &App) -> AnyElement {
    let mine = rows(cx);
    let aside = form.read(cx).aside_error.clone();
    let said = |text: &str| {
        let line = failure_line(ASIDE, Tone::Error, text.to_string(), cx);
        indented(line.flex_1().min_w_0())
    };
    let refused = |of: &Of| {
        let (at, text) = aside.as_ref()?;
        (at == of).then(|| said(text))
    };
    let builtin = voice_rows(chosen, &own(cx));
    let locale = toolcrab_ui::i18n::locale();
    let offered = offered(cx);
    let muted = cx.theme().muted_foreground;
    let mic = form.read(cx).phrase.mic(cx);
    let open = form.read(cx).open.clone();
    let busy = form.read(cx).sending.under_way();
    let slot = !mine.is_empty();
    let mut lines: Vec<AnyElement> = Vec::new();
    for (i, row) in builtin.into_iter().enumerate() {
        let command = row.command;
        let last = row.builtin.len().saturating_sub(1);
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
        phrases.extend(
            row.own
                .into_iter()
                .map(|phrase| chip(form, Of::Builtin(command), phrase, false, cx)),
        );
        let mut edge = vec![add_phrase(i, Of::Builtin(command), form, busy).into_any_element()];
        if slot {
            edge.push(div().w(slot_width()).flex_none().into_any_element());
        }
        let of = Open::Phrase(Of::Builtin(command));
        lines.push(
            v_flex()
                .w_full()
                .gap_1()
                .child(line(row.name, phrases, edge))
                .children(refused(&Of::Builtin(command)))
                .when(open.as_ref() == Some(&of), |block| {
                    block.child(phrase_form(form, mic, cx))
                })
                .into_any_element(),
        );
    }
    let first_own = voice::Command::ALL.len();
    for (i, row) in mine.iter().enumerate() {
        let id = row.command.id.clone();
        let does = does_line(&locale, row, &offered);
        let name = v_flex()
            .min_w_0()
            .child(row.command.name.clone())
            .child(does_view(&id, does, cx));
        let phrases = row
            .command
            .phrases
            .iter()
            .map(|phrase| {
                let only = without_phrase(&row.command, phrase).is_none();
                chip(form, Of::Own(id.clone()), phrase.clone(), only, cx)
            })
            .collect();
        let trash = format!("dictation-voice-command-delete-{}", row.command.name);
        let pencil = format!("dictation-voice-command-edit-{}", row.command.name);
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
                .debug_selector(move || pencil)
                .selected(is_editing)
                .disabled(busy)
                .on_first_click(move |_, window, cx| {
                    toggling.update(cx, |form, cx| form.toggle(editing.clone(), window, cx));
                }),
            )
            .child(
                icon_button(
                    SharedString::from(format!("dictation-voice-command-delete-{id}")),
                    Lucide::Trash,
                    t!("settings.dictation.voice_command_delete"),
                )
                .debug_selector(move || trash)
                .disabled(form.read(cx).under_way())
                .on_first_click(move |_, window, cx| {
                    deleting.update(cx, |form, cx| form.delete(&gone_id, window, cx));
                }),
            );
        let edge = vec![
            add_phrase(first_own + i, Of::Own(id.clone()), form, busy).into_any_element(),
            tools.into_any_element(),
        ];
        let of = Of::Own(id);
        let refused = refused(&of);
        let adding = Open::Phrase(of);
        lines.push(
            v_flex()
                .w_full()
                .gap_1()
                .child(line(name, phrases, edge))
                .children(refused)
                .when(open.as_ref() == Some(&adding), |block| {
                    block.child(phrase_form(form, mic, cx))
                })
                .when(is_editing, |block| {
                    block.child(command_form(form, false, mic, cx))
                })
                .into_any_element(),
        );
    }
    if let Some((Of::Own(id), text)) = &aside
        && !mine.iter().any(|row| &row.command.id == id)
    {
        lines.push(said(text).into_any_element());
    }
    let bottom = match open == Some(Open::New) {
        true => command_form(form, true, mic, cx).into_any_element(),
        false => {
            let opening = form.clone();
            h_flex()
                .child(
                    Button::new("dictation-voice-command-add")
                        .debug_selector(|| "dictation-voice-command-add".into())
                        .small()
                        .icon(Lucide::Plus)
                        .label(t!("settings.dictation.voice_command_add"))
                        .disabled(busy)
                        .on_first_click(move |_, window, cx| {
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::{
        Background, Focusable, KeyUpEvent, Keystroke, Modifiers, Render, TestAppContext,
        VisualTestContext, point,
    };
    use toolcrab_core::{CommandError, ErrorCode};
    use toolcrab_ui::host::Host;
    use toolcrab_ui::phrase::Hearing;
    use toolcrab_ui::testing::{FakePhrases, quiet_host};

    use super::super::sending::testing::{self, hold, install, press, turn_off, window};
    use super::*;
    use crate::Shared;
    use crate::commands::{
        ACTION_ADD, ACTION_REMOVE, VOICE_COMMAND_ADD, VOICE_COMMAND_UPDATE, refusal_text,
        voice_command_refusal,
    };
    use crate::service::testing::{rig, wait_for};
    use crate::service::{Cause, Error, Fault};
    use toolcrab_ui::failure_line::{FAILURE_LINE_HEIGHT, failure_height};

    #[gpui::test]
    fn a_refused_change_says_why_with_and_without_an_open_form(cx: &mut TestAppContext) {
        let shared = install(rig("ui-voice-form"), cx);
        let cx = window(cx);
        let form = cx.update(|window, cx| cx.new(|cx| Form::new(window, cx)));
        let state = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            form.read_with(cx, |form, _| (form.open.clone(), form.error.clone()))
        };
        let aside_error = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            form.read_with(cx, |form, _| form.aside_error.clone())
        };
        let open = Some(Open::Phrase(Of::Builtin(voice::Command::Stop)));
        let send = |command: Command, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                form.update(cx, |form, cx| {
                    form.show(open.clone(), window, cx);
                    form.send(command, window, cx);
                });
            });
            state(cx)
        };
        let of = Of::Own("gone".into());
        let aside = |command: Command, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                form.update(cx, |form, cx| {
                    form.show(None, window, cx);
                    form.send_aside(of.clone(), command, cx);
                });
            });
            assert_eq!(state(cx), (None, None), "no form says it");
            aside_error(cx)
        };
        let phrase =
            |name: &str| Command::new(name, json!({ "command": "stop", "phrase": "that is all" }));
        let gone = phrases_command("gone", &["one two".into()]);
        let unknown = voice::CommandError::Unknown("gone".into());
        let locale = toolcrab_ui::i18n::locale();
        let unknown = voice_command_refusal(&locale, &unknown);
        let reason = Some((Field::Form, unknown.clone()));

        assert_eq!(send(phrase(VOICE_PHRASE_ADD), cx), (None, None));
        wait_for("the phrase", || {
            shared.read_snapshot(|s| s.voice_phrases.len()) == Some(1)
        });
        assert_eq!(send(gone.clone(), cx), (open.clone(), reason.clone()));
        assert_eq!(aside(gone.clone(), cx), Some((of.clone(), unknown)));
        assert_eq!(aside(phrase(VOICE_PHRASE_REMOVE), cx), None, "it succeeded");

        turn_off(cx);
        let off = t!("dictation.section.not_running");
        let form_says = Some((Field::Form, off.clone()));
        assert_eq!(send(gone.clone(), cx), (open.clone(), form_says));
        assert_eq!(aside(gone, cx), Some((of.clone(), off)));
    }

    const REMOVE_BUILT_IN: &str = "dictation-voice-phrase-remove-that is all";
    const REMOVE_OWN: &str = "dictation-voice-phrase-remove-greet them";
    const CANCEL_NEW: &str = "dictation-voice-command-cancel";

    #[gpui::test]
    fn a_refusal_shows_at_its_own_line_and_leaves_the_open_form_its_own(cx: &mut TestAppContext) {
        let shared = install(rig("ui-voice-aside"), cx);
        cx.update(|cx| {
            let phrase = json!({ "command": "stop", "phrase": "that is all" });
            let own = json!({
                "name": "Greet", "phrases": ["greet them", "say hello"],
                "effect": "insert", "text": "Hello",
            });
            for (name, args) in [(VOICE_PHRASE_ADD, phrase), (VOICE_COMMAND_ADD, own)] {
                toolcrab_ui::host::ask(Command::new(name, args), cx).unwrap();
            }
        });
        wait_for("the phrases", || {
            shared.read_snapshot(|s| (s.voice_phrases.len(), s.voice_commands.len()))
                == Some((1, 1))
        });
        testing::follow(&shared, cx);
        let mut made = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let form = cx.new(|cx| Form::new(window, cx));
            form.update(cx, |form, cx| form.show(Some(Open::New), window, cx));
            made = Some(form.clone());
            testing::Page::new(move |_, cx| view(&form, &[], cx))
        });
        let form = made.unwrap();
        let of_form = Some((Field::Form, "of the form".to_string()));
        form.update(cx, |form, _| form.error = of_form.clone());
        testing::draw(cx);
        assert!(cx.debug_bounds(ASIDE).is_none());

        cx.update(|_, cx| {
            cx.set_global(Host {
                ask: |_, _| Err(CommandError::new(ErrorCode::Failed, "disk full")),
                ..quiet_host()
            });
        });
        let mine = shared.read_snapshot(|s| s.voice_commands[0].command.id.clone());
        let mine = Of::Own(mine.unwrap());
        let failed = t!("dictation.refusal.failed");
        let mut tops = Vec::new();
        for (button, of) in [
            (REMOVE_BUILT_IN, Of::Builtin(voice::Command::Stop)),
            (REMOVE_OWN, mine.clone()),
        ] {
            testing::click(button, cx);
            cx.run_until_parked();
            testing::draw(cx);
            form.read_with(cx, |form, _| {
                assert_eq!(form.aside_error, Some((of, failed.clone())));
                assert_eq!(form.error, of_form, "the open form keeps its own");
            });
            let chip = cx.debug_bounds(button).unwrap();
            let reason = cx.debug_bounds(ASIDE).expect("drawn");
            assert!(reason.top() >= chip.bottom(), "{button}: under its line");
            tops.push(reason.top());
        }
        let next = cx.debug_bounds(REMOVE_OWN).unwrap();
        assert!(tops[0] < next.top(), "above the next line");
        assert!(tops[1] < cx.debug_bounds(CANCEL_NEW).unwrap().top());

        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                form.show(Some(Open::Phrase(mine.clone())), window, cx);
            });
        });
        let aside = form.read_with(cx, |form, _| form.aside_error.clone());
        assert_eq!(
            aside,
            Some((mine, failed.clone())),
            "a form does not hide it"
        );

        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                form.show(Some(Open::New), window, cx);
                form.aside_error = Some((Of::Own("gone".into()), failed.clone()));
            });
        });
        testing::draw(cx);
        let reason = cx.debug_bounds(ASIDE).expect("drawn without its line too");
        assert!(reason.top() < cx.debug_bounds(CANCEL_NEW).unwrap().top());
    }

    const BUTTONS: [(Kind, &str); 2] = [
        (Kind::Insert, "dictation-voice-command-insert"),
        (Kind::Stop, "dictation-voice-command-stop"),
    ];

    /// The form of a new command on its own.
    struct Page(Entity<Form>);

    impl Render for Page {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(command_form(&self.0, true, Mic::Absent, cx))
        }
    }

    struct Shown<'a> {
        form: Entity<Form>,
        cx: &'a mut VisualTestContext,
    }

    impl<'a> Shown<'a> {
        fn new(cx: &'a mut TestAppContext) -> Self {
            cx.update(|cx| {
                gpui_component::init(cx);
                cx.set_global(quiet_host());
            });
            let (page, cx) = cx.add_window_view(|window, cx| {
                let form = cx.new(|cx| Form::new(window, cx));
                form.update(cx, |form, cx| form.show(Some(Open::New), window, cx));
                Page(form)
            });
            let form = page.read_with(cx, |page, _| page.0.clone());
            let mut shown = Self { form, cx };
            shown.draw();
            shown
        }

        fn draw(&mut self) {
            self.cx.run_until_parked();
            self.cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
        }

        /// The form at `kind` with a refusal shown, the keyboard in the name field.
        fn start_at(&mut self, kind: Kind) {
            let form = self.form.clone();
            self.cx.update(|window, cx| {
                form.update(cx, |form, cx| {
                    form.kind = kind;
                    form.error = Some((Field::Name, "refused".into()));
                    form.name.focus_handle(cx).focus(window, cx);
                    cx.notify();
                });
            });
            self.draw();
        }

        fn tab(&mut self, stops: usize) {
            for _ in 0..stops {
                self.cx.update(|window, cx| window.focus_next(cx));
                self.draw();
            }
        }

        fn press(&mut self, key: &'static str) {
            self.cx.simulate_keystrokes(key);
            // A button is pressed when the key comes up.
            let keystroke = Keystroke::parse(key).unwrap();
            self.cx.simulate_event(KeyUpEvent { keystroke });
            self.draw();
        }

        fn click(&mut self, button: &'static str) {
            let at = self.cx.debug_bounds(button).expect("drawn").center();
            self.cx.simulate_click(at, Modifiers::default());
            self.cx
                .simulate_mouse_move(point(px(0.0), px(0.0)), None, Modifiers::default());
            self.draw();
        }

        /// What fills the Insert and the Stop button on the screen.
        fn fills(&mut self) -> [Option<Background>; 2] {
            BUTTONS.map(|(_, button)| {
                let bounds = self.cx.debug_bounds(button).expect("drawn");
                self.cx.update(|window, _| {
                    let bounds = bounds.scale(window.scale_factor());
                    window
                        .painted_quads()
                        .into_iter()
                        .find(|quad| quad.bounds == bounds)
                        .map(|quad| quad.background)
                })
            })
        }

        fn kind(&self) -> Kind {
            self.form.read_with(&*self.cx, |form, _| form.kind)
        }

        fn refused(&self) -> bool {
            self.form
                .read_with(&*self.cx, |form, _| form.error.is_some())
        }
    }

    /// The fills with Insert chosen and with Stop chosen.
    fn looks(shown: &mut Shown) -> [[Option<Background>; 2]; 2] {
        let looks = BUTTONS.map(|(kind, _)| {
            shown.start_at(kind);
            shown.fills()
        });
        let [[on, off], stop] = looks;
        assert_ne!(on, off, "the chosen button stands out");
        assert_eq!(stop, [off, on]);
        looks
    }

    #[gpui::test]
    fn space_and_enter_choose_the_kind_of_the_focused_button(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let looks = looks(&mut shown);
        for key in ["space", "enter"] {
            for (from, _) in BUTTONS {
                for (n, (to, _)) in BUTTONS.into_iter().enumerate() {
                    shown.start_at(from);
                    shown.tab(n + 1);
                    shown.press(key);
                    assert_eq!(shown.kind(), to, "{key} on {to:?} from {from:?}");
                    assert_eq!(shown.fills(), looks[n], "{key} on {to:?} from {from:?}");
                    assert!(!shown.refused(), "a choice drops the refusal");
                }
            }
        }
    }

    #[gpui::test]
    fn the_keyboard_goes_from_one_kind_to_the_other_and_back(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        shown.start_at(Kind::Insert);
        shown.tab(2);
        shown.press("space");
        assert_eq!(shown.kind(), Kind::Stop);
        shown.cx.update(|window, cx| window.focus_prev(cx));
        shown.draw();
        assert_eq!(shown.kind(), Kind::Stop, "the focus alone chooses nothing");
        shown.press("a");
        assert_eq!(shown.kind(), Kind::Stop, "nor does another key");
        shown.press("enter");
        assert_eq!(shown.kind(), Kind::Insert);
    }

    #[gpui::test]
    fn a_click_chooses_the_kind_of_its_button(cx: &mut TestAppContext) {
        let mut shown = Shown::new(cx);
        let looks = looks(&mut shown);
        for (from, _) in BUTTONS {
            for (n, (to, button)) in BUTTONS.into_iter().enumerate() {
                shown.start_at(from);
                shown.click(button);
                assert_eq!(shown.kind(), to, "from {from:?}");
                assert_eq!(shown.fills(), looks[n], "from {from:?} to {to:?}");
                assert!(!shown.refused(), "a choice drops the refusal");
            }
        }
    }

    #[gpui::test]
    fn a_command_form_whose_change_is_under_way_takes_no_text_and_no_click(
        cx: &mut TestAppContext,
    ) {
        const CANCEL: &str = "dictation-voice-command-cancel";
        let shared = install(rig("ui-voice-busy"), cx);
        let (page, cx) = cx.add_window_view(|window, cx| {
            let form = cx.new(|cx| Form::new(window, cx));
            form.update(cx, |form, cx| {
                form.show(Some(Open::New), window, cx);
                form.text
                    .update(cx, |input, cx| input.set_value("Hello", window, cx));
                form.first
                    .update(cx, |input, cx| input.set_value("greet them", window, cx));
            });
            Page(form)
        });
        let form = page.read_with(cx, |page, _| page.0.clone());
        let state = |cx: &mut VisualTestContext| {
            form.read_with(cx, |form, cx| {
                (form.open.clone(), form.kind, form.fields(cx).name)
            })
        };
        let typed = (Some(Open::New), Kind::Insert, "a".to_string());
        press("a", cx);
        assert_eq!(state(cx), typed, "typing works before");

        let gate = hold(&shared);
        press("enter", cx);
        assert!(form.read_with(cx, |form, _| form.sending.under_way()));
        press("x", cx);
        press("enter", cx);
        for (_, button) in BUTTONS {
            testing::click(button, cx);
        }
        testing::click(CANCEL, cx);
        assert_eq!(state(cx), typed);
        drop(gate);
        cx.run_until_parked();
        assert_eq!(state(cx).0, None, "saved");
        assert_eq!(form.read_with(cx, |form, _| form.error.clone()), None);
        assert_eq!(shared.read_snapshot(|s| s.voice_commands.len()), Some(1));
    }

    #[gpui::test]
    fn a_phrase_heard_after_the_form_was_sent_does_not_replace_what_was_sent(
        cx: &mut TestAppContext,
    ) {
        install(rig("ui-voice-heard"), cx);
        let phrases = cx.update(FakePhrases::install);
        let cx = window(cx);
        let form = cx.update(|window, cx| cx.new(|cx| Form::new(window, cx)));
        let gone = phrases_command("gone", &["one two".into()]);
        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                let open = Open::Phrase(Of::Builtin(voice::Command::Stop));
                form.show(Some(open), window, cx);
                form.input
                    .update(cx, |input, cx| input.set_value("typed", window, cx));
                form.mic(cx);
                phrases.now(Hearing::Done(Ok("heard".into())));
                form.send(gone, window, cx);
                form.take_phrase(window, cx);
            });
        });
        cx.run_until_parked();
        form.read_with(cx, |form, cx| {
            assert_eq!(form.input.read(cx).value(), "typed", "refused: it stays");
            assert!(matches!(form.error, Some((Field::Form, _))));
        });
    }

    /// The row drawn over the own commands `mine` (name, phrases) and the user's phrases `stop` of
    /// the built-in Stop.
    fn listed<'a>(
        name: &str,
        mine: &[(&str, &[&str])],
        stop: &[&str],
        cx: &'a mut TestAppContext,
    ) -> (Arc<Shared>, Entity<Form>, &'a mut VisualTestContext) {
        let shared = install(rig(name), cx);
        cx.update(|cx| {
            for (name, phrases) in mine {
                let args = json!({
                    "name": name, "phrases": phrases, "effect": "insert", "text": "Hello",
                });
                toolcrab_ui::host::ask(Command::new(VOICE_COMMAND_ADD, args), cx).unwrap();
            }
            for phrase in stop {
                let args = json!({ "command": "stop", "phrase": phrase });
                toolcrab_ui::host::ask(Command::new(VOICE_PHRASE_ADD, args), cx).unwrap();
            }
        });
        wait_for("the lists", || {
            shared.read_snapshot(|s| (s.voice_commands.len(), s.voice_phrases.len()))
                == Some((mine.len(), stop.len()))
        });
        testing::follow(&shared, cx);
        let mut made = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let form = cx.new(|cx| Form::new(window, cx));
            made = Some(form.clone());
            testing::Page::new(move |_, cx| {
                let all = div().w_full().debug_selector(|| ALL.into());
                let all = all.child(view(&form, &[], cx));
                div().size_full().child(all).into_any_element()
            })
        });
        (shared, made.unwrap(), cx)
    }

    /// Everything the row draws, in [`listed`].
    const ALL: &str = "dictation-voice-all";

    #[gpui::test]
    fn why_a_phrase_or_command_was_refused_is_whole_and_the_row_grows(cx: &mut TestAppContext) {
        const GAP: f32 = 4.0;
        const BLOCK_GAP: f32 = 8.0;
        const NAME_COLUMN: f32 = 172.0;
        let error = Error::Failed(Fault {
            cause: Cause::NoPermission,
            reason: "raw".into(),
        });
        let longest = toolcrab_ui::i18n::available()
            .into_iter()
            .map(|locale| refusal_text(locale, &error))
            .max_by_key(|text| text.chars().count())
            .unwrap();
        let mine: [(&str, &[&str]); 1] = [("Mine", &ABC)];
        let (shared, form, cx) = listed("ui-voice-why", &mine, &[], cx);
        let own = Of::Own(id_of(&shared, "Mine"));
        let edit = Open::Edit(id_of(&shared, "Mine"));
        let builtin = Of::Builtin(voice::Command::Stop);
        let insert = Kind::Insert;
        let in_form = [
            (Open::Phrase(builtin.clone()), Field::Phrase),
            (Open::Phrase(own.clone()), Field::Form),
            (Open::New, Field::Name),
            (Open::New, Field::Text),
            (Open::New, Field::Phrase),
            (edit, Field::Form),
        ]
        .map(|(open, field)| (Some(open), Some(field), None, FORM_REFUSED, GAP));
        let gone = Of::Own("gone".into());
        let outside = [(builtin, GAP), (own, GAP), (gone, BLOCK_GAP)]
            .map(|(of, gap)| (None, None, Some(of), ASIDE, gap));
        for width in [480.0, 1600.0] {
            cx.simulate_resize(gpui::size(px(width), px(1200.0)));
            for (open, field, of, id, gap) in in_form.iter().chain(&outside) {
                let words: &'static str = Box::leak(format!("{id}-text").into_boxed_str());
                cx.update(|window, cx| {
                    form.update(cx, |form, cx| {
                        form.show(open.clone(), window, cx);
                        form.kind = insert;
                    })
                });
                let mut drawn = |reason: Option<&str>| {
                    form.update(cx, |form, _| {
                        let reason = reason.map(String::from);
                        form.error = (*field).zip(reason.clone());
                        form.aside_error = of.clone().zip(reason);
                    });
                    for _ in 0..2 {
                        testing::draw(cx);
                        cx.run_until_parked();
                    }
                    let height = f32::from(cx.debug_bounds(ALL).expect(ALL).size.height);
                    let sizes = [*id, words].map(|id| cx.debug_bounds(id).map(|b| b.size));
                    (height, sizes)
                };
                let before = drawn(None);
                assert_eq!(before.1, [None, None]);
                let shown = ["Not done.", &longest].map(|text| (text, drawn(Some(text))));
                assert_eq!(drawn(None), before, "given back");
                let room = width - NAME_COLUMN;
                for (text, (height, [line, words])) in shown {
                    let at = format!("{open:?}, {field:?}, {of:?} at {width}: {text}");
                    let whole = cx.update(|_, cx| failure_height(text, room, cx));
                    let line = line.expect(&at);
                    assert_eq!(line, gpui::size(px(room), px(whole)), "{at}");
                    assert_eq!(words.expect(&at).height, line.height, "{at}");
                    assert_eq!(height - before.0, whole + gap, "{at}");
                    let wraps = text == longest && width == 480.0;
                    assert_eq!(whole > FAILURE_LINE_HEIGHT, wraps, "{at}");
                }
            }
        }
    }

    #[gpui::test]
    fn what_a_command_without_its_action_does_is_whole_in_each_language(cx: &mut TestAppContext) {
        const COLUMN: f32 = 160.0;
        cx.update(gpui_component::init);
        let row = |ending| OwnCommandRow {
            command: OwnCommand {
                id: "v1".into(),
                name: "Ship".into(),
                phrases: vec!["ship it now".into()],
                effect: voice::Effect::Stop(voice::StopWith {
                    action: Some("a0bad".into()),
                    ending,
                }),
            },
            action_missing: true,
        };
        let endings = [
            Ending::AsSet,
            Ending::Review,
            Ending::Paste,
            Ending::PasteAndSend,
        ];
        let lines: Vec<DoesLine> = toolcrab_ui::i18n::available()
            .into_iter()
            .flat_map(|locale| endings.map(|ending| does_line(locale, &row(ending), &[])))
            .collect();
        assert_eq!(lines.len(), 12 * endings.len());
        for width in [COLUMN, 480.0, 1600.0] {
            for does in &lines {
                let text = does.text.clone();
                let does = does.clone();
                let (_, cx) = cx.add_window_view(|_, _| {
                    testing::Page::new(move |_, cx| {
                        let name = v_flex().child(div().h(px(20.0)).child("Ship"));
                        let name = name.child(does_view("v1", does.clone(), cx));
                        let all = div().w(px(width)).debug_selector(|| ALL.into());
                        let all = all.child(line(name, Vec::new(), Vec::new()));
                        v_flex().child(all).into_any_element()
                    })
                });
                cx.run_until_parked();
                let whole = cx.update(|_, cx| failure_height(&text, COLUMN, cx));
                let at = format!("{text:?} at {width}");
                let drawn = cx.debug_bounds(ACTION_GONE).expect(&at);
                assert_eq!(drawn.size, gpui::size(px(COLUMN), px(whole)), "{at}");
                let words = cx.debug_bounds("dictation-voice-action-gone-text").unwrap();
                assert_eq!(words.size.height, drawn.size.height, "{at}");
                assert!(words.right() <= drawn.right(), "{at}");
                let all = cx.debug_bounds(ALL).unwrap();
                assert_eq!(all.size.height, px(20.0 + whole), "{at}");
                assert!(whole > FAILURE_LINE_HEIGHT, "{at}");
            }
        }
    }

    #[gpui::test]
    fn each_command_whose_action_is_gone_says_so_under_its_own_id(cx: &mut TestAppContext) {
        let plain: [(&str, &[&str]); 1] = [("Plain", &["say hello"])];
        let (shared, _, cx) = listed("ui-voice-action-gone", &plain, &[], cx);
        let ask = |name, args, cx: &mut VisualTestContext| {
            cx.update(|_, cx| toolcrab_ui::host::ask(Command::new(name, args), cx).unwrap());
        };
        let action = |name: &str| {
            let find = |s: &crate::service::Snapshot| {
                let mut all = s.actions.iter();
                all.find(|a| a.name == name).map(|a| a.id.clone())
            };
            shared.read_snapshot(find).flatten()
        };
        for name in ["Gone", "Kept"] {
            let args = json!({ "name": name, "instruction": "Do it." });
            ask(ACTION_ADD, args, cx);
            wait_for("the action", || action(name).is_some());
        }
        let (gone, kept) = (action("Gone").unwrap(), action("Kept").unwrap());
        let made = [
            ("One", "call one", &gone),
            ("Two", "call two", &gone),
            ("Three", "call three", &kept),
        ];
        for (name, phrase, action) in made {
            let args = json!({
                "name": name, "phrases": [phrase], "effect": "stop", "action": action,
                "ending": "paste",
            });
            ask(VOICE_COMMAND_ADD, args, cx);
        }
        wait_for("the commands", || {
            shared.read_snapshot(|s| s.voice_commands.len()) == Some(4)
        });
        let ids = ["One", "Two", "Three", "Plain"].map(|name| id_of(&shared, name));
        let blocks: [&'static str; 4] = ids.each_ref().map(|id| {
            let id = format!("dictation-voice-command-does-{id}");
            &*Box::leak(id.into_boxed_str())
        });
        let draw = |cx: &mut VisualTestContext| {
            testing::follow(&shared, cx);
            testing::draw(cx);
            blocks.map(|id| cx.debug_bounds(id).expect(id))
        };
        let missing = || {
            shared.read_snapshot(|s| s.voice_commands.iter().filter(|c| c.action_missing).count())
        };

        let before = draw(cx);
        assert_eq!(cx.debug_bounds(ACTION_GONE), None, "each action exists");

        ask(ACTION_REMOVE, json!({ "action": gone }), cx);
        wait_for("the lost action", || missing() == Some(2));
        let after = draw(cx);
        let text = |name: &str, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let row = rows(cx).into_iter().find(|row| row.command.name == name);
                does_line(&toolcrab_ui::i18n::locale(), &row.unwrap(), &offered(cx)).text
            })
        };
        let said = text("One", cx);
        let whole = cx.update(|_, cx| failure_height(&said, 160.0, cx));
        for (n, block) in after.iter().enumerate().take(2) {
            assert_eq!(block.size, gpui::size(px(160.0), px(whole)), "{n}");
        }
        assert!(after[0].bottom() <= after[1].top(), "both show");
        let line = cx.debug_bounds(ACTION_GONE).unwrap();
        assert_eq!(line, after[1], "the last one drawn fills its block");
        for n in [2, 3] {
            assert_eq!(after[n].size, before[n].size, "muted as before");
        }

        let args = json!({ "id": ids[0], "name": "Renamed" });
        ask(VOICE_COMMAND_UPDATE, args, cx);
        wait_for("the new name", || {
            shared.read_snapshot(|s| s.voice_commands.iter().any(|c| c.command.name == "Renamed"))
                == Some(true)
        });
        assert_eq!(draw(cx), after, "the id goes by the command, not its name");
        assert_eq!(text("Renamed", cx), said);
    }

    fn phrases_of(shared: &Shared, name: &str) -> Vec<String> {
        let phrases = |s: &crate::service::Snapshot| {
            let mut rows = s.voice_commands.iter();
            rows.find(|row| row.command.name == name)
                .map(|row| row.command.phrases.clone())
        };
        shared.read_snapshot(phrases).flatten().unwrap_or_default()
    }

    fn id_of(shared: &Shared, name: &str) -> String {
        shared
            .read_snapshot(|s| {
                let mut rows = s.voice_commands.iter();
                rows.find(|row| row.command.name == name)
                    .map(|row| row.command.id.clone())
            })
            .flatten()
            .unwrap()
    }

    const ABC: [&str; 3] = ["call one a", "call one b", "call one c"];
    const REMOVE: [&str; 3] = [
        "dictation-voice-phrase-remove-call one a",
        "dictation-voice-phrase-remove-call one b",
        "dictation-voice-phrase-remove-call one c",
    ];
    const DELETE_MINE: &str = "dictation-voice-command-delete-Mine";
    const DELETE_OTHER: &str = "dictation-voice-command-delete-Other";

    #[gpui::test]
    fn a_phrase_removed_while_another_goes_does_not_come_back(cx: &mut TestAppContext) {
        let mine: [(&str, &[&str]); 1] = [("Mine", &ABC)];
        let (shared, form, cx) = listed("ui-voice-two", &mine, &[], cx);

        let gate = hold(&shared);
        testing::click(REMOVE[0], cx);
        assert!(form.read_with(cx, |form, _| form.aside.under_way()));
        testing::click(REMOVE[1], cx);
        testing::click(DELETE_MINE, cx);
        drop(gate);
        cx.run_until_parked();
        assert_eq!(phrases_of(&shared, "Mine"), ABC[1..], "only the first");

        testing::click(REMOVE[1], cx);
        cx.run_until_parked();
        assert_eq!(phrases_of(&shared, "Mine"), ABC[2..], "a stays away");
        testing::draw(cx);
        assert!(cx.debug_bounds(REMOVE[2]).is_none(), "the last one stays");
        assert_eq!(form.read_with(cx, |form, _| form.aside_error.clone()), None);
    }

    #[gpui::test]
    fn two_removes_before_the_next_draw_send_one(cx: &mut TestAppContext) {
        let mine: [(&str, &[&str]); 1] = [("Mine", &ABC)];
        let (shared, form, cx) = listed("ui-voice-undrawn", &mine, &[], cx);
        let id = id_of(&shared, "Mine");
        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                form.remove_phrase(Of::Own(id.clone()), ABC[0], cx);
                form.remove_phrase(Of::Own(id.clone()), ABC[1], cx);
                form.delete(&id, window, cx);
            });
        });
        cx.run_until_parked();
        assert_eq!(phrases_of(&shared, "Mine"), ABC[1..]);
    }

    #[gpui::test]
    fn a_remove_does_not_drop_the_phrase_being_added(cx: &mut TestAppContext) {
        let mine: [(&str, &[&str]); 1] = [("Mine", &ABC[..2])];
        let (shared, form, cx) = listed("ui-voice-add-remove", &mine, &[], cx);
        let of = Of::Own(id_of(&shared, "Mine"));
        for phrase in ["call one c", "call one d"] {
            let before = phrases_of(&shared, "Mine");
            let gate = hold(&shared);
            cx.update(|window, cx| {
                form.update(cx, |form, cx| {
                    form.show(Some(Open::Phrase(of.clone())), window, cx);
                    let input = form.input.clone();
                    input.update(cx, |input, cx| input.set_value(phrase, window, cx));
                    form.add(window, cx);
                    assert!(form.under_way());
                });
            });
            testing::click(REMOVE[0], cx);
            drop(gate);
            cx.run_until_parked();
            let all = [before, vec![phrase.to_string()]].concat();
            assert_eq!(phrases_of(&shared, "Mine"), all, "{phrase}");
            let open = form.read_with(cx, |form, _| form.open.clone());
            assert_eq!(open, None, "added");
        }
        testing::click(REMOVE[0], cx);
        cx.run_until_parked();
        let left = ["call one b", "call one c", "call one d"];
        assert_eq!(phrases_of(&shared, "Mine"), left);
    }

    #[gpui::test]
    fn a_phrase_is_not_added_while_another_goes(cx: &mut TestAppContext) {
        let mine: [(&str, &[&str]); 1] = [("Mine", &ABC[..2])];
        let (shared, form, cx) = listed("ui-voice-remove-add", &mine, &[], cx);
        let of = Of::Own(id_of(&shared, "Mine"));
        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                form.show(Some(Open::Phrase(of)), window, cx);
                let input = form.input.clone();
                input.update(cx, |input, cx| input.set_value(ABC[2], window, cx));
            });
        });
        let gate = hold(&shared);
        testing::click(REMOVE[0], cx);
        press("enter", cx);
        drop(gate);
        cx.run_until_parked();
        assert_eq!(phrases_of(&shared, "Mine"), ABC[1..2]);
        let typed = form.read_with(cx, |form, cx| form.input.read(cx).value().to_string());
        assert_eq!(typed, ABC[2], "still there to add");

        press("enter", cx);
        cx.run_until_parked();
        assert_eq!(phrases_of(&shared, "Mine"), ABC[1..], "a stays away");
    }

    #[gpui::test]
    fn a_remove_goes_by_the_list_as_it_is_at_the_click(cx: &mut TestAppContext) {
        let mine: [(&str, &[&str]); 1] = [("Mine", &ABC[..2])];
        let (shared, form, cx) = listed("ui-voice-now", &mine, &[], cx);
        let id = id_of(&shared, "Mine");
        testing::draw(cx);
        let elsewhere = phrases_command(&id, &ABC.map(String::from));
        cx.update(|_, cx| toolcrab_ui::host::ask(elsewhere, cx))
            .unwrap();
        wait_for("the phrase", || phrases_of(&shared, "Mine") == ABC);
        testing::follow(&shared, cx);
        let mut remove = |id: &str, phrase: &str| {
            let of = Of::Own(id.into());
            form.update(cx, |form, cx| form.remove_phrase(of, phrase, cx));
            cx.run_until_parked();
            assert_eq!(form.read_with(cx, |form, _| form.aside_error.clone()), None);
            phrases_of(&shared, "Mine")
        };
        assert_eq!(remove(&id, ABC[0]), ABC[1..], "c was added elsewhere");
        assert_eq!(remove(&id, ABC[0]), ABC[1..], "gone already");
        assert_eq!(remove("gone", ABC[1]), ABC[1..], "no such command");
        assert_eq!(remove(&id, ABC[1]), ABC[2..]);
        assert_eq!(remove(&id, ABC[2]), ABC[2..], "the last one stays");
    }

    #[gpui::test]
    fn a_double_click_removes_one_phrase_or_command(cx: &mut TestAppContext) {
        let mine: [(&str, &[&str]); 2] = [("Mine", &ABC), ("Other", &["greet them"])];
        let double = |button: &'static str, cx: &mut VisualTestContext| {
            let at = testing::middle(button, cx);
            for click_count in [1, 2] {
                testing::click_at(at, click_count, cx);
                cx.run_until_parked();
                testing::draw(cx);
            }
        };
        for (n, button) in REMOVE.into_iter().enumerate() {
            let mut left = ABC.to_vec();
            left.remove(n);
            let (shared, _, cx) = listed(&format!("ui-voice-own-{n}"), &mine, &[], cx);
            double(button, cx);
            assert_eq!(phrases_of(&shared, "Mine"), left);

            let (shared, _, cx) = listed(&format!("ui-voice-stop-{n}"), &[], &ABC, cx);
            double(button, cx);
            let own = shared.read_snapshot(|s| {
                let phrases = s.voice_phrases.iter().map(|p| p.phrase.clone());
                phrases.collect::<Vec<_>>()
            });
            assert_eq!(own.unwrap(), left);
        }
        for (button, left) in [(DELETE_MINE, "Other"), (DELETE_OTHER, "Mine")] {
            let (shared, _, cx) = listed(&format!("ui-voice-trash-{left}"), &mine, &[], cx);
            double(button, cx);
            let names = shared.read_snapshot(|s| {
                let names = s.voice_commands.iter().map(|row| row.command.name.clone());
                names.collect::<Vec<_>>()
            });
            assert_eq!(names.unwrap(), [left]);
        }
    }

    /// Clicks 2 and 3 of a row begun elsewhere, then a row of three; whether each one acts.
    const ROW: [(usize, bool); 5] = [(2, false), (3, false), (1, true), (2, false), (3, false)];

    /// Clicks [`ROW`] on `button`, which sends the form to a host that refuses: only click 1 sends.
    fn sends_once(button: &'static str, form: &Entity<Form>, cx: &mut VisualTestContext) {
        for (click_count, acts) in ROW {
            form.update(cx, |form, _| form.error = None);
            testing::click_at(testing::middle(button, cx), click_count, cx);
            cx.run_until_parked();
            let sent = form.read_with(cx, |form, _| {
                assert!(form.open.is_some(), "{button}: a refused form stays");
                matches!(form.error, Some((Field::Form, _)))
            });
            assert_eq!(sent, acts, "{button}: click {click_count}");
        }
    }

    /// Clicks [`ROW`] on the place of `button`: only click 1 turns the open form from `before`
    /// into `after`.
    fn turns_once(
        button: &'static str,
        [before, after]: [Option<Open>; 2],
        form: &Entity<Form>,
        cx: &mut VisualTestContext,
    ) {
        let at = testing::middle(button, cx);
        let mut expected = before;
        for (click_count, acts) in ROW {
            if acts {
                expected = after.clone();
            }
            testing::click_at(at, click_count, cx);
            cx.run_until_parked();
            let open = form.read_with(cx, |form, _| form.open.clone());
            assert_eq!(open, expected, "{button}: click {click_count}");
        }
    }

    #[gpui::test]
    fn a_double_click_on_a_button_of_the_phrase_form_counts_once(cx: &mut TestAppContext) {
        let mine: [(&str, &[&str]); 1] = [("Mine", &ABC[..1])];
        let (shared, form, cx) = listed("ui-voice-row-phrase", &mine, &[], cx);
        let open = Some(Open::Phrase(Of::Own(id_of(&shared, "Mine"))));
        let phrases = cx.update(|window, cx| {
            cx.set_global(quiet_host());
            form.update(cx, |form, cx| {
                form.show(open.clone(), window, cx);
                let input = form.input.clone();
                input.update(cx, |input, cx| input.set_value(ABC[1], window, cx));
            });
            FakePhrases::install(cx)
        });
        sends_once("dictation-voice-phrase-add", &form, cx);

        for (click_count, acts) in ROW {
            let at = testing::middle("dictation-voice-phrase-say", cx);
            testing::click_at(at, click_count, cx);
            let expected: &[&str] = if acts { &["start 1"] } else { &[] };
            assert_eq!(phrases.calls(), expected, "microphone: click {click_count}");
        }
        turns_once("dictation-voice-phrase-cancel", [open, None], &form, cx);
    }

    #[gpui::test]
    fn a_double_click_on_a_button_of_the_command_form_counts_once(cx: &mut TestAppContext) {
        let Shown { form, cx } = Shown::new(cx);
        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                for (field, text) in [(&form.name, "Greet"), (&form.first, "greet them")] {
                    field.update(cx, |input, cx| input.set_value(text, window, cx));
                }
                form.text
                    .update(cx, |input, cx| input.set_value("Hello", window, cx));
            });
        });
        sends_once("dictation-voice-command-save", &form, cx);

        let [insert, stop] = BUTTONS;
        for ((from, _), (to, button)) in [(insert, stop), (stop, insert)] {
            for (click_count, acts) in ROW {
                form.update(cx, |form, _| form.kind = from);
                testing::click_at(testing::middle(button, cx), click_count, cx);
                let kind = form.read_with(cx, |form, _| form.kind);
                let expected = if acts { to } else { from };
                assert_eq!(kind, expected, "{button}: click {click_count}");
            }
        }

        for (click_count, acts) in ROW {
            form.update(cx, |form, _| {
                form.kind = Kind::Stop;
                form.ending = Ending::Paste;
            });
            let menu = testing::middle("dictation-voice-command-ending", cx);
            testing::click_at(menu, 1, cx);
            cx.run_until_parked();
            testing::click_at(menu + point(px(0.0), px(32.0)), click_count, cx);
            cx.run_until_parked();
            let ending = form.read_with(cx, |form, _| form.ending);
            let expected = if acts { Ending::AsSet } else { Ending::Paste };
            assert_eq!(ending, expected, "a choice: click {click_count}");
        }
        let new = Some(Open::New);
        turns_once("dictation-voice-command-cancel", [new, None], &form, cx);
    }

    #[gpui::test]
    fn a_double_click_on_a_choice_leaves_its_menu_open(cx: &mut TestAppContext) {
        let Shown { form, cx } = Shown::new(cx);
        for (row, opens) in [
            (&[2, 3][..], false),
            (&[1, 2], true),
            (&[1, 2, 3], true),
            (&[1, 2, 1, 2], false),
        ] {
            form.update(cx, |form, cx| {
                form.kind = Kind::Stop;
                form.ending = Ending::Paste;
                cx.notify();
            });
            cx.run_until_parked();
            let button = testing::middle("dictation-voice-command-ending", cx);
            for &click_count in row {
                testing::click_at(button, click_count, cx);
                cx.run_until_parked();
            }
            testing::click_at(button + point(px(0.0), px(32.0)), 1, cx);
            cx.run_until_parked();
            let ending = form.read_with(cx, |form, _| form.ending);
            let expected = if opens { Ending::AsSet } else { Ending::Paste };
            assert_eq!(ending, expected, "the first line after clicks {row:?}");
        }
    }

    #[gpui::test]
    fn a_double_click_on_what_opens_a_form_opens_it_once(cx: &mut TestAppContext) {
        let mine: [(&str, &[&str]); 1] = [("Mine", &ABC[..1])];
        let (shared, form, cx) = listed("ui-voice-row-open", &mine, &[], cx);
        for (button, open) in [
            (
                "dictation-voice-command-edit-Mine",
                Open::Edit(id_of(&shared, "Mine")),
            ),
            (
                "dictation-voice-phrase-open-0",
                Open::Phrase(Of::Builtin(voice::Command::ALL[0])),
            ),
            ("dictation-voice-command-add", Open::New),
        ] {
            turns_once(button, [None, Some(open)], &form, cx);
            cx.update(|window, cx| form.update(cx, |form, cx| form.show(None, window, cx)));
        }
    }

    #[gpui::test]
    fn no_other_form_opens_while_one_is_sent(cx: &mut TestAppContext) {
        const ADD_COMMAND: &str = "dictation-voice-command-add";
        const EDIT_MINE: &str = "dictation-voice-command-edit-Mine";
        const EDIT_OTHER: &str = "dictation-voice-command-edit-Other";
        const TO_BUILT_IN: &str = "dictation-voice-phrase-open-0";
        let mine: [(&str, &[&str]); 2] = [("Mine", &ABC[..1]), ("Other", &["greet them"])];
        let (shared, form, cx) = listed("ui-voice-openers", &mine, &[], cx);
        let to = |n: usize| -> &'static str {
            format!(
                "dictation-voice-phrase-open-{}",
                voice::Command::ALL.len() + n
            )
            .leak()
        };
        let (to_mine, to_other) = (to(0), to(1));
        let own = |name: &str| Of::Own(id_of(&shared, name));
        let phrase_of_mine = Some(Open::Phrase(own("Mine")));
        let opens = [
            (
                TO_BUILT_IN,
                Open::Phrase(Of::Builtin(voice::Command::ALL[0])),
            ),
            (to_other, Open::Phrase(own("Other"))),
            (EDIT_MINE, Open::Edit(id_of(&shared, "Mine"))),
            (EDIT_OTHER, Open::Edit(id_of(&shared, "Other"))),
            (ADD_COMMAND, Open::New),
            (to_mine, phrase_of_mine.clone().unwrap()),
        ];
        let state = |cx: &mut VisualTestContext| {
            form.read_with(cx, |form, cx| {
                let typed = form.input.read(cx).value().to_string();
                (form.open.clone(), typed, form.error.clone())
            })
        };
        let idle = testing::fill(ADD_COMMAND, cx);
        let works = cx.update(|_, cx| cx.remove_global::<Host>());
        let full = Host {
            ask: |_, _| Err(CommandError::new(ErrorCode::Failed, "disk full")),
            ..quiet_host()
        };
        cx.update(|_, cx| cx.set_global(full));
        testing::click(to_mine, cx);
        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                let input = form.input.clone();
                input.update(cx, |input, cx| input.set_value(ABC[1], window, cx));
            });
        });
        let sent = (phrase_of_mine, ABC[1].to_string(), None);
        let try_all = |cx: &mut VisualTestContext| {
            press("enter", cx);
            assert!(form.read_with(cx, |form, _| form.sending.under_way()));
            assert_ne!(testing::fill(ADD_COMMAND, cx), idle, "looks disabled");
            for (button, _) in &opens {
                testing::click(button, cx);
                assert_eq!(state(cx), sent, "{button}");
            }
        };

        try_all(cx);
        cx.run_until_parked();
        let failed = t!("dictation.refusal.failed");
        let refused = (sent.0.clone(), sent.1.clone(), Some((Field::Form, failed)));
        assert_eq!(state(cx), refused, "stays with its text and its refusal");
        assert_eq!(testing::fill(ADD_COMMAND, cx), idle);

        cx.update(|_, cx| cx.set_global(works));
        let gate = hold(&shared);
        try_all(cx);
        drop(gate);
        cx.run_until_parked();
        assert_eq!(state(cx), (None, String::new(), None));
        assert_eq!(phrases_of(&shared, "Mine"), ABC[..2], "added once");
        for (button, open) in &opens {
            testing::click(button, cx);
            assert_eq!(state(cx).0.as_ref(), Some(open), "{button}: opens again");
        }
        let at = testing::middle(EDIT_OTHER, cx);
        testing::click_at(at, 2, cx);
        assert_eq!(
            state(cx).0.as_ref(),
            Some(&opens[5].1),
            "a second click opens nothing"
        );
    }

    #[gpui::test]
    fn an_opener_works_after_a_refusal(cx: &mut TestAppContext) {
        let mine: [(&str, &[&str]); 1] = [("Mine", &ABC[..1])];
        let (_, form, cx) = listed("ui-voice-reopen", &mine, &[], cx);
        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                form.show(Some(Open::New), window, cx);
                form.send(phrases_command("gone", &["one two".into()]), window, cx);
            });
        });
        cx.run_until_parked();
        assert!(form.read_with(cx, |form, _| form.error.is_some()));
        testing::click("dictation-voice-phrase-open-0", cx);
        form.read_with(cx, |form, _| {
            let open = Open::Phrase(Of::Builtin(voice::Command::ALL[0]));
            assert_eq!((&form.open, &form.error), (&Some(open), &None));
        });
    }

    #[gpui::test]
    fn a_form_whose_command_goes_while_it_is_sent_still_says_why(cx: &mut TestAppContext) {
        let mine: [(&str, &[&str]); 1] = [("Mine", &ABC[..1])];
        let (shared, form, cx) = listed("ui-voice-gone", &mine, &[], cx);
        let id = id_of(&shared, "Mine");
        let gate = hold(&shared);
        cx.update(|window, cx| {
            let remove = Command::new(VOICE_COMMAND_REMOVE, json!({ "id": id }));
            toolcrab_ui::host::ask(remove, cx).unwrap();
            form.update(cx, |form, cx| {
                form.show(Some(Open::Edit(id.clone())), window, cx);
                let name = form.name.clone();
                name.update(cx, |input, cx| input.set_value("Typed", window, cx));
                form.save(window, cx);
                assert!(form.sending.under_way());
            });
        });
        drop(gate);
        wait_for("the remove", || {
            shared.read_snapshot(|s| s.voice_commands.len()) == Some(0)
        });
        testing::follow(&shared, cx);
        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                assert_eq!(form.gone(cx).as_ref(), Some(&id));
                form.show(None, window, cx);
                assert!(form.open.is_some(), "waits for its answer");
            });
        });
        cx.run_until_parked();
        let unknown = voice::CommandError::Unknown(id.clone());
        let reason = voice_command_refusal(&toolcrab_ui::i18n::locale(), &unknown);
        form.read_with(cx, |form, _| {
            assert_eq!(form.open, None);
            assert_eq!(form.aside_error, Some((Of::Own(id), reason)));
        });
        testing::draw(cx);
        assert!(cx.debug_bounds(ASIDE).is_some());
    }
}
