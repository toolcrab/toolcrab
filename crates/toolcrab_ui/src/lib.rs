//! UI pieces shared by the app and the feature crates: design tokens (sizes only; colours come from
//! gpui-component's theme), an icon button with a tooltip, the app's extra icons, and the
//! description of a popover section, reorder by drag ([`sortable`]), the user's plain copy of a
//! text ([`copy`]), which clicks of a double click a button takes ([`clicks`]), pasting what a choice copied ([`paste`]), a feature's floating panel window
//! ([`panel`]), who asked for what a window shows ([`opener`]), the state row of a downloaded model
//! ([`model_block`]), the sentence that says why something failed ([`failure_line`]), and the UI
//! texts in the user's language ([`i18n`], with the [`t!`](crate::t) and [`tn!`](crate::tn) macros).
//!
//! Decision record: `docs/adr/0057-gpui-and-toolkit-workarounds.md`.

/// A key binding with the platform's primary modifier, for `KeyBinding::new`:
/// `primary!("q")` is `"cmd-q"` on macOS and `"ctrl-q"` elsewhere. The one place that maps it.
#[cfg(target_os = "macos")]
#[macro_export]
macro_rules! primary {
    ($keys:literal) => {
        concat!("cmd-", $keys)
    };
}

/// A key binding with the platform's primary modifier, for `KeyBinding::new`:
/// `primary!("q")` is `"cmd-q"` on macOS and `"ctrl-q"` elsewhere. The one place that maps it.
#[cfg(not(target_os = "macos"))]
#[macro_export]
macro_rules! primary {
    ($keys:literal) => {
        concat!("ctrl-", $keys)
    };
}

pub mod action_row;
pub mod attention;
pub mod capture;
pub mod clicks;
pub mod copy;
pub mod escape;
pub mod failure_line;
pub mod fault;
pub mod feature;
pub mod follow;
pub mod glass;
pub mod host;
pub mod hotkeys;
pub mod i18n;
pub mod layout;
pub mod model_block;
pub mod opener;
pub mod panel;
pub mod paste;
pub mod permission;
pub mod phrase;
pub mod playback;
pub mod popup_tip;
pub mod rows;
pub mod scroll;
pub mod seek;
pub mod settings_page;
pub mod sortable;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;
pub mod tooltip;

use std::borrow::Cow;
use std::ops::Range;
use std::rc::Rc;

use gpui::IntoElement;
use gpui::prelude::*;
use gpui::{AnyView, App, AssetSource, ElementId, Pixels, SharedString, Styled, Window, div, px};
use gpui_component::Icon;
use gpui_component::Sizable;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Selectable, h_flex, v_flex};

use crate::clicks::OnFirstClick;
/// The full Lucide icon set (gpui-component's `IconName` has only a few of them).
pub use gpui_kit_assets::IconName as Lucide;

/// Sizes in points. Controls that come from gpui-component keep its own scale; these tokens
/// are where that scale has no value or the layout must know a height in advance.
pub mod tokens {
    /// Popover width: this OS's ([`toolcrab_platform::sizes`]).
    pub const PANEL_WIDTH: f32 = toolcrab_platform::sizes::PANEL_WIDTH;
    /// Padding inside the popover.
    pub const PANEL_PADDING: f32 = 12.0;
    /// Space between the popover's blocks (tabs, search, list, footer).
    pub const GAP: f32 = 8.0;
    /// Space between two list rows.
    pub const ROW_GAP: f32 = 2.0;
    /// Height of one list row (gpui-component's medium row height).
    pub const ROW_HEIGHT: f32 = 32.0;
    /// The least width of a row's text beside its controls: when they leave it less, they go
    /// under it.
    ///
    /// Decision record: `docs/adr/0096-section-and-row-layout.md`.
    pub const ROW_TEXT_MIN_WIDTH: f32 = 100.0;
    /// Height of the search field (gpui-component's small input).
    pub const SEARCH_HEIGHT: f32 = 24.0;
    /// Height of the "nothing here" text block.
    pub const EMPTY_STATE_HEIGHT: f32 = 64.0;
    pub const FOOTER_BUTTON_HEIGHT: f32 = 28.0;
    /// Square size of an icon button.
    pub const ICON_BUTTON: f32 = 22.0;
    /// Corner radius of rows and other small controls drawn by the app.
    pub const RADIUS_CONTROL: f32 = 8.0;
    /// Corner radius of a floating panel.
    pub const RADIUS_PANEL: f32 = 12.0;
    /// Body text size in lists.
    pub const TEXT_BODY: f32 = 13.0;
    /// Secondary text (times, hints).
    pub const TEXT_SMALL: f32 = 11.0;
    /// The popover never grows closer than this to the bottom of the visible screen.
    pub const SCREEN_MARGIN: f32 = 28.0;
    /// The popover is at most this share of the visible screen height (without menu bar and
    /// Dock); longer content scrolls.
    pub const POPOVER_MAX_SCREEN_FRACTION: f32 = 0.5;
    /// The popover is never shorter than this, unless the screen is.
    pub const MIN_PANEL_HEIGHT: f32 = 220.0;
    pub const MIXER_ROW_HEIGHT: f32 = 32.0;
    /// App icon size in the mixer.
    pub const APP_ICON: f32 = 20.0;
    /// Square size of a tab button in the popover's section strip.
    pub const TAB_BUTTON: f32 = 26.0;
    /// Diameter of the warning mark on a tab ([`crate::warning_mark`]).
    pub const TAB_MARK: f32 = 7.0;
    /// Height of an inline notice (for example a missing permission).
    pub const NOTICE_HEIGHT: f32 = 84.0;
    /// Height of a floating panel's top row ([`crate::panel_top_row`]).
    pub const PANEL_TOP_ROW: f32 = 32.0;

