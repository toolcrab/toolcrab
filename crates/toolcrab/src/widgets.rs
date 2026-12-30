//! Widget panels: compact views of a few features (the CPU, GPU and memory cards, the media
//! controls, the timer, the output device) in two columns, each half or full width. One panel sits
//! in the island between the quick strip and the tabs ([`Place::Island`]: at most
//! [`tokens::WIDGET_ROWS`] rows, `[island] widgets` / `wide_widgets`, absent means none; while it
//! is empty a "+" at the end of the island's quick strip adds one), one on the main window's Home
//! ([`Place::Home`]: any number of rows, `[window] home_widgets` / `home_wide_widgets`, absent
//! means the CPU, GPU and memory cards). The popover has none.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{Anchor, AnyView, App, Axis, Context, SharedString, Window, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use toolcrab_island::ui::Panel;
use toolcrab_ui::clicks::{MenuOnFirstClick, OnFirstClick};
use toolcrab_ui::feature::{UiRegistry, WidgetSpec};
use toolcrab_ui::layout::{Row, Span, rows};
use toolcrab_ui::sortable::{Sortable, merge_subset};
use toolcrab_ui::{Lucide, QuickItem, QuickShape, ShowSection, tokens};

use crate::{Features, settings};
use toolcrab_core::Settings;

/// Where a panel sits; each place has its own config keys and its own row limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Island,
    Home,
}

impl Place {
    pub(crate) fn section(self) -> &'static str {
        match self {
            Place::Island => toolcrab_island::ID,
            Place::Home => "window",
        }
    }

    pub(crate) fn list_key(self) -> &'static str {
        match self {
            Place::Island => "widgets",
            Place::Home => "home_widgets",
        }
    }

    pub(crate) fn wide_key(self) -> &'static str {
        match self {
            Place::Island => "wide_widgets",
            Place::Home => "home_wide_widgets",
        }
    }

    /// The most rows the panel shows; `None`: no limit (the page scrolls).
    pub fn max_rows(self) -> Option<usize> {
        match self {
            Place::Island => Some(tokens::WIDGET_ROWS),
            Place::Home => None,
        }
    }

    /// The widgets of this place from the config value of its list key (`None`: the key is
    /// absent). An absent key gives the place's default; a present one, even empty, is kept.
    pub fn list(self, configured: Option<&[String]>) -> Vec<Widget> {
        match (self, configured) {
            (Place::Home, None) => crate::features::uis()
                .widgets()
                .into_iter()
                .filter(|(spec, _)| spec.home_default)
                .map(|(spec, _)| Widget(spec.name))
                .collect(),
            (_, configured) => parse(configured),
        }
    }

    /// Its word for commands (`widgets.list island`).
    pub fn name(self) -> &'static str {
        match self {
            Place::Island => "island",
            Place::Home => "home",
        }
    }

    pub fn from_name(name: &str) -> Option<Place> {
        [Place::Island, Place::Home]
            .into_iter()
            .find(|place| place.name() == name)
    }

    /// The panel as a message names it.
    fn panel_text(self) -> &'static str {
        match self {
            Place::Island => "the island's widget panel",
            Place::Home => "the widget panel on Home",
        }
    }

    fn sortable_id(self) -> &'static str {
        match self {
            Place::Island => "island-widgets",
            Place::Home => "home-widgets",
        }
    }
}

/// The widget lists of `place` for the settings registry.
pub fn settings(place: Place) -> Vec<toolcrab_core::setting::SettingSpec> {
    use toolcrab_core::setting::{Kind, SettingSpec};
    let members = || Kind::List {
        members: Some(Widget::all().into_iter().map(Widget::name).collect()),
    };
    let place_text = match place {
        Place::Island => "the island's widget panel: + and each widget's menu",
        Place::Home => "the widget panel on Home: + and each widget's menu",
    };
    vec![
        SettingSpec::new(
            place.section(),
            place.list_key(),
            "Widgets",
            members(),
            serde_json::json!(names(&place.list(None))),
            match place {
                Place::Island => "The widgets of the island's panel, in order (at most two rows).",
                Place::Home => "The widgets on the main window's Home, in order.",
            },
        )
        .elsewhere(place_text),
        SettingSpec::new(
            place.section(),
            place.wide_key(),
            "Full-width widgets",
            members(),
            serde_json::json!([]),
            "The widgets of that panel shown full width; the others take half.",
        )
        .elsewhere(place_text),
    ]
}

/// The quick-strip id of the "+" that adds the first widget.
pub const ADD_ID: &str = "widgets.add";

/// A widget a feature declares ([`toolcrab_ui::feature::FeatureUi::widgets`]), by its config name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Widget(&'static str);

impl Widget {
    /// Every widget, in the order the "+" menu lists them (the features' ranks).
    pub fn all() -> Vec<Widget> {
        crate::features::uis()
            .widgets()
            .into_iter()
            .map(|(spec, _)| Widget(spec.name))
            .collect()
    }

    fn spec(self) -> Option<(WidgetSpec, &'static str)> {
        crate::features::uis()
            .widgets()
            .into_iter()
            .find(|(spec, _)| spec.name == self.0)
    }

