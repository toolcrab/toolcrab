//! The island's widget panel, between the quick strip and the tabs: compact views of a few
//! features (the CPU, GPU and memory cards, the media controls, the timer, the output device)
//! in two columns, each half or full width, at most `tokens::WIDGET_ROWS` rows.
//! `[island] widgets` lists them in order and `[island] wide_widgets` the full-width ones;
//! absent means none. While the panel is empty, a "+" at the end of the island's quick strip
//! adds one; the popover has no panel.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{AnyView, App, Axis, Context, SharedString, Window, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use toolcrab_island::ui::Panel;
use toolcrab_monitor::service::layout::{CardId, Row, Span, rows};
use toolcrab_ui::sortable::{Sortable, merge_subset};
use toolcrab_ui::{Lucide, QuickItem, QuickShape, ShowSection, tokens};

use crate::{Features, settings};

const SECTION: &str = toolcrab_island::ID;
const LIST_KEY: &str = "widgets";
const WIDE_KEY: &str = "wide_widgets";

/// The quick-strip id of the "+" that adds the first widget.
pub const ADD_ID: &str = "widgets.add";
const ADD_TOOLTIP: &str = "Add a widget";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Widget {
    Cpu,
    Gpu,
    Memory,
    Media,
    Timer,
    Output,
}

impl Widget {
    /// Every widget, in the order the "+" menu lists them.
    pub const ALL: [Widget; 6] = [
        Widget::Cpu,
        Widget::Gpu,
        Widget::Memory,
        Widget::Media,
        Widget::Timer,
        Widget::Output,
    ];

    /// Its id in the config.
    pub fn name(self) -> &'static str {
        match self {
            Widget::Cpu => "cpu",
            Widget::Gpu => "gpu",
            Widget::Memory => "memory",
            Widget::Media => "media",
            Widget::Timer => "timer",
            Widget::Output => "output",
        }
    }

    pub fn from_name(name: &str) -> Option<Widget> {
        Widget::ALL
            .into_iter()
            .find(|widget| widget.name().eq_ignore_ascii_case(name.trim()))
    }

    /// Shown in the "+" menu and the tooltips.
    pub fn title(self) -> &'static str {
        match self {
            Widget::Cpu => "CPU load",
            Widget::Gpu => "GPU load",
            Widget::Memory => "Memory use",
            Widget::Media => "Media controls",
            Widget::Timer => "Timer",
            Widget::Output => "Output device",
        }
    }

    /// The feature that must run for it to show.
    fn feature(self) -> &'static str {
        match self {
            Widget::Cpu | Widget::Gpu | Widget::Memory => toolcrab_monitor::ID,
            Widget::Media => crate::media::ID,
            Widget::Timer => toolcrab_timer::ID,
            Widget::Output => "audio",
        }
    }
}

/// The widgets `configured` names, each once, in their order; unknown ids are skipped.
pub fn parse(configured: Option<&[String]>) -> Vec<Widget> {
    let mut list = Vec::new();
    for widget in configured
        .into_iter()
        .flatten()
        .filter_map(|name| Widget::from_name(name))
    {
        if !list.contains(&widget) {
            list.push(widget);
        }
    }
    list
}

/// The config value of `list`.
pub fn names(list: &[Widget]) -> Vec<String> {
    list.iter()
        .map(|widget| widget.name().to_string())
        .collect()
}

/// How many rows widgets of `spans` take in two columns (halves pair up, a lone half fills
/// its row, as the monitor's cards).
pub fn row_count(spans: &[Span]) -> usize {
    let indexed: Vec<(usize, Span)> = spans.iter().copied().enumerate().collect();
    rows(&indexed, 2).len()
}

/// Whether widgets of `spans` fit in the panel.
pub fn fits(spans: &[Span]) -> bool {
    row_count(spans) <= tokens::WIDGET_ROWS
}

fn spans_of(shown: &[(Widget, Span)]) -> Vec<Span> {
    shown.iter().map(|(_, span)| *span).collect()
}

