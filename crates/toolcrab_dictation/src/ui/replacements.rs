//! The replacements row of the settings page: one line per pair "heard → written" with its
//! remove button (in a scrolling box once there are many), then the fields of a new pair
//! with Add and the reason a pair was refused. Adding a `heard` that is listed (any case)
//! gives its line the new pair.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use gpui_component::button::Button;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::setting::RenderOptions;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_ui::paging::{self, Paging};
use toolcrab_ui::scroll::ChainScroll as _;
use toolcrab_ui::{Lucide, host, icon_button, t};

use super::contract::DictationUi;
use super::logic::{replacement_label, replacement_to_add};
use crate::commands::{REPLACEMENT_ADD, REPLACEMENT_REMOVE};
use crate::service::replacements;

/// About eight rows of a list.
const LIST_MAX_HEIGHT: f32 = 220.0;
/// The user's pairs up to this many show without the scrolling box.
const MINE_UNBOXED: usize = 6;

/// The fields of a new pair, made on the first draw: an input needs the window.
struct Form {
    heard: Entity<InputState>,
    written: Entity<InputState>,
    /// The placeholders as last set, set again when the language changes.
    placeholders: [String; 2],
    /// Why the last Add was refused.
    error: Option<String>,
    /// How many of the pairs are drawn.
    paging: Paging,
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
            paging: Paging::default(),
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
                let at = cx
                    .try_global::<DictationUi>()
                    .map(|ui| replacements::place(&ui.0.read(cx).replacements, &entry.heard));
                let args = json!({ "heard": entry.heard, "written": entry.written });
                if host::dispatch(Command::new(REPLACEMENT_ADD, args), cx) {
                    if let Some(at) = at {
                        self.paging.reveal(at);
                    }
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
    let paging = form.read(cx).paging;
    let theme = cx.theme();
    let drawn = &list[..paging.visible(list.len())];
    let lines = drawn.iter().enumerate().map(|(i, entry)| {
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
    let danger = theme.danger;
    let paging_form = form.clone();
    let more = paging.has_more(list.len()).then(|| {
        paging::show_more("dictation-replacements-more", move |_, _, cx| {
            paging_form.update(cx, |form, cx| {
                form.paging.more();
                cx.notify();
            });
        })
        .into_any_element()
    });
    let lines: Vec<AnyElement> = lines
        .map(IntoElement::into_any_element)
        .chain(more)
        .collect();
    let lines = if lines.len() > MINE_UNBOXED {
        vec![bounded(lines, cx)]
    } else {
        lines
    };
    v_flex()
        .w_full()
        .gap_1()
        .children(lines)
        .child(add)
        .when_some(state.error.clone(), |block, error| {
            block.child(div().text_xs().text_color(danger).child(error))
        })
        .into_any_element()
}

/// A box of rows that scrolls by itself past `LIST_MAX_HEIGHT`, so the page keeps its height.
fn bounded(rows: Vec<AnyElement>, cx: &App) -> AnyElement {
    div()
        .w_full()
        .border_1()
        .border_color(cx.theme().border)
        .rounded(cx.theme().radius)
        .child(
            v_flex()
                .w_full()
                .max_h(px(LIST_MAX_HEIGHT))
                .gap_1()
                .px_2()
                .py_1()
                .children(rows)
                .id("dictation-replacement-list")
                .overflow_y_chained()
                .scrollbar(),
        )
        .into_any_element()
}