    /// Its id in the config.
    pub fn name(self) -> &'static str {
        self.0
    }

    pub fn from_name(name: &str) -> Option<Widget> {
        Widget::all()
            .into_iter()
            .find(|widget| widget.name().eq_ignore_ascii_case(name.trim()))
    }

    /// Its English title, for the commands' answers (`widgets.list`); the UI shows
    /// [`Widget::label`].
    pub fn title(self) -> &'static str {
        self.spec().map_or(self.0, |(spec, _)| spec.title)
    }

    /// The key of the title shown in the "+" menu and the tooltips.
    pub(crate) fn title_key(self) -> &'static str {
        self.spec().map_or("", |(spec, _)| spec.title_key)
    }

    /// Its title in the current language.
    pub fn label(self) -> String {
        toolcrab_ui::t!(self.title_key())
    }

    /// The feature that must run for it to show.
    pub(crate) fn feature(self) -> &'static str {
        self.spec().map_or("", |(_, feature)| feature)
    }

    /// The capability it needs besides its feature's ([`WidgetSpec::needs`]).
    pub(crate) fn needs(self) -> Option<toolcrab_platform::Capability> {
        self.spec().and_then(|(spec, _)| spec.needs)
    }

    /// Whether `capabilities` offers both what its feature needs and its own need.
    pub(crate) fn offered_on(self, capabilities: &toolcrab_platform::Capabilities) -> bool {
        capabilities.offers(crate::features::needs(self.feature()))
            && capabilities.offers(self.needs())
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

/// Whether widgets of `spans` fit in the panel of `place`.
pub fn fits(place: Place, spans: &[Span]) -> bool {
    place.max_rows().is_none_or(|max| row_count(spans) <= max)
}

fn spans_of(shown: &[(Widget, Span)]) -> Vec<Span> {
    shown.iter().map(|(_, span)| *span).collect()
}

/// What the panel shows: the widgets of `list` whose feature runs (`available`), full width
/// when `wide` names them, as many as fit from the first; the rest are not drawn.
pub fn shown(
    place: Place,
    list: &[Widget],
    wide: &[Widget],
    available: &[Widget],
) -> Vec<(Widget, Span)> {
    let mut shown: Vec<(Widget, Span)> = Vec::new();
    for widget in list.iter().filter(|widget| available.contains(widget)) {
        let span = if wide.contains(widget) {
            Span::Full
        } else {
            Span::Half
        };
        let mut spans = spans_of(&shown);
        spans.push(span);
        if !fits(place, &spans) {
            break;
        }
        shown.push((*widget, span));
    }
    shown
}

/// Whether the panel takes one more widget (added at half width).
pub fn has_room(place: Place, shown: &[(Widget, Span)]) -> bool {
    let mut spans = spans_of(shown);
    spans.push(Span::Half);
    fits(place, &spans)
}

/// What the "+" menu offers: the widgets whose feature runs and that are not in `list`.
pub fn addable(list: &[Widget], available: &[Widget]) -> Vec<Widget> {
    Widget::all()
        .into_iter()
        .filter(|widget| available.contains(widget) && !list.contains(widget))
        .collect()
}

/// Whether the shown widget at `index` can switch to the other width without pushing a
/// widget out of the panel.
pub fn can_toggle(place: Place, shown: &[(Widget, Span)], index: usize) -> bool {
    let mut spans = spans_of(shown);
    let Some(span) = spans.get_mut(index) else {
        return false;
    };
    *span = match span {
        Span::Half => Span::Full,
        Span::Full => Span::Half,
    };
    fits(place, &spans)
}

/// Whether the shown widgets put in `order` still all fit (a drag never pushes one out).
pub fn order_fits(place: Place, shown: &[(Widget, Span)], order: &[Widget]) -> bool {
    let spans: Vec<Span> = order
        .iter()
        .filter_map(|widget| {
            shown
                .iter()
                .find(|(shown, _)| shown == widget)
                .map(|(_, span)| *span)
        })
        .collect();
    fits(place, &spans)
}

/// The `wide` list after making `widget` full (`full`) or half width, in [`Widget::all`] order.
pub fn toggled_wide(wide: &[Widget], widget: Widget, full: bool) -> Vec<Widget> {
    Widget::all()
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

/// A change of one panel's widgets asked for by a command; the panel's buttons make the same ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    /// Add at the end, at half width (the "+").
    Add(Widget),
    /// Take it off the panel (its remove button).
    Remove(Widget),
    /// Put it at this 0-based position of the list (a drag).
    Move(Widget, usize),
    /// Full width (`true`) or half (its width button).
    Wide(Widget, bool),
}

/// The list and the wide list of `place` after `edit`, refused where the panel refuses it:
/// a widget twice, one that is not there, a position past the end, and a change that pushes a
/// shown widget out of the panel or leaves an added one (whose feature runs) without room.
/// `available`: the widgets whose feature runs.
pub fn edited(
    place: Place,
    list: &[Widget],
    wide: &[Widget],
    available: &[Widget],
    edit: Edit,
) -> Result<(Vec<Widget>, Vec<Widget>), String> {
    let panel = place.panel_text();
    let has = |widget: Widget| -> Result<usize, String> {
        list.iter()
            .position(|shown| *shown == widget)
            .ok_or_else(|| {
                let names = names(list);
                let holds = if names.is_empty() {
                    "it has none".to_string()
                } else {
                    format!("it has {}", names.join(", "))
                };
                format!("`{}` is not on {panel}; {holds}", widget.name())
            })
    };
    let (mut new_list, mut new_wide) = (list.to_vec(), wide.to_vec());
    let target = match edit {
        Edit::Add(widget) => {
            if list.contains(&widget) {
                return Err(format!(
                    "`{}` is already on {panel}; move it with `widgets.move`",
                    widget.name()
                ));
            }
            new_list.push(widget);
            new_wide = toggled_wide(wide, widget, false);
            widget
        }
        Edit::Remove(widget) => {
            has(widget)?;
            new_list.retain(|shown| *shown != widget);
            new_wide = toggled_wide(wide, widget, false);
            widget
        }
        Edit::Move(widget, position) => {
            let from = has(widget)?;
            if position >= list.len() {
                return Err(format!(
                    "position {} is past the end: {panel} has {} widgets (positions 1 to {})",
                    position + 1,
                    list.len(),
                    list.len()
                ));
            }
            new_list.remove(from);
            new_list.insert(position, widget);
            widget
        }
        Edit::Wide(widget, full) => {
            has(widget)?;
            new_wide = toggled_wide(wide, widget, full);
            widget
        }
    };
    let before = shown(place, list, wide, available);
    let after = shown(place, &new_list, &new_wide, available);
    let pushed_out = before
        .iter()
        .any(|(widget, _)| *widget != target && !after.iter().any(|(shown, _)| shown == widget));
    let unplaced = matches!(edit, Edit::Add(_) | Edit::Wide(_, true))
        && available.contains(&target)
        && !after.iter().any(|(shown, _)| *shown == target);
    if pushed_out || unplaced {
        return Err(format!(
            "no room: {panel} holds at most {} rows; remove a widget or make one half width first",
            place.max_rows().unwrap_or(usize::MAX)
        ));
    }
    Ok((new_list, new_wide))
}

/// What `widgets.list` answers for `place`: each widget of its list with its position (1 =
/// first), width and whether it shows (and why not), and what "+" offers.
pub fn listing(
    place: Place,
    list: &[Widget],
    wide: &[Widget],
    available: &[Widget],
) -> serde_json::Value {
    let drawn = shown(place, list, wide, available);
    let widgets: Vec<serde_json::Value> = list
        .iter()
        .enumerate()
        .map(|(index, widget)| {
            let mut item = serde_json::json!({
                "position": index + 1,
                "widget": widget.name(),
                "title": widget.title(),
                "wide": wide.contains(widget),
                "shown": drawn.iter().any(|(shown, _)| shown == widget),
            });
            if !available.contains(widget) {
                item["why"] = format!("its feature `{}` is off", widget.feature()).into();
            } else if item["shown"] == false {
                item["why"] = "no room left in the panel".into();
            }
            item
        })
        .collect();
    serde_json::json!({
        "place": place.name(),
        "widgets": widgets,
        "max_rows": place.max_rows(),
        "room": has_room(place, &drawn),
        "addable": names(&addable(list, available)),
    })
}

/// The names under `key` in the section of `place`; `None` when absent or not a list.
fn configured(place: Place, key: &str, settings: &Settings) -> Option<Vec<String>> {
    settings
        .other
        .get(place.section())
        .and_then(|section| section.get(key))
        .and_then(|value| value.as_array())
        .map(|list| {
            list.iter()
                .filter_map(|id| id.as_str().map(str::to_string))
                .collect()
        })
}

pub(crate) fn list_now(place: Place, cx: &App) -> Vec<Widget> {
    list_in(place, settings::get(cx))
}

pub(crate) fn list_in(place: Place, settings: &Settings) -> Vec<Widget> {
    place.list(configured(place, place.list_key(), settings).as_deref())
}

pub(crate) fn wide_now(place: Place, cx: &App) -> Vec<Widget> {
    wide_in(place, settings::get(cx))
}

pub(crate) fn wide_in(place: Place, settings: &Settings) -> Vec<Widget> {
    parse(configured(place, place.wide_key(), settings).as_deref())
}

/// The widgets whose feature runs now.
pub(crate) fn available(cx: &App) -> Vec<Widget> {
    let features = &cx.global::<Features>().0;
    available_in(
        |id| features.is_running(id),
        &toolcrab_platform::capabilities(),
    )
}

/// The widgets whose feature `is_running` and whose own need `capabilities` offers.
pub(crate) fn available_in(
    is_running: impl Fn(&str) -> bool,
    capabilities: &toolcrab_platform::Capabilities,
) -> Vec<Widget> {
    Widget::all()
        .into_iter()
        .filter(|widget| is_running(widget.feature()) && capabilities.offers(widget.needs()))
        .collect()
}

pub fn shown_now(place: Place, cx: &App) -> Vec<(Widget, Span)> {
    shown_in(place, settings::get(cx), &available(cx))
}

/// What the panel of `place` shows with `settings` while the widgets `available` run.
pub(crate) fn shown_in(
    place: Place,
    settings: &Settings,
    available: &[Widget],
) -> Vec<(Widget, Span)> {
    shown(
        place,
        &list_in(place, settings),
        &wide_in(place, settings),
        available,
    )
}

pub fn addable_now(place: Place, cx: &App) -> Vec<Widget> {
    addable(&list_now(place, cx), &available(cx))
}

/// Whether the island's quick strip ends with the "+": the panel is empty and a widget can
/// be added.
pub fn strip_adds(cx: &App) -> bool {
    shown_now(Place::Island, cx).is_empty() && !addable_now(Place::Island, cx).is_empty()
}

/// Saves the list and the wide list of `place` and shows them.
fn save(place: Place, list: &[Widget], wide: &[Widget], cx: &mut App) {
    settings::update(cx, |settings| {
        settings.set_key(place.section(), place.list_key(), names(list));
        settings.set_key(place.section(), place.wide_key(), names(wide));
    });
    apply(place, cx);
}

/// Shows the saved widgets of `place`: once the current event is handled (it may come from
/// inside the panel), rebuilds the island's strip and panel or redraws Home.
pub fn apply(place: Place, cx: &mut App) {
    match place {
        Place::Island => cx.defer(crate::island::reload_quick),
        Place::Home => cx.defer(crate::main_window::refresh),
    }
}

/// Adds `widget` at the end, at half width.
fn add(place: Place, widget: Widget, cx: &mut App) {
    let mut list = list_now(place, cx);
    if list.contains(&widget) {
        return;
    }
    list.push(widget);
    let wide = toggled_wide(&wide_now(place, cx), widget, false);
    save(place, &list, &wide, cx);
}

fn remove(place: Place, widget: Widget, cx: &mut App) {
    let mut list = list_now(place, cx);
    list.retain(|candidate| *candidate != widget);
    let wide = toggled_wide(&wide_now(place, cx), widget, false);
    save(place, &list, &wide, cx);
}

fn set_wide(place: Place, widget: Widget, full: bool, cx: &mut App) {
    let wide = toggled_wide(&wide_now(place, cx), widget, full);
    save(place, &list_now(place, cx), &wide, cx);
}

/// Saves the shown widgets in `order` after a drag; refused when one would no longer fit.
/// Widgets that are not shown (their feature is off) keep their places.
fn set_order(place: Place, order: Vec<Widget>, cx: &mut App) {
    if !order_fits(place, &shown_now(place, cx), &order) {
        return;
    }
    let current = list_now(place, cx);
    let list = merge_subset(&current, &order);
    if list != current {
        save(place, &list, &wide_now(place, cx), cx);
    }
}

/// The "+" with the menu of `addable`, `size` points square.
fn add_button(
    id: &'static str,
    place: Place,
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
        .tooltip(toolcrab_ui::tooltip::text(toolcrab_ui::t!(
            "widgets.panel.add_tooltip"
        )))
        .menu_on_first_click(Anchor::TopLeft, move |menu, _, _| {
            add_menu(menu, place, &addable)
        })
}

/// `menu` with an item per widget of `addable` that adds it to `place`.
fn add_menu(menu: PopupMenu, place: Place, addable: &[Widget]) -> PopupMenu {
    addable.iter().fold(menu, |menu, &widget| {
        menu.item(
            PopupMenuItem::new(widget.label())
                .on_first_click(move |_, _, cx| add(place, widget, cx)),
        )
    })
}

/// The "+" at the end of the island's quick strip while the panel is empty.
pub fn add_quick_item(cx: &mut App) -> QuickItem {
    let addable = addable_now(Place::Island, cx);
    QuickItem {
        id: ADD_ID,
        title_key: toolcrab_ui::key!("widgets.quick.add.title"),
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
            Place::Island,
            self.addable.clone(),
            tokens::QUICK_TOGGLE_WIDTH,
            cx,
        )
    }
}