/// What the panel shows: the widgets of `list` whose feature runs (`available`), full width
/// when `wide` names them, as many as fit from the first; the rest are not drawn.
pub fn shown(list: &[Widget], wide: &[Widget], available: &[Widget]) -> Vec<(Widget, Span)> {
    let mut shown: Vec<(Widget, Span)> = Vec::new();
    for widget in list.iter().filter(|widget| available.contains(widget)) {
        let span = if wide.contains(widget) {
            Span::Full
        } else {
            Span::Half
        };
        let mut spans = spans_of(&shown);
        spans.push(span);
        if !fits(&spans) {
            break;
        }
        shown.push((*widget, span));
    }
    shown
}

/// Whether the panel takes one more widget (added at half width).
pub fn has_room(shown: &[(Widget, Span)]) -> bool {
    let mut spans = spans_of(shown);
    spans.push(Span::Half);
    fits(&spans)
}

/// What the "+" menu offers: the widgets whose feature runs and that are not in `list`.
pub fn addable(list: &[Widget], available: &[Widget]) -> Vec<Widget> {
    Widget::ALL
        .into_iter()
        .filter(|widget| available.contains(widget) && !list.contains(widget))
        .collect()
}

/// Whether the shown widget at `index` can switch to the other width without pushing a
/// widget out of the panel.
pub fn can_toggle(shown: &[(Widget, Span)], index: usize) -> bool {
    let mut spans = spans_of(shown);
    let Some(span) = spans.get_mut(index) else {
        return false;
    };
    *span = match span {
        Span::Half => Span::Full,
        Span::Full => Span::Half,
    };
    fits(&spans)
}

/// Whether the shown widgets put in `order` still all fit (a drag never pushes one out).
pub fn order_fits(shown: &[(Widget, Span)], order: &[Widget]) -> bool {
    let spans: Vec<Span> = order
        .iter()
        .filter_map(|widget| {
            shown
                .iter()
                .find(|(shown, _)| shown == widget)
                .map(|(_, span)| *span)
        })
        .collect();
    fits(&spans)
}

/// The `wide` list after making `widget` full (`full`) or half width, in `Widget::ALL` order.
pub fn toggled_wide(wide: &[Widget], widget: Widget, full: bool) -> Vec<Widget> {
    Widget::ALL
        .into_iter()
        .filter(|candidate| {
            if *candidate == widget {
                full
            } else {
                wide.contains(candidate)
            }
        })
        .collect()
}

/// `[island] <key>` as widgets; a value that is not a list counts as absent.
fn configured(key: &str, cx: &App) -> Vec<Widget> {
    let list: Option<Vec<String>> = settings::get(cx)
        .other
        .get(SECTION)
        .and_then(|section| section.get(key))
        .and_then(|value| value.as_array())
        .map(|list| {
            list.iter()
                .filter_map(|id| id.as_str().map(str::to_string))
                .collect()
        });
    parse(list.as_deref())
}

/// The widgets whose feature runs now.
fn available(cx: &App) -> Vec<Widget> {
    let features = &cx.global::<Features>().0;
    Widget::ALL
        .into_iter()
        .filter(|widget| features.is_running(widget.feature()))
        .collect()
}

/// What the island's panel shows now.
pub fn shown_now(cx: &App) -> Vec<(Widget, Span)> {
    shown(
        &configured(LIST_KEY, cx),
        &configured(WIDE_KEY, cx),
        &available(cx),
    )
}

/// Whether the island's quick strip ends with the "+": the panel is empty and a widget can
/// be added.
pub fn strip_adds(cx: &App) -> bool {
    shown_now(cx).is_empty() && !addable(&configured(LIST_KEY, cx), &available(cx)).is_empty()
}