    /// A clipboard card in the island: size, the bar at its bottom, the space between cards.
    pub const CARD_WIDTH: f32 = 150.0;
    pub const CARD_HEIGHT: f32 = 186.0;
    pub const CARD_BAR_HEIGHT: f32 = 30.0;
    /// The dim line above the bar: what a click does, and the ⌘N hint.
    pub const CARD_HINT_HEIGHT: f32 = 16.0;
    pub const CARD_GAP: f32 = 8.0;
    /// Text size and the most lines a text card shows.
    pub const CARD_TEXT: f32 = 12.0;
    pub const CARD_TEXT_LINES: usize = 7;
    /// The large image preview in the island at most.
    pub const PREVIEW_MAX_WIDTH: f32 = 420.0;
    pub const PREVIEW_MAX_HEIGHT: f32 = 300.0;
    /// Width of the soft fade that shows more cards past an edge.
    pub const EDGE_FADE: f32 = 28.0;

    /// The quick strip above the tabs: item height, a toggle's width, the space between items,
    /// and the narrowest an indicator (icon and short text) is laid out at.
    pub const QUICK_ITEM_HEIGHT: f32 = 26.0;
    pub const QUICK_TOGGLE_WIDTH: f32 = 26.0;
    pub const QUICK_GAP: f32 = 6.0;
    pub const QUICK_INDICATOR_MIN_WIDTH: f32 = 64.0;
    /// Width of one character of an indicator's text, for laying it out before it is drawn.
    pub const QUICK_CHAR_WIDTH: f32 = 7.0;
    /// A container of same-kind quick items: its padding around them and the space between two of
    /// them inside it (the space between containers is [`QUICK_GAP`]).
    pub const QUICK_GROUP_PADDING: f32 = 2.0;
    pub const QUICK_GROUP_GAP: f32 = 2.0;
    /// One row of the quick strip: a container's height.
    pub const QUICK_ROW_HEIGHT: f32 = QUICK_ITEM_HEIGHT + 2.0 * QUICK_GROUP_PADDING;
    /// The hairline between the quick strip and the tabs, and the space above it (below it is the
    /// panel's [`GAP`]).
    pub const DIVIDER: f32 = 1.0;
    pub const QUICK_DIVIDER_SPACE: f32 = 6.0;

    /// The island's widget panel (below the quick strip, closed by the same divider): a
    /// widget's height and padding, the space between widgets, the most rows, and the square
    /// size of a widget's hover buttons (remove, width) and of the panel's "+".
    pub const WIDGET_HEIGHT: f32 = 44.0;
    pub const WIDGET_PADDING: f32 = 6.0;
    pub const WIDGET_GAP: f32 = 6.0;
    pub const WIDGET_ROWS: usize = 2;
    pub const WIDGET_CONTROL: f32 = 16.0;

    /// The main window (tools and settings): its first and smallest size, the sidebar width,
    /// the padding around a tool, and the row pinned at the bottom of the sidebar (divider,
    /// gap, one sidebar row of 28, bottom padding).
    pub const WINDOW_WIDTH: f32 = 780.0;
    pub const WINDOW_HEIGHT: f32 = 560.0;
    pub const WINDOW_MIN_WIDTH: f32 = 640.0;
    pub const WINDOW_MIN_HEIGHT: f32 = 420.0;
    pub const WINDOW_SIDEBAR: f32 = 200.0;
    pub const WINDOW_PADDING: f32 = 16.0;
    pub const WINDOW_PINNED_ROW: f32 = 49.0;
    /// The app icon's image at the top of the main window's sidebar (its tile is
    /// [`crate::APP_ICON_TILE`] of that, about 64), and the height of that header (tile, top
    /// padding and a small gap before the first label).
    pub const WINDOW_APP_ICON: f32 = 80.0;
    pub const WINDOW_SIDEBAR_HEADER: f32 = 84.0;

    const _: () = assert!(ROW_HEIGHT > ICON_BUTTON, "an icon button must fit in a row");
    const _: () = assert!(
        CARD_HEIGHT - CARD_BAR_HEIGHT - CARD_HINT_HEIGHT >= 120.0,
        "a card keeps room for its preview above the hint line and the bar"
    );
    const _: () = assert!(
        2.0 * QUICK_GROUP_PADDING + QUICK_DIVIDER_SPACE + DIVIDER < 12.0,
        "the containers and the divider add little to a one-row strip"
    );
    const _: () = assert!(
        2.0 * WIDGET_CONTROL <= WIDGET_HEIGHT - 2.0 * WIDGET_PADDING,
        "a widget's two hover buttons stack inside its padding"
    );
    const _: () = assert!(
        QUICK_ITEM_HEIGHT <= WIDGET_HEIGHT - 2.0 * WIDGET_PADDING,
        "a quick item fits a widget"
    );
    const _: () = {
        let widths = toolcrab_platform::sizes::PANEL_WIDTHS;
        let mut at = 0;
        while at < widths.len() {
            assert!(
                WINDOW_MIN_WIDTH - WINDOW_SIDEBAR - 2.0 * WINDOW_PADDING > widths[at],
                "the smallest window still leaves a tool wider than the popover, on every OS"
            );
            at += 1;
        }
    };
}

/// A small ghost button showing only `icon`, with `tooltip` naming the action and its key, also
/// its name for assistive technology.
pub fn icon_button(
    id: impl Into<ElementId>,
    icon: impl Into<Icon>,
    tooltip: impl Into<SharedString>,
) -> Button {
    let tooltip = tooltip.into();
    labelled_icon_button(id, icon, tooltip.clone()).tooltip(crate::tooltip::text(tooltip))
}

