//! The replacements row of the settings page: one line per pair "heard → written" with its
//! remove button, then the fields of a new pair with Add and the reason a pair was refused.
//! Adding a `heard` that is listed (any case) gives its line the new pair. Below, the row of
//! the built-in pairs (`render_builtin`).

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::setting::RenderOptions;
use gpui_component::switch::Switch;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Icon, Sizable, h_flex, v_flex};
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_ui::settings_page::setting_label;
use toolcrab_ui::{Lucide, host, icon_button, t};

use super::contract::{DictationUi, dictation_settings};
use super::logic::{replacement_label, replacement_to_add};
use crate::commands::{REPLACEMENT_ADD, REPLACEMENT_BUILTIN, REPLACEMENT_REMOVE};
use crate::service::builtin::{self, State};

/// The setting that switches every built-in pair.
pub const BUILTIN_SETTING: &str = "dictation.builtin_replacements";

/// The fields of a new pair, made on the first draw: an input needs the window.
struct Form {
    heard: Entity<InputState>,
    written: Entity<InputState>,
    /// The placeholders as last set, set again when the language changes.
    placeholders: [String; 2],
    /// Why the last Add was refused.
    error: Option<String>,
    _events: Vec<Subscription>,
}

fn placeholders() -> [String; 2] {
    [
        t!("settings.dictation.replacement_heard"),
        t!("settings.dictation.replacement_written"),
    ]
}

impl Form {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholders = placeholders();
        let [heard_text, written_text] = placeholders.clone();
        let heard = cx.new(|cx| InputState::new(window, cx).placeholder(heard_text));
        let written = cx.new(|cx| InputState::new(window, cx).placeholder(written_text));
        let mut events: Vec<Subscription> =
            [&heard, &written]
                .into_iter()
                .map(|field| {
                    cx.subscribe_in(field, window, |form, _, event: &InputEvent, window, cx| {
                        match event {
                            InputEvent::PressEnter { .. } => form.add(window, cx),
                            InputEvent::Change if form.error.is_some() => {
                                form.error = None;
                                cx.notify();
                            }
                            _ => {}
                        }
                    })
                })
                .collect();
        if let Some(ui) = cx.try_global::<DictationUi>() {
            let model = ui.0.clone();
            events.push(cx.observe(&model, |_, _, cx| cx.notify()));
        }
        Self {
            heard,
            written,
            placeholders,
            error: None,
            _events: events,
        }
    }

    fn follow_language(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = placeholders();
        if self.placeholders == now {
            return;
        }
        self.placeholders = now.clone();
        let [heard, written] = now;
        self.heard
            .update(cx, |input, cx| input.set_placeholder(heard, window, cx));
        self.written
            .update(cx, |input, cx| input.set_placeholder(written, window, cx));
    }

    /// Sends the typed pair and empties both fields; a refused pair stays with its reason.
    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let heard = self.heard.read(cx).value().to_string();
        let written = self.written.read(cx).value().to_string();
        let locale = toolcrab_ui::i18n::locale();
        self.error = match replacement_to_add(&locale, &heard, &written) {
            Ok(entry) => {
                let args = json!({ "heard": entry.heard, "written": entry.written });
                if host::dispatch(Command::new(REPLACEMENT_ADD, args), cx) {
                    for field in [&self.heard, &self.written] {
                        field.update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    None
                } else {
                    Some(t!("dictation.section.not_running"))
                }
            }
            Err(reason) => Some(reason),
        };
        cx.notify();
    }
}