/// The island's widget panel; `None` while it shows no widget. `show_section` opens a tab of the
/// island.
pub fn panel(show_section: ShowSection, cx: &mut App) -> Option<Panel> {
    let shown = shown_now(Place::Island, cx);
    if shown.is_empty() {
        return None;
    }
    let height = toolcrab_ui::widget_panel_height(rows(&shown, 2).len());
    let addable = addable_now(Place::Island, cx);
    Some(Panel {
        view: panel_view(Place::Island, shown, addable, show_section, cx),
        height,
    })
}

/// The panel of `place` with `shown` and a "+" that offers `addable`. Home draws it also
/// while empty: then it is only the "+".
pub fn panel_view(
    place: Place,
    shown: Vec<(Widget, Span)>,
    addable: Vec<Widget>,
    show_section: ShowSection,
    cx: &mut App,
) -> AnyView {
    let views = shown
        .iter()
        .map(|(widget, _)| view(*widget, show_section.clone(), cx))
        .collect();
    cx.new(|_| PanelView {
        place,
        shown,
        views,
        addable,
    })
    .into()
}

/// The compact view of `widget`, built by its feature.
fn view(widget: Widget, show_section: ShowSection, cx: &mut App) -> AnyView {
    let ui = cx.global::<UiRegistry>().get(widget.feature()).cloned();
    ui.and_then(|ui| ui.build_widget(widget.name(), &show_section, cx))
        .unwrap_or_else(|| cx.new(|_| Unknown).into())
}

