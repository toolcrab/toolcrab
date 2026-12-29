//! The monitor section (popover and island) as cards with a history graph each, in one or two
//! columns by the section's measured width, and the quick-strip indicators (gpui +
//! gpui-component). Every view that is drawn renews the sampler's lease, so the sampler runs
//! while something shows its numbers; each new snapshot redraws the views.

pub mod contract;
pub mod logic;

use std::cell::Cell;
use std::rc::Rc;

use futures::StreamExt;
use gpui::prelude::*;
use gpui::{
    AnyView, App, Axis, Bounds, Context, CursorStyle, Entity, FocusHandle, Hsla, SharedString,
    Subscription, Window, canvas, div, fill, point, px, relative, size,
};
use gpui_component::{ActiveTheme, h_flex, v_flex};
use toolcrab_ui::clicks::first_click;
use toolcrab_ui::sortable::Sortable;
use toolcrab_ui::{Lucide, QuickItem, Section, t, tokens};

use crate::MonitorHandle;
use crate::service::history::Metric;
use crate::service::layout::{CardId, Row, Span, columns, rows};
use logic::*;

pub const GPU_QUICK_ID: &str = "monitor.gpu";
pub const MEMORY_QUICK_ID: &str = "monitor.memory";

/// The monitor state as a GPUI entity, redrawn on every new snapshot.
pub struct MonitorModel {
    handle: MonitorHandle,
}

impl MonitorModel {
    /// Creates the model and starts listening for snapshots. Create it once per app.
    pub fn new(handle: MonitorHandle, cx: &mut App) -> Entity<Self> {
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

    pub fn handle(&self) -> &MonitorHandle {
        &self.handle
    }

    /// The section's height for the last snapshot when it is `width` wide.
    pub fn wanted_height(&self, width: f32) -> f32 {
        let shared = self.handle.shared();
        let Some(snapshot) = shared.snapshot() else {
            return section_height(&[], |_| 0.0);
        };
        let show_models = shared.shows_models();
        section_height(&layout_rows(shared, width), |id| {
            card_height(&card(id, &snapshot, show_models))
        })
    }
}

/// The rows of the cards for a section `width` wide.
fn layout_rows(shared: &crate::service::Shared, width: f32) -> Vec<Row> {
    let (order, wide) = shared.layout();
    let cards: Vec<(CardId, Span)> = order
        .into_iter()
        .map(|id| {
            (
                id,
                if wide.contains(&id) {
                    Span::Full
                } else {
                    Span::Half
                },
            )
        })
        .collect();
    rows(&cards, columns(width))
}

fn tone_color(tone: Tone, cx: &App) -> Option<Hsla> {
    match tone {
        Tone::Normal => None,
        Tone::Warning => Some(cx.theme().warning),
        Tone::Danger => Some(cx.theme().danger),
    }
}

/// Saves a card's width: `full` true for full width, false for half.
pub type ToggleWide = Rc<dyn Fn(CardId, bool, &mut App)>;

/// Saves a new card order.
pub type ReorderCards = Rc<dyn Fn(Vec<CardId>, &mut App)>;

/// The island's width for the monitor: wide enough for two columns.
pub const ISLAND_WIDTH: f32 = 572.0;

/// `expected_width` is the section's width before it is first drawn (it is measured after).
pub fn section(
    model: Entity<MonitorModel>,
    toggle_wide: ToggleWide,
    reorder: ReorderCards,
    expected_width: f32,
    window: &mut Window,
    cx: &mut App,
) -> Section {
    let view =
        cx.new(|cx| MonitorSection::new(model, toggle_wide, reorder, expected_width, window, cx));
    let height_view = view.clone();
    Section {
        id: crate::ID,
        title_key: toolcrab_ui::key!("monitor.section.title"),
        icon: Lucide::Gauge.into(),
        view: AnyView::from(view),
        height: Rc::new(move |cx| {
            let view = height_view.read(cx);
            view.model.read(cx).wanted_height(view.width.get())
        }),
        focus: Rc::new(|_, _| {}),
        preferred_width: Some(ISLAND_WIDTH),
    }
}

pub struct MonitorSection {
    model: Entity<MonitorModel>,
    toggle_wide: ToggleWide,
    reorder: ReorderCards,
    /// One per card (in [`CardId::ALL`] order), so ⌥⇧ + arrows can move a focused card.
    focus: Vec<FocusHandle>,
    /// The section's width at the last paint.
    width: Rc<Cell<f32>>,
    _model: Subscription,
}

impl MonitorSection {
    fn new(
        model: Entity<MonitorModel>,
        toggle_wide: ToggleWide,
        reorder: ReorderCards,
        expected_width: f32,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            _model: cx.observe(&model, |_, _, cx| cx.notify()),
            model,
            toggle_wide,
            reorder,
            focus: CardId::ALL
                .iter()
                .map(|_| cx.focus_handle().tab_stop(true))
                .collect(),
            width: Rc::new(Cell::new(expected_width)),
        }
    }
}