/// The row's control; it follows the service's list.
pub fn render(_: &RenderOptions, window: &mut Window, cx: &mut App) -> AnyElement {
    let form = window.use_keyed_state("dictation-replacements", cx, Form::new);
    form.update(cx, |form, cx| form.follow_language(window, cx));
    let list = cx
        .try_global::<DictationUi>()
        .map(|ui| ui.0.read(cx).replacements.clone())
        .unwrap_or_default();
    let theme = cx.theme();
    let lines = list.iter().enumerate().map(|(i, entry)| {
        let label = SharedString::from(replacement_label(entry));
        let full = label.clone();
        let heard = entry.heard.clone();
        h_flex()
            .w_full()
            .min_h_6()
            .gap_2()
            .items_center()
            .child(
                div()
                    .id(("dictation-replacement", i))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .tooltip(move |window, cx| {
                        Tooltip::new(toolcrab_ui::tooltip::text(full.clone())).build(window, cx)
                    })
                    .child(label),
            )
            .child(
                icon_button(
                    ("dictation-replacement-remove", i),
                    Lucide::X,
                    t!("settings.dictation.replacement_remove"),
                )
                .flex_none()
                .on_click(move |_, _, cx| {
                    let args = json!({ "heard": heard });
                    host::dispatch(Command::new(REPLACEMENT_REMOVE, args), cx);
                }),
            )
    });
    let state = form.read(cx);
    let adding = form.clone();
    let add = h_flex()
        .w_full()
        .gap_2()
        .items_center()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(Input::new(&state.heard).small()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(Input::new(&state.written).small()),
        )
        .child(
            Button::new("dictation-replacement-add")
                .small()
                .flex_none()
                .label(t!("settings.dictation.replacement_add"))
                .on_click(move |_, window, cx| {
                    adding.update(cx, |form, cx| form.add(window, cx));
                }),
        );
    v_flex()
        .w_full()
        .gap_1()
        .children(lines)
        .child(add)
        .when_some(state.error.clone(), |block, error| {
            block.child(div().text_xs().text_color(theme.danger).child(error))
        })
        .into_any_element()
}

/// The built-in replacements' control: the switch of them all at the edge and, while it is
/// on, the button that opens the list of pairs, each with its own switch; a pair the user's
/// list overrides shows so instead of a switch.
pub fn render_builtin(_: &RenderOptions, window: &mut Window, cx: &mut App) -> AnyElement {
    let open = window.use_keyed_state("dictation-builtin-open", cx, |_, _| false);
    let on = dictation_settings(cx).builtin_replacements;
    let expanded = on && *open.read(cx);
    let (mine, off) = cx
        .try_global::<DictationUi>()
        .map(|ui| {
            let model = ui.0.read(cx);
            (model.replacements.clone(), model.builtin_off.clone())
        })
        .unwrap_or_default();
    let muted = cx.theme().muted_foreground;
    let toggle = on.then(|| {
        let (icon, label) = if expanded {
            (
                Lucide::ChevronUp,
                t!("settings.dictation.replacement_builtin_hide"),
            )
        } else {
            let count = builtin::all().len();
            (
                Lucide::ChevronDown,
                t!("settings.dictation.replacement_builtin_show", count = count),
            )
        };
        let open = open.clone();
        Button::new("dictation-builtin-toggle")
            .label(label)
            .icon(Icon::from(icon))
            .ghost()
            .small()
            .on_click(move |_, _, cx| {
                open.update(cx, |open, cx| {
                    *open = !*open;
                    cx.notify();
                });
            })
    });
    let header = h_flex()
        .w_full()
        .gap_2()
        .items_center()
        .child(div().flex_1().min_w_0().children(toggle))
        .child(
            Switch::new("dictation-builtin-all")
                .checked(on)
                .accessibility_label(setting_label(BUILTIN_SETTING))
                .on_click(|on, _, cx| host::store(BUILTIN_SETTING, json!(*on), cx)),
        );
    let lines = expanded.then(|| {
        builtin::states(&mine, &off)
            .enumerate()
            .map(|(i, (entry, state))| {
                let label = SharedString::from(replacement_label(entry));
                let full = label.clone();
                let edge = match state {
                    State::Overridden => div()
                        .flex_none()
                        .text_xs()
                        .text_color(muted)
                        .child(t!("settings.dictation.replacement_builtin_overridden"))
                        .into_any_element(),
                    State::On | State::Off => {
                        let heard = entry.heard.clone();
                        Switch::new(("dictation-builtin", i))
                            .small()
                            .checked(state == State::On)
                            .accessibility_label(label.clone())
                            .on_click(move |on, _, cx| {
                                let args = json!({ "heard": heard, "on": *on });
                                host::dispatch(Command::new(REPLACEMENT_BUILTIN, args), cx);
                            })
                            .into_any_element()
                    }
                };
                h_flex()
                    .w_full()
                    .min_h_6()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .id(("dictation-builtin-pair", i))
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .when(state == State::Overridden, |text| text.text_color(muted))
                            .tooltip(move |window, cx| {
                                Tooltip::new(toolcrab_ui::tooltip::text(full.clone()))
                                    .build(window, cx)
                            })
                            .child(label),
                    )
                    .child(edge)
            })
            .collect::<Vec<_>>()
    });
    v_flex()
        .w_full()
        .gap_1()
        .child(header)
        .children(lines.into_iter().flatten())
        .into_any_element()
}