/// The view of a widget no feature builds (a config from another version); never drawn, as
/// [`available`] leaves such widgets out.
struct Unknown;

impl Render for Unknown {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

fn remove_tooltip(widget: Widget) -> String {
    toolcrab_ui::t!("widgets.panel.remove", title = widget.label())
}

/// The width button's tooltip: what it switches to, or why it cannot.
fn width_tooltip(full: bool, toggles: bool) -> String {
    match (full, toggles) {
        (true, _) => toolcrab_ui::t!("widgets.panel.half_width"),
        (false, true) => toolcrab_ui::t!("widgets.panel.full_width"),
        (false, false) => toolcrab_ui::t!("widgets.panel.full_width_no_room"),
    }
}

struct PanelView {
    place: Place,
    shown: Vec<(Widget, Span)>,
    /// One per shown widget, in the same order.
    views: Vec<AnyView>,
    addable: Vec<Widget>,
}

impl PanelView {
    /// The shown widget at `index` with its hover buttons (remove, width), draggable.
    ///
    /// Decision record: `docs/adr/0074-theme-and-translucent-windows.md`.
    fn item(&self, index: usize, order: &Sortable, cx: &App) -> gpui::AnyElement {
        let (widget, span) = self.shown[index];
        let group = SharedString::from(format!("widget-{}", widget.name()));
        let full = span == Span::Full;
        let place = self.place;
        let toggles = can_toggle(place, &self.shown, index);
        let remove_button = Button::new(SharedString::from(format!(
            "widget-remove-{}",
            widget.name()
        )))
        .icon(Lucide::X)
        .ghost()
        .xsmall()
        .size(px(tokens::WIDGET_CONTROL))
        .tab_stop(true)
        .tooltip(toolcrab_ui::tooltip::text(remove_tooltip(widget)))
        .debug_selector(move || format!("widget-remove-{}", widget.name()))
        .on_first_click(move |_, _, cx| remove(place, widget, cx));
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
            .tooltip(toolcrab_ui::tooltip::text(width_tooltip(full, toggles)))
            .debug_selector(move || format!("widget-wide-{}", widget.name()))
            .on_first_click(move |_, _, cx| set_wide(place, widget, !full, cx));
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
            .bg(toolcrab_ui::group_fill(cx))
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
            widget.label(),
            None,
            body,
            |item| item.flex_1().min_w_0().h_full(),
            cx,
        )
    }
}