/// [`icon_button`] without a tooltip, for a caller that shows it its own way
/// ([`popup_tip::PopupTips::tipped`]): `label` names the action for assistive technology.
pub fn labelled_icon_button(
    id: impl Into<ElementId>,
    icon: impl Into<Icon>,
    label: impl Into<SharedString>,
) -> Button {
    Button::new(id)
        .icon(icon)
        .ghost()
        .xsmall()
        .size(gpui::px(tokens::ICON_BUTTON))
        .accessibility_label(label)
}

/// The name for assistive technology of a button showing `label` whose tooltip says more.
pub fn named(label: &str, tooltip: &str) -> SharedString {
    format!("{label}: {tooltip}").into()
}

/// The width in points of `text` on one line in the theme's font at `size`: the sum of each
/// char shaped alone, which kerning only narrows.
/// Needs no window and is not rounded; [`line_width`] is the exact width a window draws.
pub fn text_width(text: &str, size: Pixels, cx: &App) -> f64 {
    let text_system = cx.text_system();
    let font = text_system.resolve_font(&gpui::font(cx.theme().font_family.clone()));
    text.chars()
        .map(|ch| f64::from(f32::from(text_system.layout_width(font, size, ch))))
        .sum()
}

/// The width in points of `text` shaped as one line in `font` at `size` by `window`, rounded up
/// to a whole point; [`text_width`] is the windowless estimate in the theme's font.
pub fn line_width(text: &str, font: gpui::Font, size: Pixels, window: &Window) -> f32 {
    line_width_in(text, font, size, window.text_system())
}

/// [`line_width`] without a window: `WindowTextSystem::new(cx.text_system().clone())` shapes as
/// every window does.
pub fn line_width_in(
    text: &str,
    font: gpui::Font,
    size: Pixels,
    text_system: &gpui::WindowTextSystem,
) -> f32 {
    let run = gpui::TextRun {
        len: text.len(),
        font,
        color: gpui::white(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = text_system.shape_line(SharedString::from(text.to_string()), size, &[run], None);
    f32::from(line.width()).ceil()
}

/// The lines `text` takes in the font `window` draws with now at `size`, wrapped at `width`
/// points; `usize::MAX` when it cannot be shaped.
pub fn wrapped_lines(text: &str, size: Pixels, width: f32, window: &Window) -> usize {
    let font = window.text_style().font();
    wrapped_lines_in(text, font, size, width, window.text_system())
}

/// [`wrapped_lines`] in `font`, for a caller without a window.
pub fn wrapped_lines_in(
    text: &str,
    font: gpui::Font,
    size: Pixels,
    width: f32,
    text_system: &gpui::WindowTextSystem,
) -> usize {
    let run = gpui::TextRun {
        len: text.len(),
        font,
        color: gpui::white(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let text = SharedString::from(text.to_string());
    text_system
        .shape_text(text, size, &[run], Some(px(width.max(1.0))), None)
        .map_or(usize::MAX, |lines| {
            lines
                .iter()
                .map(|line| line.wrap_boundaries().len() + 1)
                .sum()
        })
}

/// The row at the top of a floating panel, over its text, [`tokens::PANEL_TOP_ROW`] tall: its icon
/// buttons in a line. The caller adds a spacer, then [`panel_close_button`] at the right end.
pub fn panel_top_row() -> gpui::Div {
    h_flex()
        .flex_none()
        .h(px(tokens::PANEL_TOP_ROW))
        .px_2()
        .gap_1()
        .items_center()
}

/// A floating panel's close button (✕), for the right end of its [`panel_top_row`], named
/// `label` for assistive technology; the caller gives its tooltip.
pub fn panel_close_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    labelled_icon_button(id, Lucide::X, label)
}

/// `element` drawn as a popup's surface: corners of `radius`, a one-point border and the theme's
/// popover colours for its background, at the chosen opacity, and its text. Only for a
/// [`glass::Place::Shaped`] window: it adds an unseen child that lays the blur or glass under the
/// surface.
pub fn popup_surface<E: Styled + ParentElement>(element: E, radius: Pixels, cx: &App) -> E {
    let theme = cx.theme();
    element
        .rounded(radius)
        .border_1()
        .border_color(theme.border)
        .bg(glass::look(glass::Place::Shaped, cx).paint(theme.popover))
        .text_color(theme.popover_foreground)
        .children(glass::material(
            glass::Place::Shaped,
            Some(radius),
            px(1.0),
            cx,
        ))
}

/// How tall a section's content wants to be now.
pub type SectionHeight = Rc<dyn Fn(&App) -> f32>;
/// Gives a section keyboard focus.
pub type SectionFocus = Rc<dyn Fn(&mut Window, &mut App)>;

/// Closes the window a section is shown in (the popover goes away, the island collapses).
pub type CloseSection = Rc<dyn Fn(&mut Window, &mut App)>;

/// Prints one diagnostic line with the showing window's prefix and clock.
pub type DebugLog = Rc<dyn Fn(&str)>;

/// Shows the section with this feature id in the panel a quick item sits in; false when that
/// panel does not show it.
pub type ShowSection = Rc<dyn Fn(&str, &mut Window, &mut App) -> bool>;

/// One section (for example the clipboard or the mixer), offered by a feature's `ui` module.
pub struct Section {
    /// The feature id.
    pub id: &'static str,
    /// The key of its title (`key!("timer.section.title")`), shown as the tab's tooltip and
    /// looked up when drawn.
    pub title_key: &'static str,
    pub icon: Icon,
    pub view: AnyView,
    /// How tall the section's content wants to be now, so the popover can fit it.
    pub height: SectionHeight,
    /// Gives the section keyboard focus when it is shown.
    pub focus: SectionFocus,
    /// The width the section would like in the island (`None`: the island's default).
    pub preferred_width: Option<f32>,
}

/// Where a section is shown; a section may offer a different view for the island.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presentation {
    Popover,
    Island,
    /// The main window: the popover's view, at the window's width.
    Window,
    /// The launcher window in the centre of the screen: the launcher's section alone.
    Centre,
}

/// What a quick item is, which decides the container it is drawn in: consecutive toggles
/// share one, consecutive indicators share one, a group always has its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickKind {
    Toggle,
    Indicator,
    Group,
}

/// A quick item's kind and width, known before it is built so the panels can size the strip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QuickShape {
    pub kind: QuickKind,
    pub width: f32,
}

