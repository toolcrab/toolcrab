//! The colour section and the quick-strip button (gpui + gpui-component).
//! Every change goes through a command ([`Dispatch`]); the view reads the shared state.

pub mod contract;
pub mod logic;

use std::cell::Cell;
use std::rc::Rc;

use futures::StreamExt;
use gpui::prelude::*;
use gpui::{AnyView, App, Context, Entity, SharedString, Subscription, Window, canvas, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, IconName, Sizable, h_flex, v_flex};
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_ui::attention::Tone;
use toolcrab_ui::clicks::OnFirstClick;
use toolcrab_ui::failure_line::{failure_height, failure_line};
use toolcrab_ui::feature::Done;
use toolcrab_ui::{
    Lucide, Presentation, QuickItem, QuickShape, Section, host, icon_button, t, tokens,
};

use crate::ColorHandle;
use crate::service::PickState;
use crate::service::color::Rgb;
use crate::service::format::{Format, ParseError, Style, parse, print};
use logic::*;

/// Runs a command in the app; true when it succeeded. The app reports errors itself.
pub type Dispatch = Rc<dyn Fn(Command, &mut App) -> bool>;

/// The section's width before it is first drawn.
const FIRST_WIDTH: f32 = tokens::PANEL_WIDTH - 2.0 * tokens::PANEL_PADDING;

pub const QUICK_ID: &str = "color.pick";

/// The colour state as a GPUI entity, redrawn whenever the service reports a change.
pub struct ColorModel {
    handle: ColorHandle,
}

impl ColorModel {
    /// Creates the model and starts listening for changes. Create it once per app.
    pub fn new(handle: ColorHandle, cx: &mut App) -> Entity<Self> {
        let (sender, mut changes) = futures::channel::mpsc::unbounded::<()>();
        handle.on_change(move || {
            let _ = sender.unbounded_send(());
        });
        let model = cx.new(|_| Self { handle });
        let weak = model.downgrade();
        cx.spawn(async move |cx| {
            while changes.next().await.is_some() {
                if weak.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        })
        .detach();
        model
    }

    pub fn handle(&self) -> &ColorHandle {
        &self.handle
    }

    /// The section's height before its view exists (no hint, white and black compared).
    pub fn wanted_height(&self, cx: &App) -> f32 {
        let shared = self.handle.shared();
        section_height(
            pick_failure_height(&shared.pick_state(), FIRST_WIDTH, cx),
            shared.settings().formats().len(),
            false,
            compared_with(None).len(),
            shared.history().len(),
            FIRST_WIDTH,
        )
    }
}

/// The height of the sentence about a failed `pick` in a section `width` points wide; `None` when
/// there is none.
///
/// Decision record: `docs/adr/0096-section-and-row-layout.md`.
fn pick_failure_height(pick: &PickState, width: f32, cx: &App) -> Option<f32> {
    Some(failure_height(&pick_failure_text(pick)?, width, cx))
}

/// Closes the panels when the pick comes from one (`from`) and starts it once they had time to
/// close, so the loupe never samples them; then tells `done` whether it started.
fn pick_from(from: Presentation, dispatch: Dispatch, done: Done, cx: &mut App) {
    host::close_before(from, crate::PICK, cx);
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(crate::PANEL_CLOSE_DELAY)
            .await;
        cx.update(|cx| {
            let started = dispatch(Command::new(crate::PICK, json!({})), cx);
            done(started, cx);
        });
    })
    .detach();
}

pub fn section(
    model: Entity<ColorModel>,
    dispatch: Dispatch,
    from: Presentation,
    window: &mut Window,
    cx: &mut App,
) -> Section {
    let view = cx.new(|cx| ColorSection::new(model, dispatch, from, window, cx));
    let height_view = view.clone();
    let focus_view = view.clone();
    Section {
        id: crate::ID,
        title_key: toolcrab_ui::key!("color.section.title"),
        icon: Lucide::Pipette.into(),
        view: AnyView::from(view),
        height: Rc::new(move |cx| height_view.read(cx).height(cx)),
        focus: Rc::new(move |window, cx| {
            let input = focus_view.read(cx).input.clone();
            input.update(cx, |state, cx| state.focus(window, cx));
        }),
        preferred_width: None,
    }
}

