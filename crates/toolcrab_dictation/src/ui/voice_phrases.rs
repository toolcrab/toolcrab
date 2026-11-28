//! The "What to say" row of the settings page: per voice command its name, the main built-in
//! phrase of each chosen language, the user's own phrases each with its remove button and, at
//! the edge, "Add phrase", which opens a form for a new phrase under that command's line.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, IntoElement, ParentElement, Styled, Subscription,
    Window, div,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_ui::{Lucide, host, icon_button, t};

use super::contract::DictationUi;
use super::logic::{voice_phrase_to_add, voice_rows};
use crate::commands::{VOICE_PHRASE_ADD, VOICE_PHRASE_REMOVE};
use crate::service::UserPhrase;
use crate::service::voice;

/// The form of a new phrase, made on the first draw: an input needs the window.
struct Form {
    /// The command whose form is open; one at a time.
    open: Option<voice::Command>,
    input: Entity<InputState>,
    /// The placeholder as last set, set again when the language changes.
    placeholder: String,
    /// Why the last Add was refused.
    error: Option<String>,
    _events: Vec<Subscription>,
}

fn placeholder() -> String {
    t!("settings.dictation.voice_phrase_placeholder")
}

/// The user's phrases as the service lists them now.
fn own(cx: &App) -> Vec<UserPhrase> {
    cx.try_global::<DictationUi>()
        .map(|ui| ui.0.read(cx).voice_phrases.to_vec())
        .unwrap_or_default()
}

impl Form {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = placeholder();
        let text = placeholder.clone();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(text));
        let mut events =
            vec![
                cx.subscribe_in(&input, window, |form, _, event: &InputEvent, window, cx| {
                    match event {
                        InputEvent::PressEnter { .. } => form.add(window, cx),
                        InputEvent::Change if form.error.is_some() => {
                            form.error = None;
                            cx.notify();
                        }
                        _ => {}
                    }
                }),
            ];
        if let Some(ui) = cx.try_global::<DictationUi>() {
            let model = ui.0.clone();
            events.push(cx.observe(&model, |_, _, cx| cx.notify()));
        }
        Self {
            open: None,
            input,
            placeholder,
            error: None,
            _events: events,
        }
    }

    fn follow_language(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = placeholder();
        if self.placeholder == now {
            return;
        }
        self.placeholder = now.clone();
        self.input
            .update(cx, |input, cx| input.set_placeholder(now, window, cx));
    }

    /// Opens the form of `command` empty, or closes it with `None`.
    fn show(
        &mut self,
        command: Option<voice::Command>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open = command;
        self.error = None;
        self.input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            if command.is_some() {
                input.focus(window, cx);
            }
        });
        cx.notify();
    }

    /// Sends the typed phrase and closes the form; a refused phrase stays with its reason.
    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(command) = self.open else {
            return;
        };
        let phrase = self.input.read(cx).value().to_string();
        let locale = toolcrab_ui::i18n::locale();
        match voice_phrase_to_add(&locale, &own(cx), command, &phrase) {
            Ok(entry) => {
                let args = json!({ "command": command.key(), "phrase": entry.phrase });
                if host::dispatch(Command::new(VOICE_PHRASE_ADD, args), cx) {
                    self.show(None, window, cx);
                } else {
                    self.error = Some(t!("dictation.section.not_running"));
                }
            }
            Err(reason) => self.error = Some(reason),
        }
        cx.notify();
    }
}

/// The row's control for the languages `chosen`; it follows the service's list.
pub fn render(chosen: &[String], window: &mut Window, cx: &mut App) -> AnyElement {
    let form = window.use_keyed_state("dictation-voice-phrases", cx, Form::new);
    form.update(cx, |form, cx| form.follow_language(window, cx));
    let rows = voice_rows(chosen, &own(cx));
    let (muted, border, radius, danger) = {
        let theme = cx.theme();
        (
            theme.muted_foreground,
            theme.border,
            theme.radius,
            theme.danger,
        )
    };
    let state = form.read(cx);
    let mut chip = 0usize;
    let lines = rows.into_iter().enumerate().map(|(i, row)| {
        let command = row.command;
        let chips: Vec<AnyElement> = row
            .own
            .into_iter()
            .map(|phrase| {
                chip += 1;
                let args = json!({ "command": command.key(), "phrase": phrase });
                h_flex()
                    .flex_none()
                    .gap_1()
                    .pl_2()
                    .items_center()
                    .border_1()
                    .border_color(border)
                    .rounded(radius)
                    .child(phrase)
                    .child(
                        icon_button(
                            ("dictation-voice-phrase-remove", chip),
                            Lucide::X,
                            t!("settings.dictation.voice_phrase_remove"),
                        )
                        .on_click(move |_, _, cx| {
                            host::dispatch(Command::new(VOICE_PHRASE_REMOVE, args.clone()), cx);
                        }),
                    )
                    .into_any_element()
            })
            .collect();
        let opening = form.clone();
        let line = h_flex()
            .w_full()
            .gap_3()
            .items_start()
            .child(div().w_40().flex_none().child(row.name))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .flex_wrap()
                    .gap_x_2()
                    .gap_y_1()
                    .items_center()
                    .when(!row.builtin.is_empty(), |said| {
                        said.child(div().text_color(muted).child(row.builtin.join(" · ")))
                    })
                    .children(chips),
            )
            .child(
                Button::new(("dictation-voice-phrase-open", i))
                    .small()
                    .ghost()
                    .flex_none()
                    .icon(Lucide::Plus)
                    .label(t!("settings.dictation.voice_phrase_add"))
                    .on_click(move |_, window, cx| {
                        opening.update(cx, |form, cx| form.show(Some(command), window, cx));
                    }),
            );
        let open = (state.open == Some(command)).then(|| {
            let (adding, closing) = (form.clone(), form.clone());
            h_flex()
                .w_full()
                .gap_3()
                .items_start()
                .child(div().w_40().flex_none())
                .child(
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
                                            closing
                                                .update(cx, |form, cx| form.show(None, window, cx));
                                        }),
                                ),
                        )
                        .when_some(state.error.clone(), |block, error| {
                            block.child(div().text_xs().text_color(danger).child(error))
                        }),
                )
        });
        v_flex()
            .w_full()
            .gap_1()
            .child(line)
            .children(open)
            .into_any_element()
    });
    let lines: Vec<AnyElement> = lines.collect();
    v_flex()
        .w_full()
        .gap_2()
        .text_sm()
        .children(lines)
        .into_any_element()
}