impl QuickShape {
    /// A plain toggle button.
    pub const TOGGLE: Self = Self {
        kind: QuickKind::Toggle,
        width: tokens::QUICK_TOGGLE_WIDTH,
    };
}

/// One item of the quick strip, offered by a feature's `ui` module: a toggle button (icon,
/// active state, tooltip), a small read-only indicator (icon and short text, such as
/// "GPU 37 %") or a group of buttons that drags as one. The strip shows the items the user
/// chose (and a few that show by themselves), above the tabs, whatever tab is open.
pub struct QuickItem {
    /// Stable id used in `[popover] quick` and `[island] quick`, e.g. `"audio.output_mute"`.
    pub id: &'static str,
    /// The key of its title (`key!(…)`), looked up when drawn.
    pub title_key: &'static str,
    pub view: AnyView,
    /// Its kind and the width it takes, for laying out the strip before drawing.
    pub shape: QuickShape,
}

/// The width of an indicator showing `text` (icon, text, padding), at least
/// [`tokens::QUICK_INDICATOR_MIN_WIDTH`].
pub fn indicator_width(text: &str) -> f32 {
    let text = text.chars().count() as f32 * tokens::QUICK_CHAR_WIDTH;
    (tokens::ICON_BUTTON + text + 2.0 * tokens::QUICK_GAP).max(tokens::QUICK_INDICATOR_MIN_WIDTH)
}

/// The strip's rows, each a list of containers, each the range of the items it holds (the
/// order is kept). A run of same-kind items is one container and wraps as a whole; a run
/// wider than a row starts a new row and is split into one container per row.
#[expect(
    clippy::single_range_in_vec_init,
    reason = "a row with one container is a list of one range, not of its indices"
)]
pub fn quick_layout(shapes: &[QuickShape], available: f32) -> Vec<Vec<Range<usize>>> {
    let container_width = |range: Range<usize>| {
        let count = range.len() as f32;
        let items: f32 = shapes[range].iter().map(|shape| shape.width).sum();
        items + (count - 1.0) * tokens::QUICK_GROUP_GAP + 2.0 * tokens::QUICK_GROUP_PADDING
    };
    let mut rows: Vec<Vec<Range<usize>>> = Vec::new();
    let mut used = 0.0;
    let mut start = 0;
    while start < shapes.len() {
        let kind = shapes[start].kind;
        let end = match kind {
            QuickKind::Group => start + 1,
            _ => {
                start
                    + shapes[start..]
                        .iter()
                        .take_while(|s| s.kind == kind)
                        .count()
            }
        };
        let whole = container_width(start..end);
        match rows.last_mut() {
            Some(row) if used + tokens::QUICK_GAP + whole <= available => {
                row.push(start..end);
                used += tokens::QUICK_GAP + whole;
            }
            _ if whole <= available => {
                rows.push(vec![start..end]);
                used = whole;
            }
            _ => {
                let mut first = start;
                for index in start + 1..end {
                    if container_width(first..index + 1) > available {
                        rows.push(vec![first..index]);
                        first = index;
                    }
                }
                rows.push(vec![first..end]);
                used = container_width(first..end);
            }
        }
        start = end;
    }
    rows
}

/// How many rows items of `shapes` take in a strip `available` wide.
pub fn quick_rows(shapes: &[QuickShape], available: f32) -> usize {
    quick_layout(shapes, available).len()
}

/// The strip's height with the divider and the gap below it: none at all without items.
pub fn quick_strip_height(shapes: &[QuickShape], available: f32) -> f32 {
    match quick_rows(shapes, available) {
        0 => 0.0,
        rows => {
            rows as f32 * tokens::QUICK_ROW_HEIGHT
                + (rows - 1) as f32 * tokens::QUICK_GAP
                + tokens::QUICK_DIVIDER_SPACE
                + tokens::DIVIDER
                + tokens::GAP
        }
    }
}

/// The widget panel's height with `rows` rows, the divider and the gap below it: none at all
/// without rows.
pub fn widget_panel_height(rows: usize) -> f32 {
    match rows {
        0 => 0.0,
        rows => {
            rows as f32 * tokens::WIDGET_HEIGHT
                + (rows - 1) as f32 * tokens::WIDGET_GAP
                + tokens::QUICK_DIVIDER_SPACE
                + tokens::DIVIDER
                + tokens::GAP
        }
    }
}

/// The hairline that closes the quick strip and the widget panel, with the space above it.
pub fn divider(cx: &App) -> gpui::Div {
    gpui::div()
        .flex_none()
        .mt(px(tokens::QUICK_DIVIDER_SPACE))
        .h(px(tokens::DIVIDER))
        .bg(cx.theme().border)
}

/// The background of a group of the quick strip and of a widget in the widget panel.
///
/// Decision record: `docs/adr/0074-theme-and-translucent-windows.md`.
pub fn group_fill(cx: &App) -> gpui::Hsla {
    cx.theme().muted.opacity(0.5)
}