fn bar(fill: Option<f32>, color: Hsla, track: Hsla) -> impl IntoElement {
    div()
        .h(px(BAR_HEIGHT))
        .w_full()
        .flex_none()
        .rounded_full()
        .bg(track)
        .child(
            div()
                .h_full()
                .rounded_full()
                .bg(color)
                .w(relative(fill.unwrap_or(0.0))),
        )
}

/// A history graph that fills its width: a faint baseline and one bar per sample, the newest
/// at the right edge.
fn graph(
    handle: MonitorHandle,
    metric: Metric,
    color: Hsla,
    baseline: Hsla,
    height: f32,
) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let values = handle.shared().history(metric, visible_samples(width));
            let origin = bounds.origin;
            window.paint_quad(fill(
                Bounds::new(
                    point(origin.x, origin.y + px(height - 1.0)),
                    size(bounds.size.width, px(1.0)),
                ),
                baseline,
            ));
            for (x, y, bar_width, bar_height) in graph_bars(&values, width, height) {
                window.paint_quad(fill(
                    Bounds::new(
                        point(origin.x + px(x), origin.y + px(y)),
                        size(px(bar_width), px(bar_height)),
                    ),
                    color,
                ));
            }
        },
    )
    .h(px(height))
    .w_full()
    .flex_none()
}