impl Render for PanelView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let place = self.place;
        let order = Sortable::new(
            place.sortable_id(),
            self.shown
                .iter()
                .map(|(widget, _)| SharedString::from(widget.name()))
                .collect(),
            Axis::Horizontal,
            Rc::new(move |order, _, cx| {
                let order = order
                    .iter()
                    .filter_map(|name| Widget::from_name(name))
                    .collect();
                set_order(place, order, cx);
            }),
        );
        let index_of = |widget: Widget| {
            self.shown
                .iter()
                .position(|(shown, _)| *shown == widget)
                .unwrap_or_default()
        };
        let plus = (has_room(place, &self.shown) && !self.addable.is_empty()).then(|| {
            h_flex()
                .flex_none()
                .h_full()
                .items_center()
                .child(add_button(
                    "widgets-add",
                    place,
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
        match rows.pop() {
            Some(last) => rows.push(last.children(plus)),
            None => rows.extend(plus.map(|plus| h_flex().h(px(tokens::WIDGET_HEIGHT)).child(plus))),
        }
        v_flex()
            .w_full()
            .child(v_flex().gap(px(tokens::WIDGET_GAP)).children(rows))
            .when(place == Place::Island, |panel| {
                panel.h_full().child(toolcrab_ui::divider(cx))
            })
    }
}

#[cfg(test)]
#[expect(
    non_upper_case_globals,
    reason = "the widgets are written like the variants of `Span` that they are paired with"
)]
mod tests {
    use gpui::{Entity, Pixels, Point, TestAppContext, VisualTestContext, point};

    use super::*;
    use crate::settings_window::agents_page::tests::click;
    use Span::*;

    const Cpu: Widget = Widget("cpu");
    const Gpu: Widget = Widget("gpu");
    const Memory: Widget = Widget("memory");
    const Media: Widget = Widget("media");
    const Timer: Widget = Widget("timer");
    const Output: Widget = Widget("output");

    fn list(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    const ALL: [Widget; 6] = [Cpu, Gpu, Memory, Media, Timer, Output];

    #[test]
    fn the_features_declare_every_widget_in_menu_order() {
        assert_eq!(Widget::all(), ALL);
    }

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
        settings.set_key("island", "widgets", names(&[Timer, Gpu]));
        let read = settings.other["island"]["widgets"]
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
        let half = |list: &[Widget]| shown(Place::Island, list, &[], &ALL);
        assert!(half(&[]).is_empty());
        assert_eq!(half(&[Cpu]), [(Cpu, Half)]);
        assert_eq!(
            half(&[Cpu, Gpu, Memory, Media, Timer]),
            [(Cpu, Half), (Gpu, Half), (Memory, Half), (Media, Half)],
            "four halves fill two rows; the fifth is not drawn"
        );
        assert_eq!(
            shown(Place::Island, &[Cpu, Gpu, Memory], &[Cpu, Gpu], &ALL),
            [(Cpu, Full), (Gpu, Full)],
            "two full rows: nothing more"
        );
        assert_eq!(
            shown(Place::Island, &[Cpu, Gpu, Memory, Media], &[Gpu], &ALL),
            [(Cpu, Half), (Gpu, Full)],
            "a half, then a full: two rows already; the rest wait"
        );
        assert_eq!(
            shown(Place::Island, &[Cpu, Media, Gpu], &[Media], &ALL),
            [(Cpu, Half), (Media, Full)],
            "stops at the first that does not fit"
        );
    }

    #[test]
    fn widgets_of_stopped_features_take_no_room() {
        let running = [Media, Timer, Output];
        assert_eq!(
            shown(
                Place::Island,
                &[Cpu, Gpu, Memory, Media, Timer],
                &[],
                &running
            ),
            [(Media, Half), (Timer, Half)]
        );
        assert!(shown(Place::Island, &[Cpu], &[], &[]).is_empty());
        assert_eq!(addable(&[Media], &running), [Timer, Output]);
        assert!(addable(&[], &[]).is_empty(), "nothing runs: no menu, no +");
        assert_eq!(addable(&[], &ALL), ALL, "every widget when none is added");
        assert!(addable(&ALL, &ALL).is_empty());
    }

    #[test]
    fn the_plus_stays_while_a_half_widget_still_fits() {
        assert!(has_room(Place::Island, &[]));
        assert!(has_room(Place::Island, &[(Cpu, Half)]));
        assert!(has_room(Place::Island, &[(Cpu, Full)]));
        assert!(
            has_room(Place::Island, &[(Cpu, Half), (Gpu, Half)]),
            "a second row"
        );
        assert!(has_room(
            Place::Island,
            &[(Cpu, Half), (Gpu, Half), (Memory, Half)]
        ));
        assert!(!has_room(
            Place::Island,
            &[(Cpu, Half), (Gpu, Half), (Memory, Half), (Media, Half)]
        ));
        assert!(!has_room(Place::Island, &[(Cpu, Full), (Gpu, Full)]));
        assert!(
            !has_room(Place::Island, &[(Cpu, Half), (Gpu, Full)]),
            "the third row is refused"
        );
        assert!(
            has_room(Place::Island, &[(Cpu, Full), (Gpu, Half)]),
            "beside the lone half"
        );
    }