/// The strip itself, `available` wide, laid out by [`quick_layout`] and closed by the divider;
/// `None` without items, so no empty row and no divider. `sortable` lets the user drag the items
/// into another order, across containers and rows.
///
/// Decision record: `docs/adr/0074-theme-and-translucent-windows.md`.
pub fn quick_strip(
    items: &[QuickItem],
    available: f32,
    sortable: Option<&sortable::Sortable>,
    cx: &App,
) -> Option<gpui::Div> {
    if items.is_empty() {
        return None;
    }
    let shapes: Vec<QuickShape> = items.iter().map(|item| item.shape).collect();
    let fill = group_fill(cx);
    let item = |item: &QuickItem| {
        let element = gpui::div()
            .h(px(tokens::QUICK_ITEM_HEIGHT))
            .w(px(item.shape.width))
            .flex_none()
            .child(item.view.clone());
        match sortable {
            Some(sortable) => sortable.item(item.id, crate::t!(item.title_key), None, element, cx),
            None => element.into_any_element(),
        }
    };
    let rows = quick_layout(&shapes, available).into_iter().map(|row| {
        h_flex()
            .h(px(tokens::QUICK_ROW_HEIGHT))
            .gap(px(tokens::QUICK_GAP))
            .children(row.into_iter().map(|range| {
                h_flex()
                    .flex_none()
                    .p(px(tokens::QUICK_GROUP_PADDING))
                    .gap(px(tokens::QUICK_GROUP_GAP))
                    .rounded(px(tokens::RADIUS_CONTROL))
                    .bg(fill)
                    .children(items[range].iter().map(item))
            }))
    });
    Some(
        v_flex()
            .flex_none()
            .child(v_flex().gap(px(tokens::QUICK_GAP)).children(rows))
            .child(divider(cx)),
    )
}

/// The ids of quick items, for a [`sortable::Sortable`].
pub fn quick_ids(items: &[QuickItem]) -> Vec<SharedString> {
    items
        .iter()
        .map(|item| SharedString::from(item.id))
        .collect()
}

/// The ids of sections, for a [`sortable::Sortable`].
pub fn section_ids(sections: &[Section]) -> Vec<SharedString> {
    sections
        .iter()
        .map(|section| SharedString::from(section.id))
        .collect()
}

/// A toggle button for the quick strip: highlighted while `active`, red when `danger` (a
/// muted microphone), reachable with Tab.
pub fn quick_toggle(
    id: impl Into<ElementId>,
    icon: impl Into<Icon>,
    active: bool,
    danger: bool,
    tooltip: impl Into<SharedString>,
) -> Button {
    let button = Button::new(id)
        .icon(icon)
        .ghost()
        .small()
        .size(px(tokens::QUICK_TOGGLE_WIDTH))
        .selected(active)
        .tab_stop(true)
        .tooltip(crate::tooltip::text(sortable::with_drag_hint(
            &tooltip.into(),
        )));
    if danger { button.danger() } else { button }
}

/// A read-only indicator for the quick strip: an icon and a short text.
pub fn quick_indicator(icon: impl Into<Icon>, text: impl Into<SharedString>) -> impl IntoElement {
    h_flex()
        .h(px(tokens::QUICK_ITEM_HEIGHT))
        .px(px(tokens::QUICK_GAP))
        .gap_1()
        .items_center()
        .text_size(px(tokens::TEXT_SMALL))
        .child(icon.into())
        .child(text.into())
}

/// Called with the index of the tab the user picked.
pub type SelectTab = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// The row of icon tabs over the sections, `active` highlighted; each tooltip names the
/// section and the keys that step to the next one and move the focused tab. The tabs can be
/// dragged (or moved with ⌥⇧← / ⌥⇧→) into another order with `sortable`.
pub fn tab_strip(
    sections: &[Section],
    active: usize,
    on_select: SelectTab,
    sortable: &sortable::Sortable,
    cx: &App,
) -> impl IntoElement + use<> {
    h_flex()
        .h(px(tokens::TAB_BUTTON))
        .flex_none()
        .gap_1()
        .children(sections.iter().enumerate().map(|(index, section)| {
            let title = crate::t!(section.title_key);
            let on_select = on_select.clone();
            let tab = Button::new(SharedString::from(format!("section-tab-{}", section.id)))
                .icon(section.icon.clone())
                .ghost()
                .small()
                .size(px(tokens::TAB_BUTTON))
                .tab_stop(true)
                .selected(index == active)
                .tooltip(crate::tooltip::text(crate::t!(
                    "ui.tabs.tooltip",
                    title = title
                )))
                .on_first_click(move |_, window, cx| on_select(index, window, cx));
            let marked = cx
                .try_global::<feature::UiRegistry>()
                .and_then(|uis| uis.get(section.id))
                .is_some_and(|ui| ui.tab_mark(cx));
            let tab = div().relative().child(tab).when(marked, |this| {
                this.child(warning_mark(cx).absolute().top(px(2.0)).right(px(2.0)))
            });
            sortable.item(section.id, title, None, tab, cx)
        }))
}

/// The small warning dot on a tab or a sidebar row whose feature asks to be set up
/// ([`feature::FeatureUi::tab_mark`]).
pub fn warning_mark(cx: &App) -> gpui::Div {
    div()
        .flex_none()
        .size(px(tokens::TAB_MARK))
        .rounded_full()
        .bg(cx.theme().warning)
}

const POWER_ICON: &str = "icons/toolcrab/power.svg";
const BALANCE_ICON: &str = "icons/toolcrab/balance.svg";
const LANGUAGES_ICON: &str = "icons/toolcrab/languages.svg";

/// The app icon (`bundle/icon/toolcrab.png`) as a PNG made by `scripts/make-icon.sh` at 2x of
/// [`tokens::WINDOW_APP_ICON`]; its tile, inside the art's transparent margin, is [`APP_ICON_TILE`]
/// of its width. Draw it with `gpui::img`.
pub const APP_ICON_IMAGE: &str = "images/toolcrab/app-icon.png";