/// Saves the list and the wide list and rebuilds the island's strip and panel once the
/// current event is handled (it may come from inside the island).
fn save(list: &[Widget], wide: &[Widget], cx: &mut App) {
    settings::update(cx, |settings| {
        settings.set_key(SECTION, LIST_KEY, names(list));
        settings.set_key(SECTION, WIDE_KEY, names(wide));
    });
    cx.defer(crate::island::reload_quick);
}

/// Adds `widget` at the end, at half width.
fn add(widget: Widget, cx: &mut App) {
    let mut list = configured(LIST_KEY, cx);
    if list.contains(&widget) {
        return;
    }
    list.push(widget);
    let wide = toggled_wide(&configured(WIDE_KEY, cx), widget, false);
    save(&list, &wide, cx);
}

fn remove(widget: Widget, cx: &mut App) {
    let mut list = configured(LIST_KEY, cx);
    list.retain(|candidate| *candidate != widget);
    let wide = toggled_wide(&configured(WIDE_KEY, cx), widget, false);
    save(&list, &wide, cx);
}

fn set_wide(widget: Widget, full: bool, cx: &mut App) {
    let wide = toggled_wide(&configured(WIDE_KEY, cx), widget, full);
    save(&configured(LIST_KEY, cx), &wide, cx);
}

/// Saves the shown widgets in `order` after a drag; refused when one would no longer fit.
/// Widgets that are not shown (their feature is off) keep their places.
fn set_order(order: Vec<Widget>, cx: &mut App) {
    if !order_fits(&shown_now(cx), &order) {
        return;
    }
    let current = configured(LIST_KEY, cx);
    let list = merge_subset(&current, &order);
    if list != current {
        save(&list, &configured(WIDE_KEY, cx), cx);
    }
}

/// The "+" with the menu of `addable`, `size` points square.
fn add_button(
    id: &'static str,
    addable: Vec<Widget>,
    size: f32,
    cx: &App,
) -> impl IntoElement + use<> {
    Button::new(id)
        .icon(Lucide::Plus)
        .ghost()
        .xsmall()
        .size(px(size))
        .tab_stop(true)
        .text_color(cx.theme().muted_foreground)
        .tooltip(ADD_TOOLTIP)
        .dropdown_menu(move |menu, _, _| {
            addable.iter().fold(menu, |menu, widget| {
                let widget = *widget;
                menu.item(
                    PopupMenuItem::new(widget.title()).on_click(move |_, _, cx| add(widget, cx)),
                )
            })
        })
}

/// The "+" at the end of the island's quick strip while the panel is empty.
pub fn add_quick_item(cx: &mut App) -> QuickItem {
    let addable = addable(&configured(LIST_KEY, cx), &available(cx));
    QuickItem {
        id: ADD_ID,
        title: ADD_TOOLTIP,
        view: cx.new(|_| AddWidget { addable }).into(),
        shape: QuickShape::TOGGLE,
    }
}

struct AddWidget {
    addable: Vec<Widget>,
}

impl Render for AddWidget {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        add_button(
            "quick-widgets-add",
            self.addable.clone(),
            tokens::QUICK_TOGGLE_WIDTH,
            cx,
        )
    }
}

/// The island's widget panel; `None` while it shows no widget. `show_section` opens a tab of
/// the island (the timer's and the output device's widgets use it).
pub fn panel(show_section: ShowSection, cx: &mut App) -> Option<Panel> {
    let shown = shown_now(cx);
    if shown.is_empty() {
        return None;
    }
    let addable = addable(&configured(LIST_KEY, cx), &available(cx));
    let views = shown
        .iter()
        .map(|(widget, _)| view(*widget, show_section.clone(), cx))
        .collect();
    let height = toolcrab_ui::widget_panel_height(rows(&shown, 2).len());
    let view = cx.new(|_| PanelView {
        shown,
        views,
        addable,
    });
    Some(Panel {
        view: view.into(),
        height,
    })
}