impl MonitorSection {
    fn render_card(
        &self,
        card: Card,
        order: &Sortable,
        two_columns: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let handle = self.model.read(cx).handle().clone();
        let theme = cx.theme();
        let (muted, accent, track, mono) = (
            theme.muted_foreground,
            theme.primary,
            theme.muted,
            theme.mono_font_family.clone(),
        );
        let color = tone_color(card.value_tone, cx);
        let full = handle.shared().layout().1.contains(&card.id);
        let toggle = self.toggle_wide.clone();
        let id = card.id;
        let toggle_button = two_columns.then(|| {
            toolcrab_ui::icon_button(
                SharedString::from(format!("monitor-wide-{}", id.name())),
                if full {
                    Lucide::Minimize2
                } else {
                    Lucide::Maximize2
                },
                if full {
                    t!("monitor.card.half_width")
                } else {
                    t!("monitor.card.full_width")
                },
            )
            .tab_stop(true)
            .debug_selector(move || format!("monitor-wide-{}", id.name()))
            .on_click(first_click(move |_, _, cx| toggle(id, !full, cx)))
        });
        let header = h_flex()
            .h(px(CARD_HEADER))
            .gap(px(tokens::GAP))
            .items_center()
            .cursor(CursorStyle::OpenHand)
            .child(order.grip(&SharedString::from(card.id.name()), cx))
            .child(
                div()
                    .text_size(px(tokens::TEXT_SMALL))
                    .text_color(muted)
                    .child(t!(card.title_key)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_right()
                    .font_family(mono.clone())
                    .text_size(px(tokens::TEXT_BODY))
                    .when_some(color, |this, color| this.text_color(color))
                    .child(card.value),
            )
            .children(toggle_button);
        let swap = card.swap.map(|(text, share)| {
            v_flex()
                .gap(px(INNER_GAP))
                .child(
                    div()
                        .h(px(SWAP_LINE))
                        .text_size(px(tokens::TEXT_SMALL))
                        .text_color(muted)
                        .child(text),
                )
                .child(bar(Some(share), accent, track))
        });
        let models = (!card.models.is_empty()).then(|| {
            v_flex().children(card.models.into_iter().map(|line| {
                h_flex()
                    .h(px(MODEL_ROW_HEIGHT))
                    .gap(px(tokens::GAP))
                    .items_center()
                    .text_size(px(tokens::TEXT_SMALL))
                    .child(
                        div()
                            .w(px(64.0))
                            .flex_none()
                            .text_color(muted)
                            .child(line.runner),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(line.name))
                    .children(line.size.map(|size| div().text_color(muted).child(size)))
            }))
        });
        v_flex()
            .flex_1()
            .min_w_0()
            .p(px(CARD_PADDING))
            .gap(px(INNER_GAP))
            .rounded(px(tokens::RADIUS_CONTROL))
            .bg(theme.secondary)
            .child(header)
            .child(bar(Some(card.bar), color.unwrap_or(accent), track))
            .child(graph(
                handle,
                card.metric,
                accent.opacity(0.8),
                muted.opacity(0.3),
                GRAPH_HEIGHT,
            ))
            .children(swap)
            .children(models)
    }
}

impl Render for MonitorSection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let handle = self.model.read(cx).handle().clone();
        let shared = handle.shared();
        shared.keep_sampling();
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
        let Some(snapshot) = shared.snapshot() else {
            return v_flex()
                .relative()
                .w_full()
                .h(px(ROW_HEIGHT))
                .justify_center()
                .text_size(px(tokens::TEXT_SMALL))
                .text_color(cx.theme().muted_foreground)
                .child(measure)
                .child(t!("monitor.section.waiting"))
                .into_any_element();
        };
        let show_models = shared.shows_models();
        let rows = layout_rows(shared, self.width.get());
        let two_columns = columns(self.width.get()) == 2;
        let reorder = self.reorder.clone();
        let order = Sortable::new(
            "monitor-cards",
            shared
                .layout()
                .0
                .iter()
                .map(|id| SharedString::from(id.name()))
                .collect(),
            if two_columns {
                Axis::Horizontal
            } else {
                Axis::Vertical
            },
            Rc::new(move |order, _, cx| {
                reorder(
                    order
                        .iter()
                        .filter_map(|name| CardId::from_name(name))
                        .collect(),
                    cx,
                )
            }),
        );
        let item = |id: CardId| {
            let focus = CardId::ALL
                .iter()
                .position(|card| *card == id)
                .and_then(|index| self.focus.get(index));
            let card = card(id, &snapshot, show_models);
            let title = t!(card.title_key);
            order.item_styled(
                id.name(),
                title,
                focus,
                self.render_card(card, &order, two_columns, cx),
                |item| item.flex_1().min_w_0().flex(),
                cx,
            )
        };
        let rows: Vec<gpui::AnyElement> = rows
            .into_iter()
            .map(|row| match row {
                Row::Full(id) => h_flex().w_full().child(item(id)).into_any_element(),
                Row::Pair(left, right) => h_flex()
                    .w_full()
                    .items_stretch()
                    .gap(px(CARD_GAP))
                    .child(item(left))
                    .child(item(right))
                    .into_any_element(),
            })
            .collect();
        v_flex()
            .relative()
            .w_full()
            .gap(px(CARD_GAP))
            .child(measure)
            .children(rows)
            .into_any_element()
    }
}

/// The compact form of card `id` for the island's widget panel: its title and value, and its
/// history graph; it fills the widget.
pub fn widget(model: Entity<MonitorModel>, id: CardId, cx: &mut App) -> AnyView {
    cx.new(|cx| CardWidget {
        _model: cx.observe(&model, |_, _, cx| cx.notify()),
        model,
        id,
    })
    .into()
}

struct CardWidget {
    model: Entity<MonitorModel>,
    id: CardId,
    _model: Subscription,
}

impl Render for CardWidget {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let handle = self.model.read(cx).handle().clone();
        handle.shared().keep_sampling();
        let card = handle
            .shared()
            .snapshot()
            .map(|snapshot| card(self.id, &snapshot, false));
        let theme = cx.theme();
        let (muted, accent) = (theme.muted_foreground, theme.primary);
        let color = card
            .as_ref()
            .and_then(|card| tone_color(card.value_tone, cx));
        let (title_key, value, metric) = match card {
            Some(card) => (card.title_key, card.value, card.metric),
            None => (
                card_title_key(self.id),
                t!("monitor.card.no_value"),
                metric_of(self.id),
            ),
        };
        let title = t!(title_key);
        v_flex()
            .size_full()
            .gap(px(INNER_GAP))
            .child(
                h_flex()
                    .h(px(WIDGET_LINE))
                    .gap(px(tokens::GAP))
                    .items_center()
                    .text_size(px(tokens::TEXT_SMALL))
                    .child(div().flex_none().text_color(muted).child(title))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_right()
                            .font_family(theme.mono_font_family.clone())
                            .when_some(color, |this, color| this.text_color(color))
                            .child(value),
                    ),
            )
            .child(graph(
                handle,
                metric,
                accent.opacity(0.8),
                muted.opacity(0.3),
                WIDGET_GRAPH,
            ))
    }
}