/// The part of the app icon's width its tile covers (824 of 1024 in `bundle/icon/toolcrab.png`).
pub const APP_ICON_TILE: f32 = 824.0 / 1024.0;

/// The app's own icons and images by asset path.
const OWN_ICONS: &[(&str, &[u8])] = &[
    (POWER_ICON, include_bytes!("../assets/icons/power.svg")),
    (BALANCE_ICON, include_bytes!("../assets/icons/balance.svg")),
    (
        LANGUAGES_ICON,
        include_bytes!("../assets/icons/languages.svg"),
    ),
    (APP_ICON_IMAGE, include_bytes!("../assets/app-icon.png")),
];

/// The power symbol (for Quit); not in gpui-component's default icon set.
pub fn power_icon() -> Icon {
    Icon::empty().path(POWER_ICON)
}

/// A pan slider with its knob off centre (for left/right balance).
pub fn balance_icon() -> Icon {
    Icon::empty().path(BALANCE_ICON)
}

/// Two letters side by side, for translating.
pub fn languages_icon() -> Icon {
    Icon::empty().path(LANGUAGES_ICON)
}

gpui_kit_assets::icon_assets!(
    LucideExtras,
    [
        Clipboard,
        Volume2,
        VolumeX,
        RotateCcw,
        ExternalLink,
        ArrowDownWideNarrow,
        Mic,
        MicAudioLines,
        MicOff,
        Coffee,
        SlidersHorizontal,
        SlidersVertical,
        RemoveFormatting,
        Pipette,
        Gauge,
        MemoryStick,
        Maximize2,
        Minimize2,
        GripVertical,
        Timer,
        Pause,
        Play,
        Plus,
        X,
        SkipBack,
        SkipForward,
        Speaker,
        Headphones,
        Bluetooth,
        Usb,
        Monitor,
        Airplay,
        AudioLines,
        Layers,
        Cpu,
        CircleStop,
        AppWindow,
        LayoutGrid,
        PanelsTopLeft,
        Package,
        House,
        Lock,
        Bot,
        Pencil,
        SquarePen,
        ClipboardPaste,
        SendHorizontal,
        WandSparkles,
        Trash,
        TextCursor,
        TextQuote,
        ClipboardType,
        Zap,
        Pin,
        Cloud,
        FileType,
        FileSpreadsheet,
        Presentation,
        FileImage,
        FileMusic,
        FilePlay,
        FileArchive,
        FileCode
    ]
);

/// gpui-component's icons plus the app's own and the extra Lucide ones. Pass it to
/// `Application::with_assets`.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, bytes)) = OWN_ICONS.iter().find(|(own, _)| *own == path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        if let Some(bytes) = LucideExtras.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit_assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        let mut paths = gpui_kit_assets::Assets.list(path)?;
        paths.extend(LucideExtras.list(path)?);
        for (own, _) in OWN_ICONS {
            if own.starts_with(path) {
                paths.push((*own).into());
            }
        }
        Ok(paths)
    }
}

#[cfg(test)]
#[expect(
    clippy::single_range_in_vec_init,
    reason = "a row with one container is a list of one range, not of its indices"
)]
mod tests {
    use super::*;

    #[test]
    fn the_primary_modifier_is_cmd_on_macos_and_ctrl_elsewhere() {
        let expected = if cfg!(target_os = "macos") {
            ["cmd-q", "cmd-shift-1", "cmd-alt-h"]
        } else {
            ["ctrl-q", "ctrl-shift-1", "ctrl-alt-h"]
        };
        assert_eq!(
            [primary!("q"), primary!("shift-1"), primary!("alt-h")],
            expected
        );
    }

    #[test]
    fn own_icons_are_served_and_other_icons_fall_through() {
        for own in [POWER_ICON, BALANCE_ICON, LANGUAGES_ICON] {
            let svg = Assets.load(own).unwrap().unwrap();
            let svg = std::str::from_utf8(&svg).unwrap();
            assert!(svg.starts_with("<svg"), "{own}");
            assert!(
                svg.contains("currentColor"),
                "{own} follows the text colour"
            );
        }
        assert!(
            Assets.load("icons/settings.svg").unwrap().is_some(),
            "gpui-component icon"
        );
        assert!(Assets.load("icons/no-such-icon.svg").is_err());
    }

    #[test]
    fn the_app_icon_is_a_2x_png_with_a_tile_of_about_64_pt() {
        let png = Assets.load(APP_ICON_IMAGE).unwrap().unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let side = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
        let pixels = (2.0 * tokens::WINDOW_APP_ICON) as u32;
        assert_eq!((side(16), side(20)), (pixels, pixels));
        let tile = tokens::WINDOW_APP_ICON * APP_ICON_TILE;
        assert!((62.0..=66.0).contains(&tile), "tile {tile} pt");
        assert!(
            Assets
                .list("images/toolcrab/")
                .unwrap()
                .contains(&APP_ICON_IMAGE.into())
        );
    }

    #[test]
    fn the_dictation_review_and_the_read_aloud_player_share_the_top_row_and_its_close() {
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for file in [
            "toolcrab_dictation/src/ui/panel.rs",
            "toolcrab_read_aloud/src/ui/player.rs",
        ] {
            let text = std::fs::read_to_string(crates.join(file)).unwrap();
            assert_eq!(
                text.matches("toolcrab_ui::panel_top_row()").count(),
                1,
                "{file}"
            );
            assert_eq!(
                text.matches("toolcrab_ui::panel_close_button(").count(),
                1,
                "{file}"
            );
            assert!(!text.contains("Lucide::X"), "{file}: no close of its own");
        }
    }