    #[test]
    fn a_width_change_that_would_push_a_widget_out_is_refused() {
        let pair_and_full = [(Cpu, Half), (Gpu, Half), (Memory, Full)];
        assert!(
            !can_toggle(Place::Island, &pair_and_full, 0),
            "the pair would break into two rows"
        );
        assert!(
            can_toggle(Place::Island, &pair_and_full, 2),
            "full to half always fits"
        );
        assert!(can_toggle(Place::Island, &[(Cpu, Half)], 0));
        assert!(can_toggle(Place::Island, &[(Cpu, Half), (Gpu, Half)], 1));
        assert!(can_toggle(Place::Island, &[(Cpu, Full), (Gpu, Full)], 1));
        assert!(
            !can_toggle(Place::Island, &[(Cpu, Half)], 1),
            "no such widget"
        );
        assert!(!can_toggle(Place::Island, &[], 0));
    }

    #[test]
    fn a_drag_that_would_push_a_widget_out_is_refused() {
        let shown = [(Cpu, Half), (Gpu, Half), (Memory, Full)];
        assert!(order_fits(Place::Island, &shown, &[Gpu, Cpu, Memory]));
        assert!(order_fits(Place::Island, &shown, &[Memory, Cpu, Gpu]));
        assert!(
            !order_fits(Place::Island, &shown, &[Cpu, Memory, Gpu]),
            "the full one between the halves needs three rows"
        );
        assert!(order_fits(Place::Island, &[], &[]));
        assert_eq!(
            merge_subset(&[Cpu, Timer, Gpu], &[Gpu, Cpu]),
            [Gpu, Timer, Cpu],
            "a hidden widget keeps its place"
        );
    }

    #[test]
    fn home_defaults_to_the_monitor_cards_only_when_its_key_is_absent() {
        assert_eq!(Place::Home.list(None), [Cpu, Gpu, Memory]);
        assert!(
            Place::Home.list(Some(&[])).is_empty(),
            "an empty list stays empty"
        );
        assert!(
            Place::Island.list(None).is_empty(),
            "the island has no default"
        );
        assert_eq!(
            Place::Home.list(Some(&list(&["timer", "nope", "TIMER", "gpu"]))),
            [Timer, Gpu],
            "unknown and repeated ids are skipped as on the island"
        );
        assert!(
            Place::Home.list(Some(&list(&["nope"]))).is_empty(),
            "only unknown ids: empty, not the default"
        );
        assert!(
            shown(Place::Home, &Place::Home.list(None), &[], &[Media, Timer]).is_empty(),
            "the default cards wait while the monitor is off"
        );
        assert_eq!(
            shown(Place::Home, &Place::Home.list(None), &[Gpu], &ALL),
            [(Cpu, Half), (Gpu, Full), (Memory, Half)]
        );
    }

    #[test]
    fn home_shows_every_row_and_never_refuses_room() {
        let every = shown(Place::Home, &ALL, &[], &ALL);
        assert_eq!(every.len(), 6, "three rows of halves");
        assert_eq!(row_count(&spans_of(&every)), 3);
        let all_full = shown(Place::Home, &ALL, &ALL, &ALL);
        assert_eq!(all_full.len(), 6);
        assert!(all_full.iter().all(|(_, span)| *span == Full));
        assert!(has_room(Place::Home, &all_full), "a seventh row is fine");
        assert!(
            can_toggle(Place::Home, &every, 0),
            "breaking a pair is fine"
        );
        assert!(order_fits(Place::Home, &every, &[Cpu, Media, Gpu]));
        assert!(fits(Place::Home, &[Full; 40]));
        assert!(!can_toggle(Place::Home, &every, 6), "no such widget");
    }

    #[test]
    fn the_island_still_refuses_a_third_row_where_home_takes_it() {
        let two_rows = [(Cpu, Half), (Gpu, Full)];
        assert!(!has_room(Place::Island, &two_rows));
        assert!(has_room(Place::Home, &two_rows));
        assert!(fits(Place::Island, &[Full, Full]));
        assert!(!fits(Place::Island, &[Full, Full, Half]));
        assert!(fits(Place::Home, &[Full, Full, Half]));
        assert_eq!(
            shown(Place::Island, &[Cpu, Gpu, Memory], &[Cpu, Gpu], &ALL).len(),
            2
        );
        assert_eq!(
            shown(Place::Home, &[Cpu, Gpu, Memory], &[Cpu, Gpu], &ALL).len(),
            3
        );
    }

    #[test]
    fn each_place_has_its_own_keys() {
        assert_eq!(
            (
                Place::Island.section(),
                Place::Island.list_key(),
                Place::Island.wide_key()
            ),
            ("island", "widgets", "wide_widgets")
        );
        assert_eq!(
            (
                Place::Home.section(),
                Place::Home.list_key(),
                Place::Home.wide_key()
            ),
            ("window", "home_widgets", "home_wide_widgets")
        );
        assert_ne!(Place::Island.sortable_id(), Place::Home.sortable_id());
    }

    #[test]
    fn the_wide_list_toggles_in_a_fixed_order_and_holds_each_once() {
        assert_eq!(toggled_wide(&[], Media, true), [Media]);
        assert_eq!(toggled_wide(&[Media], Cpu, true), [Cpu, Media]);
        assert_eq!(toggled_wide(&[Media], Media, true), [Media], "twice: once");
        assert!(toggled_wide(&[Media], Media, false).is_empty());
        assert_eq!(toggled_wide(&[Cpu], Media, false), [Cpu]);
    }

    fn edit(
        place: Place,
        list: &[Widget],
        wide: &[Widget],
        edit: Edit,
    ) -> Result<(Vec<Widget>, Vec<Widget>), String> {
        edited(place, list, wide, &ALL, edit)
    }

