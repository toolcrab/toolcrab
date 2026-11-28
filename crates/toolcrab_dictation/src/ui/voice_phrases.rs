//! The "What to say" row of the settings page: per voice command its name, the main built-in
//! phrase of each chosen language, the user's own phrases each with its remove button and, at
//! the edge, "Add phrase", which the phrases never cover: they wrap to more lines in the width
//! left. It opens a form for a new phrase under that command's line. Its
//! microphone button fills the field with what the speech model hears (`Probe`), as the model
//! spells it.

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
use toolcrab_ui::{Lucide, host, icon_button, t, tooltip};

use super::contract::DictationUi;
use super::logic::{MicButton, mic_button, probe_result, voice_phrase_to_add, voice_rows};
use super::section::refusal_text;
use crate::commands::{
    PROBE_CANCEL, PROBE_START, PROBE_STOP, VOICE_PHRASE_ADD, VOICE_PHRASE_REMOVE,
};
use crate::service::voice;
use crate::service::{Probe, UserPhrase};

/// The form of a new phrase, made on the first draw: an input needs the window.
struct Form {
    /// The command whose form is open; one at a time.
    open: Option<voice::Command>,
    input: Entity<InputState>,
    /// The placeholder as last set, set again when the language changes.
    placeholder: String,
    /// Why the last Add was refused, or why the probe heard nothing.
    error: Option<String>,
    /// The `Probe::seq` whose end the form took or that is older than the form's opening.
    taken: u64,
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
            events.push(cx.observe_in(&model, window, |form, _, window, cx| {
                form.take_probe(window, cx);
                cx.notify();
            }));
        }
        Self {
            open: None,
            input,
            placeholder,
            error: None,
            taken: probe_view(cx).1.map_or(0, |p| p.seq),
            _events: events,
        }
    }

    /// Puts what the probe heard in the field and checks it as Add would, or says why nothing
    /// came; each probe once.
    fn take_probe(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(command) = self.open else { return };
        let (_, probe) = probe_view(cx);
        let Some((seq, result)) = probe_result(probe.as_ref(), self.taken) else {
            return;
        };
        self.taken = seq;
        self.error = match result {
            Ok(text) => {
                self.input
                    .update(cx, |input, cx| input.set_value(text.clone(), window, cx));
                let locale = toolcrab_ui::i18n::locale();
                voice_phrase_to_add(&locale, &own(cx), command, &text).err()
            }
            Err(reason) => Some(reason),
        };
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
            self.error = Some(refusal_text(running));
        }
        cx.notify();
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

    /// Opens the form of `command` empty, or closes it with `None`; a probe of the form before
    /// is dropped either way.
    fn show(
        &mut self,
        command: Option<voice::Command>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let (_, Some(probe)) = probe_view(cx) {
            self.taken = self.taken.max(probe.seq);
            host::dispatch(Command::new(PROBE_CANCEL, json!({})), cx);
        }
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
    let (mic, _) = probe_view(cx);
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
                    .min_w_0()
                    .gap_1()
                    .pl_2()
                    .items_center()
                    .border_1()
                    .border_color(border)
                    .rounded(radius)
                    .child(div().min_w_0().child(phrase))
                    .child(
                        icon_button(
                            ("dictation-voice-phrase-remove", chip),
                            Lucide::X,
                            t!("settings.dictation.voice_phrase_remove"),
                        )
                        .flex_none()
                        .on_click(move |_, _, cx| {
                            host::dispatch(Command::new(VOICE_PHRASE_REMOVE, args.clone()), cx);
                        }),
                    )
                    .into_any_element()
            })
            .collect();
        let last = row.builtin.len().saturating_sub(1);
        // One item per phrase, so the line breaks between phrases; one too long wraps itself.
        let said = row.builtin.into_iter().enumerate().map(|(n, phrase)| {
            let phrase = if n < last {
                format!("{phrase} ·")
            } else {
                phrase.to_string()
            };
            div().min_w_0().text_color(muted).child(phrase)
        });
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
                    .children(said)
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
            let (adding, closing, hearing) = (form.clone(), form.clone(), form.clone());
            let listen = (mic != MicButton::Hidden).then(|| {
                let (icon, tip) = match mic {
                    MicButton::Listening => (
                        Lucide::CircleStop,
                        t!("settings.dictation.voice_phrase_listening"),
                    ),
                    MicButton::Decoding => {
                        (Lucide::Mic, t!("settings.dictation.voice_phrase_decoding"))
                    }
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
            });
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
                                .children(listen)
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