    #[test]
    fn the_panels_and_the_pill_draw_the_shared_popup_surface() {
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for (file, surfaces) in [
            ("toolcrab_dictation/src/ui/panel.rs", 2),
            ("toolcrab_read_aloud/src/ui/player.rs", 1),
            ("toolcrab/src/pill/view.rs", 2),
        ] {
            let text = std::fs::read_to_string(crates.join(file)).unwrap();
            assert_eq!(
                text.matches("toolcrab_ui::popup_surface(").count(),
                surfaces,
                "{file}"
            );
            assert!(
                !text.contains("popover_foreground"),
                "{file}: no surface of its own"
            );
        }
    }

    /// Every `Lucide` variant written in the workspace's sources, with the file it is in.
    fn lucide_names_in_sources() -> Vec<(String, std::path::PathBuf)> {
        fn walk(dir: &std::path::Path, found: &mut Vec<(String, std::path::PathBuf)>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, found);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    let text = std::fs::read_to_string(&path).unwrap();
                    for (at, _) in text.match_indices("Lucide::") {
                        let name: String = text[at + "Lucide::".len()..]
                            .chars()
                            .take_while(char::is_ascii_alphanumeric)
                            .collect();
                        if name.starts_with(|c: char| c.is_ascii_uppercase()) && name != "ALL" {
                            found.push((name, path.clone()));
                        }
                    }
                }
            }
        }
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut found = Vec::new();
        for krate in std::fs::read_dir(&crates).unwrap().flatten() {
            let src = krate.path().join("src");
            if src.is_dir() {
                walk(&src, &mut found);
            }
        }
        found
    }

    #[test]
    fn every_lucide_icon_named_in_the_sources_is_served() {
        let named = lucide_names_in_sources();
        assert!(
            named
                .iter()
                .any(|(_, file)| file.ends_with("ui/voice_phrases.rs")),
            "the scan reaches the other crates"
        );
        for (name, file) in named {
            let icon = Lucide::ALL
                .iter()
                .find(|icon| format!("{icon:?}") == name)
                .unwrap_or_else(|| panic!("{name} in {} is no Lucide icon", file.display()));
            let path = icon.path();
            assert!(
                matches!(Assets.load(&path), Ok(Some(_))),
                "{path} ({name} in {}) is not embedded: add it to LucideExtras",
                file.display()
            );
        }
    }

    const T: QuickShape = QuickShape::TOGGLE;
    const I: QuickShape = QuickShape {
        kind: QuickKind::Indicator,
        width: 40.0,
    };
    const G: QuickShape = QuickShape {
        kind: QuickKind::Group,
        width: 60.0,
    };
    const WIDE: f32 = 1000.0;

    /// The width of a container holding `shapes`.
    fn container(shapes: &[QuickShape]) -> f32 {
        let items: f32 = shapes.iter().map(|shape| shape.width).sum();
        items
            + (shapes.len() - 1) as f32 * tokens::QUICK_GROUP_GAP
            + 2.0 * tokens::QUICK_GROUP_PADDING
    }

    #[test]
    fn the_strip_has_no_rows_height_or_divider_without_items() {
        assert!(quick_layout(&[], 300.0).is_empty());
        assert_eq!(quick_rows(&[], 300.0), 0);
        assert_eq!(quick_strip_height(&[], 300.0), 0.0, "no row, no divider");
        assert_eq!(quick_strip_height(&[], 0.0), 0.0);
    }

    #[test]
    fn one_item_is_one_container_on_one_row() {
        assert_eq!(quick_layout(&[T], WIDE), [vec![0..1]]);
        assert_eq!(quick_layout(&[G], WIDE), [vec![0..1]]);
        let one_row =
            tokens::QUICK_ROW_HEIGHT + tokens::QUICK_DIVIDER_SPACE + tokens::DIVIDER + tokens::GAP;
        assert_eq!(quick_strip_height(&[T], WIDE), one_row);
        let before = tokens::QUICK_ITEM_HEIGHT + tokens::GAP;
        assert!(one_row - before < 12.0, "containers and divider stay small");
    }

    #[test]
    fn runs_of_the_same_kind_share_a_container_and_groups_stand_alone() {
        assert_eq!(
            quick_layout(&[T, T, I, T], WIDE),
            [vec![0..2, 2..3, 3..4]],
            "toggle, toggle, indicator, toggle: three containers"
        );
        assert_eq!(quick_layout(&[T, T, G, T], WIDE), [vec![0..2, 2..3, 3..4]]);
        assert_eq!(
            quick_layout(&[G, G], WIDE),
            [vec![0..1, 1..2]],
            "two groups never share"
        );
        assert_eq!(quick_layout(&[I, I, T, T, T], WIDE), [vec![0..2, 2..5]]);
        assert_eq!(quick_layout(&[T; 5], WIDE), [vec![0..5]]);
    }

    #[test]
    fn a_container_wraps_whole_exactly_when_it_does_not_fit() {
        let shapes = [T, T, T, I];
        let exact = container(&[T, T, T]) + tokens::QUICK_GAP + container(&[I]);
        assert_eq!(
            quick_layout(&shapes, exact),
            [vec![0..3, 3..4]],
            "exactly fits"
        );
        assert_eq!(
            quick_layout(&shapes, exact - 1.0),
            [vec![0..3], vec![3..4]],
            "one point short"
        );
        let shapes = [T, I, I];
        let room = container(&[T]) + tokens::QUICK_GAP + container(&[I, I]);
        assert_eq!(quick_layout(&shapes, room), [vec![0..1, 1..3]]);
        assert_eq!(
            quick_layout(&shapes, room - 1.0),
            [vec![0..1], vec![1..3]],
            "the indicators move together, not split"
        );
    }

    #[test]
    fn a_run_wider_than_a_row_splits_into_one_container_per_row() {
        let three = container(&[T, T, T]);
        assert_eq!(
            quick_layout(&[T; 7], three),
            [vec![0..3], vec![3..6], vec![6..7]]
        );
        assert_eq!(
            quick_layout(&[T; 7], three - 1.0),
            [vec![0..2], vec![2..4], vec![4..6], vec![6..7]]
        );
        assert_eq!(
            quick_layout(&[I, T, T, T, T], three),
            [vec![0..1], vec![1..4], vec![4..5]],
            "the split starts on a new row"
        );
        assert_eq!(
            quick_layout(&[T, T, T, T, I], three),
            [vec![0..3], vec![3..4, 4..5]],
            "the next run continues after the last part"
        );
        assert_eq!(
            quick_layout(&[G], 10.0),
            [vec![0..1]],
            "a too-wide item still takes one row"
        );
        assert_eq!(quick_layout(&[T, G, T], 10.0).len(), 3);
    }

    #[test]
    fn the_layout_keeps_the_order_and_every_item() {
        let shapes = [T, I, G, G, T, T, I, I, I, T, G, T, T, T, T, T, T];
        for available in [10.0, 60.0, 100.0, 150.0, 308.0, WIDE] {
            let flat: Vec<usize> = quick_layout(&shapes, available)
                .into_iter()
                .flatten()
                .flatten()
                .collect();
            assert_eq!(flat, (0..shapes.len()).collect::<Vec<_>>(), "{available}");
        }
    }

    #[test]
    fn the_height_counts_rows_gaps_and_the_divider() {
        let exact = container(&[T, T, T]) + tokens::QUICK_GAP + container(&[I]);
        let below = tokens::QUICK_DIVIDER_SPACE + tokens::DIVIDER + tokens::GAP;
        assert_eq!(
            quick_strip_height(&[T, T, T, I], exact),
            tokens::QUICK_ROW_HEIGHT + below
        );
        assert_eq!(
            quick_strip_height(&[T, T, T, I], exact - 1.0),
            2.0 * tokens::QUICK_ROW_HEIGHT + tokens::QUICK_GAP + below
        );
    }

    #[test]
    fn the_widget_panel_is_gone_without_rows_and_adds_one_divider_for_any_number() {
        let below = tokens::QUICK_DIVIDER_SPACE + tokens::DIVIDER + tokens::GAP;
        assert_eq!(widget_panel_height(0), 0.0, "no row, no divider");
        assert_eq!(widget_panel_height(1), tokens::WIDGET_HEIGHT + below);
        assert_eq!(
            widget_panel_height(tokens::WIDGET_ROWS),
            2.0 * tokens::WIDGET_HEIGHT + tokens::WIDGET_GAP + below
        );
        assert_eq!(widget_panel_height(1), 59.0);
        assert_eq!(widget_panel_height(2), 109.0);
    }

    /// The indicator shape: a later feature only supplies its text, e.g. "GPU 37 %".
    #[test]
    fn an_indicator_is_as_wide_as_its_text_but_never_narrower_than_the_minimum() {
        assert_eq!(indicator_width(""), tokens::QUICK_INDICATOR_MIN_WIDTH);
        let text = "GPU 37 % used by apps";
        let wide = indicator_width(text);
        assert_eq!(
            wide,
            tokens::ICON_BUTTON
                + text.chars().count() as f32 * tokens::QUICK_CHAR_WIDTH
                + 2.0 * tokens::QUICK_GAP
        );
        assert!(indicator_width("GPU 37 %") >= tokens::QUICK_INDICATOR_MIN_WIDTH);
    }

    #[test]
    fn listing_includes_own_icons_only_under_their_folder() {
        let listed = Assets.list("icons/").unwrap();
        assert!(listed.iter().any(|p| p.as_ref() == POWER_ICON));
        assert!(
            !Assets
                .list("fonts/")
                .unwrap()
                .iter()
                .any(|p| p.as_ref() == POWER_ICON)
        );
    }

    /// The icon button with its tooltip and without, side by side.
    struct IconButtons;

    impl gpui::Render for IconButtons {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            h_flex()
                .child(div().debug_selector(|| "tipped".into()).child(icon_button(
                    "tipped-button",
                    Lucide::X,
                    "Close",
                )))
                .child(
                    div()
                        .debug_selector(|| "labelled".into())
                        .child(labelled_icon_button("labelled-button", Lucide::X, "Close")),
                )
        }
    }

    #[gpui::test]
    fn the_labelled_icon_button_is_drawn_as_the_icon_button(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_component::init);
        let (_, window) = cx.add_window_view(|_, _| IconButtons);
        window.run_until_parked();
        let size = |window: &mut gpui::VisualTestContext, selector| {
            window.debug_bounds(selector).expect("drawn").size
        };
        let tipped = size(window, "tipped");
        assert_eq!(
            tipped,
            gpui::size(px(tokens::ICON_BUTTON), px(tokens::ICON_BUTTON))
        );
        assert_eq!(size(window, "labelled"), tipped);
    }

    #[gpui::test]
    fn a_line_is_a_whole_number_of_points_and_grows_with_its_text_and_size(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(gpui_component::init);
        let (_, window) = cx.add_window_view(|_, _| IconButtons);
        window.update(|window, _| {
            let width = |text, size| line_width(text, window.text_style().font(), px(size), window);
            let short = width("Read", 14.0);
            assert!(short > 0.0);
            assert_eq!(short, short.ceil());
            assert!(width("Read aloud", 14.0) > short);
            assert!(width("Read", 20.0) > short);
        });
    }
}