    #[test]
    fn a_command_adds_at_the_end_once_and_only_with_room_in_the_island() {
        assert_eq!(
            edit(Place::Home, &[], &[], Edit::Add(Gpu)),
            Ok((vec![Gpu], vec![])),
            "empty list"
        );
        assert_eq!(
            edit(Place::Home, &[Cpu], &[Cpu], Edit::Add(Media)),
            Ok((vec![Cpu, Media], vec![Cpu]))
        );
        let error = edit(Place::Home, &[Cpu, Gpu], &[], Edit::Add(Gpu)).unwrap_err();
        assert!(
            error.starts_with("`gpu` is already on the widget panel on Home"),
            "{error}"
        );
        let full = [Cpu, Gpu, Memory, Media];
        let error = edit(Place::Island, &full, &[], Edit::Add(Timer)).unwrap_err();
        assert!(
            error.starts_with("no room: the island's widget panel holds at most 2 rows"),
            "{error}"
        );
        assert!(
            edit(Place::Home, &full, &[], Edit::Add(Timer)).is_ok(),
            "Home has no limit"
        );
        let without_timer: Vec<Widget> = ALL.into_iter().filter(|w| *w != Timer).collect();
        assert_eq!(
            edited(Place::Island, &full, &[], &without_timer, Edit::Add(Timer)),
            Ok((vec![Cpu, Gpu, Memory, Media, Timer], vec![])),
            "its feature is off: kept for later"
        );
    }

    #[test]
    fn a_command_removes_and_says_what_the_panel_has() {
        assert_eq!(
            edit(Place::Island, &[Cpu, Media], &[Media], Edit::Remove(Media)),
            Ok((vec![Cpu], vec![]))
        );
        assert_eq!(
            edit(Place::Island, &[Cpu, Media], &[], Edit::Remove(Cpu)),
            Ok((vec![Media], vec![])),
            "the first"
        );
        assert_eq!(
            edit(Place::Island, &[Cpu, Media], &[], Edit::Remove(Gpu)),
            Err("`gpu` is not on the island's widget panel; it has cpu, media".into())
        );
        assert_eq!(
            edit(Place::Home, &[], &[], Edit::Remove(Gpu)),
            Err("`gpu` is not on the widget panel on Home; it has none".into())
        );
    }

    #[test]
    fn a_command_moves_to_the_first_the_last_and_not_past_the_end() {
        let list = [Cpu, Gpu, Memory];
        assert_eq!(
            edit(Place::Home, &list, &[], Edit::Move(Memory, 0)),
            Ok((vec![Memory, Cpu, Gpu], vec![]))
        );
        assert_eq!(
            edit(Place::Home, &list, &[], Edit::Move(Cpu, 2)),
            Ok((vec![Gpu, Memory, Cpu], vec![]))
        );
        assert_eq!(
            edit(Place::Home, &list, &[], Edit::Move(Gpu, 1)),
            Ok((list.to_vec(), vec![])),
            "in place"
        );
        assert_eq!(
            edit(Place::Home, &list, &[], Edit::Move(Cpu, 3)),
            Err("position 4 is past the end: the widget panel on Home has 3 widgets (positions 1 to 3)".into())
        );
        assert!(
            edit(Place::Home, &list, &[], Edit::Move(Timer, 0)).is_err(),
            "not there"
        );
        let error = edit(
            Place::Island,
            &[Cpu, Gpu, Memory],
            &[Cpu, Gpu],
            Edit::Move(Memory, 0),
        )
        .unwrap_err();
        assert!(
            error.starts_with("no room"),
            "a hidden one pushes a shown one out: {error}"
        );
    }

    #[test]
    fn a_command_sets_the_width_unless_it_pushes_a_widget_out() {
        assert_eq!(
            edit(Place::Island, &[Cpu, Gpu], &[], Edit::Wide(Gpu, true)),
            Ok((vec![Cpu, Gpu], vec![Gpu]))
        );
        assert_eq!(
            edit(Place::Island, &[Cpu, Gpu], &[Gpu], Edit::Wide(Gpu, false)),
            Ok((vec![Cpu, Gpu], vec![]))
        );
        assert_eq!(
            edit(Place::Island, &[Cpu], &[Cpu], Edit::Wide(Cpu, true)),
            Ok((vec![Cpu], vec![Cpu])),
            "twice"
        );
        let error = edit(
            Place::Island,
            &[Cpu, Gpu, Memory, Media],
            &[],
            Edit::Wide(Cpu, true),
        )
        .unwrap_err();
        assert!(error.starts_with("no room"), "{error}");
        assert!(
            edit(
                Place::Home,
                &[Cpu, Gpu, Memory, Media],
                &[],
                Edit::Wide(Cpu, true)
            )
            .is_ok()
        );
        assert!(
            edit(Place::Island, &[Cpu], &[], Edit::Wide(Gpu, true)).is_err(),
            "not there"
        );
    }

    #[test]
    fn the_listing_shows_positions_widths_and_why_a_widget_is_hidden() {
        let available = [Cpu, Gpu, Memory, Media];
        let shown = listing(
            Place::Island,
            &[Cpu, Gpu, Memory, Timer, Media],
            &[Cpu],
            &available,
        );
        let widgets = shown["widgets"].as_array().unwrap();
        assert_eq!(widgets[0]["position"], 1);
        assert_eq!(widgets[0]["wide"], true);
        assert_eq!(widgets[0]["shown"], true);
        assert!(widgets[0].get("why").is_none());
        assert_eq!(widgets[3]["why"], "its feature `timer` is off");
        assert_eq!(widgets[4]["shown"], false);
        assert_eq!(widgets[4]["why"], "no room left in the panel");
        assert_eq!(shown["room"], false);
        assert_eq!(shown["max_rows"], 2);
        assert_eq!(shown["addable"], serde_json::json!([]));
        let empty = listing(Place::Home, &[], &[], &available);
        assert_eq!(empty["widgets"], serde_json::json!([]));
        assert_eq!(empty["max_rows"], serde_json::Value::Null);
        assert_eq!(empty["room"], true);
        assert_eq!(
            empty["addable"],
            serde_json::json!(["cpu", "gpu", "memory", "media"])
        );
    }