/// The compact view of `widget`.
fn view(widget: Widget, show_section: ShowSection, cx: &mut App) -> AnyView {
    let card = |id: CardId, cx: &mut App| {
        let model = cx.global::<crate::monitor::MonitorUi>().0.clone();
        toolcrab_monitor::ui::widget(model, id, cx)
    };
    match widget {
        Widget::Cpu => card(CardId::Cpu, cx),
        Widget::Gpu => card(CardId::Gpu, cx),
        Widget::Memory => card(CardId::Memory, cx),
        Widget::Media => crate::media::widget(cx),
        Widget::Timer => {
            let model = cx.global::<crate::timer::TimerUi>().0.clone();
            toolcrab_timer::ui::widget(model, Rc::new(crate::dispatch), show_section, cx)
        }
        Widget::Output => {
            let model = cx.global::<crate::AudioUi>().0.clone();
            toolcrab_audio::ui::output_widget(model, show_section, cx)
        }
    }
}

struct PanelView {
    shown: Vec<(Widget, Span)>,
    /// One per shown widget, in the same order.
    views: Vec<AnyView>,
    addable: Vec<Widget>,
}

impl PanelView {
    /// The shown widget at `index` with its hover buttons (remove, width), draggable.
    fn item(&self, index: usize, order: &Sortable, cx: &App) -> gpui::AnyElement {
        let (widget, span) = self.shown[index];
        let group = SharedString::from(format!("widget-{}", widget.name()));
        let full = span == Span::Full;
        let toggles = can_toggle(&self.shown, index);
        let remove_button = Button::new(SharedString::from(format!(
            "widget-remove-{}",
            widget.name()
        )))
        .icon(Lucide::X)
        .ghost()
        .xsmall()
        .size(px(tokens::WIDGET_CONTROL))
        .tab_stop(true)
        .tooltip(format!("Remove {}", widget.title()))
        .on_click(move |_, _, cx| remove(widget, cx));
        let wide_button = Button::new(SharedString::from(format!("widget-wide-{}", widget.name())))
            .icon(if full {
                Lucide::Minimize2
            } else {
                Lucide::Maximize2
            })
            .ghost()
            .xsmall()
            .size(px(tokens::WIDGET_CONTROL))
            .tab_stop(true)
            .disabled(!toggles)
            .tooltip(match (full, toggles) {
                (true, _) => "Half width",
                (false, true) => "Full width",
                (false, false) => "Full width (no room left in the panel)",
            })
            .on_click(move |_, _, cx| set_wide(widget, !full, cx));
        let controls = v_flex()
            .flex_none()
            .justify_between()
            .opacity(0.0)
            .group_hover(group.clone(), |style| style.opacity(1.0))
            .child(remove_button)
            .child(wide_button);
        let body = h_flex()
            .group(group)
            .size_full()
            .p(px(tokens::WIDGET_PADDING))
            .gap(px(tokens::QUICK_GROUP_GAP))
            .rounded(px(tokens::RADIUS_CONTROL))
            // The quick strip's container fill, so both read as one family.
            .bg(cx.theme().muted.opacity(0.5))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .child(self.views[index].clone()),
            )
            .child(controls);
        order.item_styled(
            widget.name(),
            widget.title(),
            None,
            body,
            |item| item.flex_1().min_w_0().h_full(),
            cx,
        )
    }
}