pub struct ColorSection {
    model: Entity<ColorModel>,
    dispatch: Dispatch,
    from: Presentation,
    input: Entity<InputState>,
    compare: Entity<InputState>,
    /// The inputs' placeholders as last set (colour, compare); set again when the language
    /// changes.
    placeholders: (String, String),
    /// Why the typed colour was not taken.
    hint: Option<ParseError>,
    /// The colour the current one is compared with (`None`: white and black).
    compare_with: Option<Rgb>,
    compare_hint: Option<ParseError>,
    /// The section's width as last drawn.
    width: Rc<Cell<f32>>,
    _subscriptions: Vec<Subscription>,
}

impl ColorSection {
    fn new(
        model: Entity<ColorModel>,
        dispatch: Dispatch,
        from: Presentation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholders = placeholders();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholders.0.clone()));
        let compare = cx.new(|cx| InputState::new(window, cx).placeholder(placeholders.1.clone()));
        let subscriptions = vec![
            cx.observe(&model, |_, _, cx| cx.notify()),
            cx.subscribe(&input, |this, input, event: &InputEvent, cx| match event {
                InputEvent::PressEnter { .. } => {
                    let text = input.read(cx).value().to_string();
                    this.take_typed(&text, cx);
                }
                InputEvent::Change if this.hint.take().is_some() => cx.notify(),
                _ => {}
            }),
            cx.subscribe(&compare, |this, compare, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change | InputEvent::PressEnter { .. }) {
                    let text = compare.read(cx).value().to_string();
                    this.set_compare_text(&text);
                    cx.notify();
                }
            }),
        ];
        Self {
            model,
            dispatch,
            from,
            input,
            compare,
            placeholders,
            hint: None,
            compare_with: None,
            compare_hint: None,
            width: Rc::new(Cell::new(FIRST_WIDTH)),
            _subscriptions: subscriptions,
        }
    }

    fn handle(&self, cx: &App) -> ColorHandle {
        self.model.read(cx).handle().clone()
    }

    fn take_typed(&mut self, text: &str, cx: &mut Context<Self>) {
        match parse(text) {
            Ok(_) => {
                self.hint = None;
                (self.dispatch)(Command::new(crate::SET, json!({ "color": text })), cx);
            }
            Err(error) => self.hint = Some(error),
        }
        cx.notify();
    }

    fn set_compare_text(&mut self, text: &str) {
        if text.trim().is_empty() {
            self.compare_with = None;
            self.compare_hint = None;
            return;
        }
        match parse(text) {
            Ok(color) => {
                self.compare_with = Some(color);
                self.compare_hint = None;
            }
            Err(error) => self.compare_hint = Some(error),
        }
    }

    pub fn height(&self, cx: &App) -> f32 {
        let handle = self.handle(cx);
        let shared = handle.shared();
        let width = self.width.get();
        section_height(
            pick_failure_height(&shared.pick_state(), width, cx),
            shared.settings().formats().len(),
            self.hint.is_some(),
            compared_with(self.compare_with).len() + usize::from(self.compare_hint.is_some()),
            shared.history().len(),
            width,
        )
    }

    fn copy(&self, format: Format, cx: &mut App) {
        (self.dispatch)(
            Command::new(crate::COPY, json!({ "format": format.name() })),
            cx,
        );
    }
}

/// The placeholders of the colour field and the compare field.
fn placeholders() -> (String, String) {
    (
        t!("color.section.input_placeholder"),
        t!("color.contrast.placeholder"),
    )
}

fn swatch(color: Option<Rgb>, size: f32, border: gpui::Hsla) -> gpui::Div {
    let base = div()
        .size(px(size))
        .flex_none()
        .rounded(px(tokens::RADIUS_CONTROL / 2.0))
        .border_1()
        .border_color(border);
    match color {
        Some(color) => base.bg(gpui::rgb(color.to_u32())),
        None => base,
    }
}