fn metric_of(id: CardId) -> Metric {
    match id {
        CardId::Cpu => Metric::Cpu,
        CardId::Memory => Metric::Memory,
        CardId::Gpu => Metric::Gpu,
    }
}

/// The two read-only indicators: GPU load and memory (coloured by pressure).
pub fn quick_items(model: Entity<MonitorModel>, cx: &mut App) -> Vec<QuickItem> {
    [
        (
            GPU_QUICK_ID,
            toolcrab_ui::key!("monitor.quick.gpu.title"),
            Indicator::Gpu,
        ),
        (
            MEMORY_QUICK_ID,
            toolcrab_ui::key!("monitor.quick.memory.title"),
            Indicator::Memory,
        ),
    ]
    .into_iter()
    .map(|(id, title, kind)| {
        let model = model.clone();
        let view = cx.new(|cx| QuickIndicator {
            _model: cx.observe(&model, |_, _, cx| cx.notify()),
            model,
            kind,
        });
        QuickItem {
            id,
            title_key: title,
            view: view.into(),
            shape: indicator_shape(),
        }
    })
    .collect()
}

#[derive(Clone, Copy)]
enum Indicator {
    Gpu,
    Memory,
}

struct QuickIndicator {
    model: Entity<MonitorModel>,
    kind: Indicator,
    _model: Subscription,
}

impl Render for QuickIndicator {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let handle = self.model.read(cx).handle().clone();
        handle.shared().keep_sampling();
        let snapshot = handle.shared().snapshot();
        let (icon, text, tone) = match self.kind {
            Indicator::Gpu => (
                Lucide::Gauge,
                gpu_indicator(snapshot.as_ref()),
                Tone::Normal,
            ),
            Indicator::Memory => {
                let (text, tone) = memory_indicator(snapshot.as_ref());
                (Lucide::MemoryStick, text, tone)
            }
        };
        let color = tone_color(tone, cx);
        div()
            .w(px(indicator_width()))
            .flex_none()
            .font_family(cx.theme().mono_font_family.clone())
            .when_some(color, |this, color| this.text_color(color))
            .child(toolcrab_ui::quick_indicator(icon, text))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{
        MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point, TestAppContext, VisualTestContext,
    };

    use super::*;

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
    fn a_double_click_on_a_cards_width_changes_one_card(cx: &mut TestAppContext) {
        let (shared, _source) = crate::service::tests::shared();
        shared.set_layout(CardId::ALL.to_vec(), vec![CardId::Cpu]);
        shared.sample_now().unwrap();
        let model = cx.update(|cx| {
            gpui_component::init(cx);
            let handle = MonitorHandle {
                shared: shared.clone(),
            };
            MonitorModel::new(handle, cx)
        });
        let layout = shared.clone();
        let toggle: ToggleWide = Rc::new(move |id, full, cx| {
            let (order, mut wide) = layout.layout();
            wide.retain(|card| *card != id);
            wide.extend(full.then_some(id));
            layout.set_layout(order, wide);
            cx.refresh_windows();
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            MonitorSection::new(model, toggle, Rc::new(|_, _| {}), ISLAND_WIDTH, window, cx)
        });
        cx.run_until_parked();
        let position = cx.debug_bounds("monitor-wide-cpu").unwrap().center();
        for click_count in [1, 2, 3] {
            click_at(position, click_count, cx);
            assert_eq!(shared.layout().1, [], "{click_count}");
            let next = cx.debug_bounds("monitor-wide-memory").unwrap();
            assert!(next.contains(&position), "the next card's button");
        }
        click_at(position, 1, cx);
        assert_eq!(shared.layout().1, [CardId::Memory]);
    }
}