impl Render for PanelView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let order = Sortable::new(
            "island-widgets",
            self.shown
                .iter()
                .map(|(widget, _)| SharedString::from(widget.name()))
                .collect(),
            Axis::Horizontal,
            Rc::new(|order, _, cx| {
                let order = order
                    .iter()
                    .filter_map(|name| Widget::from_name(name))
                    .collect();
                set_order(order, cx);
            }),
        );
        let index_of = |widget: Widget| {
            self.shown
                .iter()
                .position(|(shown, _)| *shown == widget)
                .unwrap_or_default()
        };
        let plus = (has_room(&self.shown) && !self.addable.is_empty()).then(|| {
            h_flex()
                .flex_none()
                .h_full()
                .items_center()
                .child(add_button(
                    "widgets-add",
                    self.addable.clone(),
                    tokens::WIDGET_CONTROL,
                    cx,
                ))
        });
        let mut rows: Vec<gpui::Div> = rows(&self.shown, 2)
            .into_iter()
            .map(|row| {
                let row_div = h_flex()
                    .w_full()
                    .h(px(tokens::WIDGET_HEIGHT))
                    .flex_none()
                    .gap(px(tokens::WIDGET_GAP));
                match row {
                    Row::Full(widget) => row_div.child(self.item(index_of(widget), &order, cx)),
                    Row::Pair(left, right) => row_div
                        .child(self.item(index_of(left), &order, cx))
                        .child(self.item(index_of(right), &order, cx)),
                }
            })
            .collect();
        if let Some(last) = rows.pop() {
            rows.push(last.children(plus));
        }
        v_flex()
            .size_full()
            .child(v_flex().gap(px(tokens::WIDGET_GAP)).children(rows))
            .child(toolcrab_ui::divider(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Span::*;
    use Widget::*;

    fn list(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    const ALL: [Widget; 6] = Widget::ALL;

    #[test]
    fn the_config_skips_unknown_and_repeated_ids_and_defaults_to_none() {
        assert!(parse(None).is_empty(), "absent: an empty, hidden panel");
        assert!(parse(Some(&[])).is_empty());
        assert_eq!(
            parse(Some(&list(&[
                "clipboard",
                "cpu",
                "mixer",
                " Media ",
                "cpu",
                "processes"
            ]))),
            [Cpu, Media],
            "never clipboard, mixer or processes; trimmed, any case, once"
        );
        assert_eq!(parse(Some(&list(&["", "x"]))), []);
    }

    #[test]
    fn every_widget_round_trips_through_its_name() {
        for widget in ALL {
            assert_eq!(Widget::from_name(widget.name()), Some(widget));
        }
        assert_eq!(parse(Some(&names(&ALL))), ALL);
        assert_eq!(names(&[]), Vec::<String>::new());
        let mut settings = toolcrab_core::Settings::default();
        settings.set_key(SECTION, LIST_KEY, names(&[Timer, Gpu]));
        let read = settings.other[SECTION][LIST_KEY]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| id.as_str().unwrap().to_string())
            .collect::<Vec<_>>();
        assert_eq!(parse(Some(&read)), [Timer, Gpu]);
    }

    #[test]
    fn halves_pair_a_full_takes_a_row_and_a_lone_half_stretches() {
        assert_eq!(row_count(&[]), 0);
        assert_eq!(row_count(&[Half]), 1);
        assert_eq!(row_count(&[Full]), 1);
        assert_eq!(row_count(&[Half, Half]), 1, "side by side");
        assert_eq!(row_count(&[Half, Full]), 2, "the half fills its row");
        assert_eq!(row_count(&[Full, Half, Half]), 2);
        assert_eq!(row_count(&[Half, Full, Half]), 3);
        assert_eq!(row_count(&[Half, Half, Half, Half]), 2);
        assert_eq!(row_count(&[Half, Half, Half, Half, Half]), 3);
        assert_eq!(row_count(&[Full, Full]), 2);
        assert_eq!(row_count(&[Full, Full, Half]), 3);
    }

    #[test]
    fn what_does_not_fit_in_two_rows_is_not_shown() {
        let half = |list: &[Widget]| shown(list, &[], &ALL);
        assert!(half(&[]).is_empty());
        assert_eq!(half(&[Cpu]), [(Cpu, Half)]);
        assert_eq!(
            half(&[Cpu, Gpu, Memory, Media, Timer]),
            [(Cpu, Half), (Gpu, Half), (Memory, Half), (Media, Half)],
            "four halves fill two rows; the fifth is not drawn"
        );
        assert_eq!(
            shown(&[Cpu, Gpu, Memory], &[Cpu, Gpu], &ALL),
            [(Cpu, Full), (Gpu, Full)],
            "two full rows: nothing more"
        );
        assert_eq!(
            shown(&[Cpu, Gpu, Memory, Media], &[Gpu], &ALL),
            [(Cpu, Half), (Gpu, Full)],
            "a half, then a full: two rows already; the rest wait"
        );
        assert_eq!(
            shown(&[Cpu, Media, Gpu], &[Media], &ALL),
            [(Cpu, Half), (Media, Full)],
            "stops at the first that does not fit"
        );
    }

    #[test]
    fn widgets_of_stopped_features_take_no_room() {
        let running = [Media, Timer, Output];
        assert_eq!(
            shown(&[Cpu, Gpu, Memory, Media, Timer], &[], &running),
            [(Media, Half), (Timer, Half)]
        );
        assert!(shown(&[Cpu], &[], &[]).is_empty());
        assert_eq!(addable(&[Media], &running), [Timer, Output]);
        assert!(addable(&[], &[]).is_empty(), "nothing runs: no menu, no +");
        assert_eq!(addable(&[], &ALL), ALL, "every widget when none is added");
        assert!(addable(&ALL, &ALL).is_empty());
    }

    #[test]
    fn the_plus_stays_while_a_half_widget_still_fits() {
        assert!(has_room(&[]));
        assert!(has_room(&[(Cpu, Half)]));
        assert!(has_room(&[(Cpu, Full)]));
        assert!(has_room(&[(Cpu, Half), (Gpu, Half)]), "a second row");
        assert!(has_room(&[(Cpu, Half), (Gpu, Half), (Memory, Half)]));
        assert!(!has_room(&[
            (Cpu, Half),
            (Gpu, Half),
            (Memory, Half),
            (Media, Half)
        ]));
        assert!(!has_room(&[(Cpu, Full), (Gpu, Full)]));
        assert!(
            !has_room(&[(Cpu, Half), (Gpu, Full)]),
            "the third row is refused"
        );
        assert!(
            has_room(&[(Cpu, Full), (Gpu, Half)]),
            "beside the lone half"
        );
    }

    #[test]
    fn a_width_change_that_would_push_a_widget_out_is_refused() {
        let pair_and_full = [(Cpu, Half), (Gpu, Half), (Memory, Full)];
        assert!(
            !can_toggle(&pair_and_full, 0),
            "the pair would break into two rows"
        );
        assert!(can_toggle(&pair_and_full, 2), "full to half always fits");
        assert!(can_toggle(&[(Cpu, Half)], 0));
        assert!(can_toggle(&[(Cpu, Half), (Gpu, Half)], 1));
        assert!(can_toggle(&[(Cpu, Full), (Gpu, Full)], 1));
        assert!(!can_toggle(&[(Cpu, Half)], 1), "no such widget");
        assert!(!can_toggle(&[], 0));
    }

    #[test]
    fn a_drag_that_would_push_a_widget_out_is_refused() {
        let shown = [(Cpu, Half), (Gpu, Half), (Memory, Full)];
        assert!(order_fits(&shown, &[Gpu, Cpu, Memory]));
        assert!(order_fits(&shown, &[Memory, Cpu, Gpu]));
        assert!(
            !order_fits(&shown, &[Cpu, Memory, Gpu]),
            "the full one between the halves needs three rows"
        );
        assert!(order_fits(&[], &[]));
        assert_eq!(
            merge_subset(&[Cpu, Timer, Gpu], &[Gpu, Cpu]),
            [Gpu, Timer, Cpu],
            "a hidden widget keeps its place"
        );
    }

    #[test]
    fn the_wide_list_toggles_in_a_fixed_order_and_holds_each_once() {
        assert_eq!(toggled_wide(&[], Media, true), [Media]);
        assert_eq!(toggled_wide(&[Media], Cpu, true), [Cpu, Media]);
        assert_eq!(toggled_wide(&[Media], Media, true), [Media], "twice: once");
        assert!(toggled_wide(&[Media], Media, false).is_empty());
        assert_eq!(toggled_wide(&[Cpu], Media, false), [Cpu]);
    }
}