impl Render for ColorSection {
    /// Decision record: `docs/adr/0096-section-and-row-layout.md`.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let placeholders = placeholders();
        if placeholders != self.placeholders {
            self.placeholders = placeholders.clone();
            self.input.update(cx, |input, cx| {
                input.set_placeholder(placeholders.0, window, cx)
            });
            self.compare.update(cx, |input, cx| {
                input.set_placeholder(placeholders.1, window, cx)
            });
        }
        let handle = self.handle(cx);
        let shared = handle.shared();
        let current = shared.current();
        let history = shared.history();
        let failure = pick_failure_text(&shared.pick_state())
            .map(|text| failure_line("color-pick-failure", Tone::Error, text, cx));
        let width = self.width.clone();
        let measure = canvas(
            move |bounds, window, _| {
                let measured = f32::from(bounds.size.width);
                if (measured - width.get()).abs() > 0.5 {
                    width.set(measured);
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let theme = cx.theme();
        let (muted, border, mono) = (
            theme.muted_foreground,
            theme.border,
            theme.mono_font_family.clone(),
        );
        let (success, danger) = (theme.success, theme.danger);
        let (success_text, danger_text) = (theme.success_foreground, theme.danger_foreground);
        let row_hover = theme.list_hover;
        let entity = cx.entity();

        let dispatch = self.dispatch.clone();
        let from = self.from;
        let header = h_flex()
            .h(px(HEADER_HEIGHT))
            .gap(px(tokens::GAP))
            .items_center()
            .child(
                Button::new("color-pick")
                    .icon(Lucide::Pipette)
                    .label(t!("color.section.pick"))
                    .primary()
                    .small()
                    .tab_stop(true)
                    .tooltip(toolcrab_ui::tooltip::text(t!("color.section.pick_tooltip")))
                    .debug_selector(|| "color-pick".into())
                    .on_first_click(move |_, _, cx| {
                        pick_from(from, dispatch.clone(), Box::new(|_, _| {}), cx);
                    }),
            )
            .child(swatch(current, HEADER_HEIGHT - 4.0, border))
            .child(
                div()
                    .text_size(px(tokens::TEXT_SMALL))
                    .text_color(muted)
                    .font_family(mono.clone())
                    .child(current.map_or_else(
                        || t!("color.section.no_colour"),
                        |color| print(color, Format::Hex, Style::default()),
                    )),
            );

        let input =
            v_flex()
                .child(Input::new(&self.input).small())
                .children(self.hint.as_ref().map(|hint| {
                    div()
                        .h(px(HINT_HEIGHT))
                        .text_size(px(tokens::TEXT_SMALL))
                        .text_color(danger)
                        .child(hint_text(hint))
                }));

        let rows = current.map(|color| {
            v_flex().children(shared.formatted(color).into_iter().map(|(format, text)| {
                let row_entity = entity.clone();
                let button_entity = entity.clone();
                h_flex()
                    .id(SharedString::from(format!("format-{}", format.name())))
                    .h(px(FORMAT_ROW_HEIGHT))
                    .px_1()
                    .gap(px(tokens::GAP))
                    .items_center()
                    .rounded(px(tokens::RADIUS_CONTROL))
                    .cursor_pointer()
                    .hover(move |style| style.bg(row_hover))
                    .tooltip(|window, cx| {
                        Tooltip::new(toolcrab_ui::tooltip::text(t!("color.format.copy_tooltip")))
                            .build(window, cx)
                    })
                    .debug_selector(move || format!("format-{}", format.name()))
                    .on_first_click(move |_, _, cx| {
                        row_entity.update(cx, |this, cx| this.copy(format, cx));
                    })
                    .child(
                        div()
                            .w(px(64.0))
                            .flex_none()
                            .text_size(px(tokens::TEXT_SMALL))
                            .text_color(muted)
                            .child(format_label(format)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(mono.clone())
                            .text_size(px(tokens::TEXT_BODY))
                            .child(text),
                    )
                    .child(
                        icon_button(
                            SharedString::from(format!("copy-{}", format.name())),
                            IconName::Copy,
                            t!("color.format.copy"),
                        )
                        .tab_stop(true)
                        .debug_selector(move || format!("copy-{}", format.name()))
                        .on_first_click(move |_, _, cx| {
                            cx.stop_propagation();
                            button_entity.update(cx, |this, cx| this.copy(format, cx));
                        }),
                    )
            }))
        });

        let contrast = v_flex()
            .gap_1()
            .child(Input::new(&self.compare).small())
            .children(self.compare_hint.as_ref().map(|hint| {
                div()
                    .h(px(CONTRAST_LINE_HEIGHT))
                    .text_size(px(tokens::TEXT_SMALL))
                    .text_color(danger)
                    .child(hint_text(hint))
            }))
            .children(current.map(|color| {
                v_flex().children(compared_with(self.compare_with).into_iter().map(
                    move |(label, other)| {
                        let (ratio, levels) = contrast_text(color, other);
                        h_flex()
                            .h(px(CONTRAST_LINE_HEIGHT))
                            .gap_1()
                            .items_center()
                            .text_size(px(tokens::TEXT_SMALL))
                            .child(swatch(Some(other), 14.0, border))
                            .child(div().w(px(36.0)).text_color(muted).child(label))
                            .child(div().w(px(52.0)).font_family(mono.clone()).child(ratio))
                            .children(badges(levels).into_iter().map(|(name, pass)| {
                                div()
                                    .px_1()
                                    .rounded(px(4.0))
                                    .text_color(if pass { success_text } else { danger_text })
                                    .bg(if pass { success } else { danger.opacity(0.7) })
                                    .child(badge_text(&name, pass))
                            }))
                    },
                ))
            }));

        let clear_dispatch = self.dispatch.clone();
        let history_title = h_flex()
            .h(px(tokens::FOOTER_BUTTON_HEIGHT))
            .justify_between()
            .items_center()
            .child(
                div()
                    .text_size(px(tokens::TEXT_SMALL))
                    .text_color(muted)
                    .child(t!("color.history.title")),
            )
            .child(
                Button::new("color-clear")
                    .label(t!("color.history.clear"))
                    .ghost()
                    .xsmall()
                    .tab_stop(true)
                    .disabled(history.is_empty())
                    .debug_selector(|| "color-clear".into())
                    .on_first_click(move |_, _, cx| {
                        clear_dispatch(Command::new(crate::CLEAR, json!({})), cx);
                    }),
            );
        let grid = if history.is_empty() {
            div()
                .h(px(HINT_HEIGHT))
                .text_size(px(tokens::TEXT_SMALL))
                .text_color(muted)
                .child(t!("color.history.empty"))
                .into_any_element()
        } else {
            h_flex()
                .flex_wrap()
                .gap(px(SWATCH_GAP))
                .children(history.into_iter().map(|color| {
                    let hex = print(color, Format::Hex, Style::default());
                    let group = SharedString::from(format!("swatch-{hex}"));
                    let (pick_dispatch, remove_dispatch) =
                        (self.dispatch.clone(), self.dispatch.clone());
                    let compare_entity = entity.clone();
                    let (pick_hex, remove_hex) = (hex.clone(), hex.clone());
                    let remove_id = format!("remove-{hex}");
                    let selector = remove_id.clone();
                    let swatch_selector = group.to_string();
                    div()
                        .id(group.clone())
                        .group(group.clone())
                        .debug_selector(move || swatch_selector)
                        .relative()
                        .cursor_pointer()
                        .tooltip(move |window, cx| {
                            Tooltip::new(toolcrab_ui::tooltip::text(t!(
                                "color.history.swatch_tooltip",
                                color = hex
                            )))
                            .build(window, cx)
                        })
                        .on_first_click(move |event, window, cx| {
                            if event.modifiers().alt {
                                compare_entity.update(cx, |this, cx| {
                                    let text = pick_hex.clone();
                                    this.compare
                                        .update(cx, |state, cx| state.set_value(text, window, cx));
                                    this.set_compare_text(&pick_hex);
                                    cx.notify();
                                });
                            } else {
                                pick_dispatch(
                                    Command::new(crate::SET, json!({ "color": pick_hex })),
                                    cx,
                                );
                            }
                        })
                        .child(swatch(Some(color), SWATCH, border))
                        .child(
                            div()
                                .id(SharedString::from(remove_id))
                                .debug_selector(move || selector)
                                .absolute()
                                .top(px(-4.0))
                                .right(px(-4.0))
                                .size(px(12.0))
                                .rounded_full()
                                .bg(danger)
                                .text_color(danger_text)
                                .text_size(px(9.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .opacity(0.0)
                                .group_hover(group, |style| style.opacity(1.0))
                                .child("×")
                                .on_first_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    remove_dispatch(
                                        Command::new(crate::REMOVE, json!({ "color": remove_hex })),
                                        cx,
                                    );
                                }),
                        )
                }))
                .into_any_element()
        };

        v_flex()
            .relative()
            .w_full()
            .gap(px(tokens::GAP))
            .child(measure)
            .child(header)
            .children(failure)
            .child(input)
            .children(rows)
            .child(contrast)
            .child(v_flex().child(history_title).child(grid))
    }
}

/// The quick-strip button: closes the panels, then shows the loupe.
pub fn quick_item(dispatch: Dispatch, cx: &mut App) -> QuickItem {
    let view = cx.new(|_| QuickPick { dispatch });
    QuickItem {
        id: QUICK_ID,
        title_key: toolcrab_ui::key!("color.quick.pick.title"),
        view: view.into(),
        shape: QuickShape::TOGGLE,
    }
}

struct QuickPick {
    dispatch: Dispatch,
}

impl Render for QuickPick {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let dispatch = self.dispatch.clone();
        toolcrab_ui::quick_toggle(
            "quick-color-pick",
            Lucide::Pipette,
            false,
            false,
            t!("color.section.pick_tooltip"),
        )
        .debug_selector(|| QUICK_ID.into())
        .on_first_click(move |_, _, cx| {
            let done = Box::new(|_, _: &mut App| {});
            pick_from(host::QUICK_STRIP, dispatch.clone(), done, cx);
        })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::sync::Arc;

    use gpui::{
        Bounds, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point,
        TestAppContext, VisualTestContext, size,
    };
    use toolcrab_core::testing::TempDir;
    use toolcrab_platform::ColorPickProblem;
    use toolcrab_ui::failure_line::FAILURE_LINE_HEIGHT;
    use toolcrab_ui::testing::quiet_host;

    use super::*;
    use crate::service::Shared;
    use crate::service::failure_sentence_in;
    use crate::service::tests::{BrokenPicker, FakePicker, failure, running};

    type Sent = Rc<RefCell<Vec<Command>>>;

    /// A dispatcher that keeps the commands and runs none.
    fn recorder() -> (Dispatch, Sent) {
        let sent = Sent::default();
        let keep = sent.clone();
        let dispatch: Dispatch = Rc::new(move |command, _| {
            keep.borrow_mut().push(command);
            true
        });
        (dispatch, sent)
    }

    fn with_history(levels: &[u8]) -> Arc<Shared> {
        let shared = Arc::new(Shared::default());
        shared.load(
            levels
                .iter()
                .map(|level| Rgb::new(*level, *level, *level))
                .collect(),
        );
        shared
    }

    fn drawn<'a>(
        shared: &Arc<Shared>,
        dispatch: Dispatch,
        cx: &'a mut TestAppContext,
    ) -> (Entity<ColorSection>, &'a mut VisualTestContext) {
        let handle = ColorHandle {
            shared: shared.clone(),
        };
        let model = cx.update(|cx| {
            gpui_component::init(cx);
            cx.set_global(quiet_host());
            ColorModel::new(handle, cx)
        });
        let (section, cx) = cx.add_window_view(|window, cx| {
            ColorSection::new(model, dispatch, Presentation::Window, window, cx)
        });
        cx.run_until_parked();
        (section, cx)
    }

    fn place(selector: &'static str, cx: &mut VisualTestContext) -> Bounds<Pixels> {
        cx.debug_bounds(selector).expect(selector)
    }

    /// The commands of a triple click on `selector`, then those of one more click.
    fn triple_then_single(
        selector: &'static str,
        sent: &Sent,
        cx: &mut VisualTestContext,
    ) -> [Vec<(String, serde_json::Value)>; 2] {
        let position = place(selector, cx).center();
        [&[1, 2, 3][..], &[1]].map(|row| {
            for click_count in row {
                click_at(position, *click_count, cx);
            }
            cx.executor().advance_clock(crate::PANEL_CLOSE_DELAY);
            cx.run_until_parked();
            sent.take()
                .into_iter()
                .map(|command| (command.name, command.args))
                .collect()
        })
    }

    /// The press and the release number `click_count` of a row of clicks, at `position`.
    fn click_at(position: Point<Pixels>, click_count: usize, cx: &mut VisualTestContext) {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position,
            click_count,
            ..Default::default()
        });
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position,
            click_count,
            ..Default::default()
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_double_click_on_a_colours_cross_removes_one_and_sets_none(cx: &mut TestAppContext) {
        let shared = with_history(&[1, 2, 3]);
        let colors = shared.clone();
        let dispatch: Dispatch = Rc::new(move |command, _| {
            assert_eq!(command.name, crate::REMOVE);
            colors.remove(parse(command.args["color"].as_str().unwrap()).unwrap())
        });
        let (_, cx) = drawn(&shared, dispatch, cx);
        let cross = |cx: &mut VisualTestContext| {
            let hex = print(shared.history()[0], Format::Hex, Style::default());
            let selector: &'static str = format!("remove-{hex}").leak();
            cx.debug_bounds(selector).expect(selector)
        };
        let position = cross(cx).center();
        for click_count in [1, 2, 3] {
            click_at(position, click_count, cx);
            assert_eq!(shared.history().len(), 2, "{click_count}");
            assert!(cross(cx).contains(&position), "the next colour's cross");
        }
        click_at(position, 1, cx);
        assert_eq!(shared.history().len(), 1);
    }

    #[gpui::test]
    fn a_double_click_on_a_button_of_the_section_counts_once(cx: &mut TestAppContext) {
        let shared = with_history(&[1]);
        shared.set_current(Rgb::new(255, 0, 0));
        let (dispatch, sent) = recorder();
        let (_, cx) = drawn(&shared, dispatch, cx);
        let wrong: Vec<_> = [
            ("color-pick", crate::PICK, json!({})),
            ("format-rgb", crate::COPY, json!({ "format": "rgb" })),
            ("copy-hex", crate::COPY, json!({ "format": "hex" })),
            ("color-clear", crate::CLEAR, json!({})),
            ("swatch-#010101", crate::SET, json!({ "color": "#010101" })),
        ]
        .into_iter()
        .filter_map(|(selector, command, args)| {
            let once = vec![(command.to_string(), args)];
            let ran = triple_then_single(selector, &sent, cx);
            (ran != [once.clone(), once]).then_some((selector, ran))
        })
        .collect();
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[gpui::test]
    fn an_alt_click_on_a_swatch_compares_and_sets_nothing(cx: &mut TestAppContext) {
        let shared = with_history(&[1]);
        let (dispatch, sent) = recorder();
        let (section, cx) = drawn(&shared, dispatch, cx);
        let position = place("swatch-#010101", cx).center();
        cx.simulate_click(position, Modifiers::alt());
        section.read_with(cx, |section, _| {
            assert_eq!(section.compare_with, Some(Rgb::new(1, 1, 1)));
        });
        assert!(sent.take().is_empty());
    }

    #[gpui::test]
    fn a_double_click_on_the_quick_button_starts_one_pick(cx: &mut TestAppContext) {
        let (dispatch, sent) = recorder();
        cx.update(|cx| {
            gpui_component::init(cx);
            cx.set_global(quiet_host());
        });
        let (_, cx) = cx.add_window_view(|_, _| QuickPick { dispatch });
        cx.run_until_parked();
        let once = vec![(crate::PICK.to_string(), json!({}))];
        assert_eq!(
            triple_then_single(QUICK_ID, &sent, cx),
            [once.clone(), once]
        );
    }

    /// The width of the section in the narrowest island.
    const NARROWEST: f32 = 276.0;

    #[gpui::test]
    fn a_failed_pick_shows_its_whole_sentence_until_the_next_pick(cx: &mut TestAppContext) {
        let dir = TempDir::new("color-section-failure");
        let (shared, _, _) = running(&dir);
        let picker = FakePicker::default();
        let (dispatch, _) = recorder();
        let (section, cx) = drawn(&shared, dispatch, cx);
        cx.simulate_resize(size(px(NARROWEST), px(600.0)));
        cx.run_until_parked();
        let height = |cx: &VisualTestContext| section.read_with(cx, |this, cx| this.height(cx));
        let before = height(cx);
        let top = place("color-pick", cx).bottom();
        assert!(cx.debug_bounds("color-pick-failure").is_none());

        for (problem, starts) in [
            (Some(ColorPickProblem::NoPicker), true),
            (Some(ColorPickProblem::Refused), true),
            (None, true),
            (None, false),
        ] {
            if starts {
                shared.pick(&picker).unwrap();
                picker.end(Err(failure(problem, "os error 13")));
            } else {
                let broken = BrokenPicker(|| anyhow::anyhow!("os error 35"));
                shared.pick(&broken).unwrap_err();
            }
            cx.run_until_parked();
            let row = place("color-pick-failure", cx);
            let text = place("color-pick-failure-text", cx);
            let sentence = failure_sentence_in("en", problem);
            let lines = cx.update(|window, _| {
                let width = f32::from(text.size.width);
                toolcrab_ui::wrapped_lines(&sentence, px(tokens::TEXT_SMALL), width, window)
            });
            assert!(lines >= 2, "{lines} lines: {sentence}");
            assert_eq!(
                text.size.height,
                px(lines as f32 * FAILURE_LINE_HEIGHT),
                "{sentence}"
            );
            assert!(row.top() >= top && row.right() <= px(NARROWEST));
            assert!(row.top() <= text.top() && text.bottom() <= row.bottom());
            let grown = height(cx) - before;
            let taken = f32::from(row.size.height) + tokens::GAP;
            assert!((grown - taken).abs() < 0.5, "{grown} for {taken}");

            shared.pick(&picker).unwrap();
            cx.run_until_parked();
            assert!(cx.debug_bounds("color-pick-failure").is_none(), "picking");
            assert_eq!(height(cx), before, "the room is given back");
            picker.finish(None);
            cx.run_until_parked();
            assert!(cx.debug_bounds("color-pick-failure").is_none(), "cancelled");
        }
    }

    #[gpui::test]
    fn the_first_height_has_room_for_a_failure(cx: &mut TestAppContext) {
        let dir = TempDir::new("color-first-height");
        let (shared, _, _) = running(&dir);
        let (dispatch, _) = recorder();
        let (section, cx) = drawn(&shared, dispatch, cx);
        let first = |cx: &VisualTestContext| {
            section.read_with(cx, |this, cx| this.model.read(cx).wanted_height(cx))
        };
        let before = first(cx);
        let broken = BrokenPicker(|| anyhow::anyhow!("no thread"));
        shared.pick(&broken).unwrap_err();
        assert!(first(cx) >= before + FAILURE_LINE_HEIGHT + tokens::GAP);
    }
}