    #[test]
    fn every_place_round_trips_through_its_name() {
        for place in [Place::Island, Place::Home] {
            assert_eq!(Place::from_name(place.name()), Some(place));
        }
        assert_eq!(Place::from_name("popover"), None);
        assert_eq!(Place::from_name("Island"), None);
    }

    #[test]
    fn the_ui_titles_match_the_english_ones_the_commands_print() {
        for widget in ALL {
            assert_eq!(widget.label(), widget.title(), "{widget:?}");
        }
        assert_eq!(remove_tooltip(Cpu), "Remove CPU load");
        assert_eq!(remove_tooltip(Output), "Remove Output device");
    }

    #[test]
    fn the_width_tooltip_says_what_a_click_does_or_why_it_cannot() {
        assert_eq!(width_tooltip(true, true), "Half width");
        assert_eq!(
            width_tooltip(true, false),
            "Half width",
            "a full one can always shrink"
        );
        assert_eq!(width_tooltip(false, true), "Full width");
        assert_eq!(
            width_tooltip(false, false),
            "Full width (no room left in the panel)"
        );
    }

    fn start(ids: &[&str], cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            settings::store_for_test(cx, Settings::default());
            let place = Place::Home;
            settings::update(cx, |settings| {
                settings.set_key(place.section(), place.list_key(), list(ids));
            });
        });
    }

    /// Home's panel with every widget running, in a window.
    fn home(cx: &mut TestAppContext) -> (Entity<PanelView>, &mut VisualTestContext) {
        let (panel, window) = cx.add_window_view(|_, _| PanelView {
            place: Place::Home,
            shown: Vec::new(),
            views: Vec::new(),
            addable: Vec::new(),
        });
        redraw(&panel, window);
        (panel, window)
    }

    /// Draws the panel as it is saved now.
    fn redraw(panel: &Entity<PanelView>, window: &mut VisualTestContext) {
        panel.update(window, |panel, cx| {
            panel.shown = shown_in(Place::Home, settings::get(cx), &ALL);
            panel.views = panel
                .shown
                .iter()
                .map(|_| cx.new(|_| Unknown).into())
                .collect();
            cx.notify();
        });
        window.run_until_parked();
    }

    fn centre(window: &mut VisualTestContext, selector: &'static str) -> Point<Pixels> {
        window.debug_bounds(selector).expect(selector).center()
    }

    #[gpui::test]
    fn a_double_click_on_remove_keeps_the_widget_that_moves_under_the_pointer(
        cx: &mut TestAppContext,
    ) {
        start(&["cpu", "gpu", "memory"], cx);
        let (panel, window) = home(cx);
        let at = centre(window, "widget-remove-cpu");
        for (click_count, left) in [
            (1, vec![Gpu, Memory]),
            (2, vec![Gpu, Memory]),
            (3, vec![Gpu, Memory]),
            (1, vec![Memory]),
        ] {
            click(window, at, click_count);
            redraw(&panel, window);
            assert_eq!(
                window.update(|_, cx| list_now(Place::Home, cx)),
                left,
                "click {click_count}"
            );
            if left.len() == 2 {
                assert_eq!(centre(window, "widget-remove-gpu"), at, "it took the place");
            }
        }
    }

    #[gpui::test]
    fn a_double_click_on_the_width_widens_once_and_the_next_click_narrows(cx: &mut TestAppContext) {
        start(&["cpu"], cx);
        let (panel, window) = home(cx);
        let at = centre(window, "widget-wide-cpu");
        for (click_count, wide) in [(1, vec![Cpu]), (2, vec![Cpu]), (1, vec![]), (2, vec![])] {
            click(window, at, click_count);
            redraw(&panel, window);
            assert_eq!(
                window.update(|_, cx| wide_now(Place::Home, cx)),
                wide,
                "click {click_count}"
            );
            assert_eq!(centre(window, "widget-wide-cpu"), at, "it stays in place");
        }
    }

    struct AddToHome;

    impl Render for AddToHome {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let button = add_button("add", Place::Home, vec![Gpu, Memory], 20.0, cx);
            div()
                .flex()
                .items_start()
                .child(div().debug_selector(|| "widgets-add".into()).child(button))
        }
    }

    #[gpui::test]
    fn a_double_click_on_the_plus_leaves_its_list_open(cx: &mut TestAppContext) {
        start(&["cpu"], cx);
        let (_, window) = cx.add_window_view(|_, _| AddToHome);
        window.run_until_parked();
        let plus = window.debug_bounds("widgets-add").unwrap();
        let first_item = point(plus.left() + px(20.0), plus.bottom() + px(20.0));
        for click_count in [1, 2] {
            click(window, plus.center(), click_count);
        }
        click(window, first_item, 1);
        assert_eq!(
            window.update(|_, cx| list_now(Place::Home, cx)),
            [Cpu, Gpu],
            "the list was open"
        );
    }

    struct AddList(Entity<PopupMenu>);

    impl Render for AddList {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    #[gpui::test]
    fn the_second_click_of_a_row_that_opened_the_add_list_adds_nothing(cx: &mut TestAppContext) {
        start(&["cpu"], cx);
        let (_, window) = cx.add_window_view(|window, cx| {
            AddList(PopupMenu::build(window, cx, |menu, _, _| {
                add_menu(menu, Place::Home, &[Gpu, Memory])
            }))
        });
        window.run_until_parked();
        let first_item = point(px(20.0), px(16.0));
        for (click_count, shown) in [(2, vec![Cpu]), (3, vec![Cpu]), (1, vec![Cpu, Gpu])] {
            click(window, first_item, click_count);
            assert_eq!(
                window.update(|_, cx| list_now(Place::Home, cx)),
                shown,
                "click {click_count}"
            );
        }
    }
}
