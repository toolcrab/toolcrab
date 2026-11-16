//! UI pieces shared by the app and the feature crates: design tokens (sizes only; colours come
//! from gpui-component's theme), an icon button with a tooltip, the app's extra icons, and the
//! description of a popover section, and reorder by drag (`sortable`).

pub mod sortable;

use std::borrow::Cow;
use std::rc::Rc;

use gpui::IntoElement;
use gpui::prelude::*;
use gpui::{AnyView, App, AssetSource, ElementId, SharedString, Styled, Window, px};
use gpui_component::Icon;
use gpui_component::Sizable;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{Selectable, h_flex};
/// The full Lucide icon set (gpui-component's `IconName` has only a few of them).
pub use gpui_kit_assets::IconName as Lucide;

/// Sizes in points. Controls that come from gpui-component keep its own scale; these tokens
/// are where that scale has no value or the layout must know a height in advance.
pub mod tokens {
    /// Popover width.
    pub const PANEL_WIDTH: f32 = 332.0;
    /// Padding inside the popover.
    pub const PANEL_PADDING: f32 = 12.0;
    /// Space between the popover's blocks (tabs, search, list, footer).
    pub const GAP: f32 = 8.0;
    /// Space between two list rows.
    pub const ROW_GAP: f32 = 2.0;
    /// Height of one list row (gpui-component's medium row height).
    pub const ROW_HEIGHT: f32 = 32.0;
    /// Height of the search field (gpui-component's small input).
    pub const SEARCH_HEIGHT: f32 = 24.0;
    /// Height of the "nothing here" text block.
    pub const EMPTY_STATE_HEIGHT: f32 = 64.0;
    /// Footer button height.
    pub const FOOTER_BUTTON_HEIGHT: f32 = 28.0;
    /// Square size of an icon button.
    pub const ICON_BUTTON: f32 = 22.0;
    /// Corner radius of rows and other small controls drawn by the app.
    pub const RADIUS_CONTROL: f32 = 8.0;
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
    /// Height of one mixer row.
    pub const MIXER_ROW_HEIGHT: f32 = 32.0;
    /// App icon size in the mixer.
    pub const APP_ICON: f32 = 20.0;
    /// Square size of a tab button in the popover's section strip.
    pub const TAB_BUTTON: f32 = 26.0;
    /// Height of an inline notice (for example a missing permission).
    pub const NOTICE_HEIGHT: f32 = 84.0;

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

    /// Settings window size and sidebar width.
    pub const SETTINGS_WIDTH: f32 = 560.0;
    pub const SETTINGS_HEIGHT: f32 = 420.0;
    pub const SETTINGS_SIDEBAR: f32 = 160.0;

    // Checked when compiling: an icon button must fit in a row.
    const _: () = assert!(ROW_HEIGHT > ICON_BUTTON);
    // A card keeps room for its preview above the hint line and the bar.
    const _: () = assert!(CARD_HEIGHT - CARD_BAR_HEIGHT - CARD_HINT_HEIGHT >= 120.0);
}

/// A small ghost button showing only `icon`, with `tooltip` naming the action and its key.
pub fn icon_button(
    id: impl Into<ElementId>,
    icon: impl Into<Icon>,
    tooltip: impl Into<SharedString>,
) -> Button {
    Button::new(id)
        .icon(icon)
        .ghost()
        .xsmall()
        .size(gpui::px(tokens::ICON_BUTTON))
        .tooltip(tooltip)
}

/// How tall a section's content wants to be now.
pub type SectionHeight = Rc<dyn Fn(&App) -> f32>;
/// Gives a section keyboard focus.
pub type SectionFocus = Rc<dyn Fn(&mut Window, &mut App)>;

/// Closes the window a section is shown in (the popover goes away, the island collapses).
pub type CloseSection = Rc<dyn Fn(&mut Window, &mut App)>;

/// Shows the section with this feature id in the panel a quick item sits in; false when that
/// panel does not show it.
pub type ShowSection = Rc<dyn Fn(&str, &mut Window, &mut App) -> bool>;

/// One section (for example the clipboard or the mixer), offered by a feature's `ui` module
/// and shown in the popover or the island, one at a time, chosen in a tab strip.
pub struct Section {
    /// The feature id, also used to remember the last section and to find its settings page.
    pub id: &'static str,
    /// Shown as the tab's tooltip.
    pub title: &'static str,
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
}

/// One item of the quick strip, offered by a feature's `ui` module: a toggle button (icon,
/// active state, tooltip), a small read-only indicator (icon and short text, such as
/// "GPU 37 %") or a group of buttons that drags as one. The strip shows the items the user
/// chose (and a few that show by themselves), above the tabs, whatever tab is open.
pub struct QuickItem {
    /// Stable id used in `[popover] quick` and `[island] quick`, e.g. `"audio.output_mute"`.
    pub id: &'static str,
    /// Shown in Settings next to its checkbox.
    pub title: &'static str,
    pub view: AnyView,
    /// The width the item takes in the strip, for laying out its rows before drawing.
    pub width: f32,
}

/// The width of an indicator showing `text` (icon, text, padding), at least
/// `QUICK_INDICATOR_MIN_WIDTH`.
pub fn indicator_width(text: &str) -> f32 {
    let text = text.chars().count() as f32 * tokens::QUICK_CHAR_WIDTH;
    (tokens::ICON_BUTTON + text + 2.0 * tokens::QUICK_GAP).max(tokens::QUICK_INDICATOR_MIN_WIDTH)
}

/// How many rows items `widths` wide take in a strip `available` wide (they wrap).
pub fn quick_rows(widths: &[f32], available: f32) -> usize {
    let mut rows = 0;
    let mut used = 0.0;
    for &width in widths {
        if rows == 0 || used + tokens::QUICK_GAP + width > available {
            rows += 1;
            used = width;
        } else {
            used += tokens::QUICK_GAP + width;
        }
    }
    rows
}

/// The strip's height with the gap below it: none at all without items.
pub fn quick_strip_height(widths: &[f32], available: f32) -> f32 {
    match quick_rows(widths, available) {
        0 => 0.0,
        rows => {
            rows as f32 * tokens::QUICK_ITEM_HEIGHT
                + (rows - 1) as f32 * tokens::QUICK_GAP
                + tokens::GAP
        }
    }
}

/// The strip itself (items wrap to further rows); `None` without items, so no empty row.
/// `sortable` lets the user drag the items into another order.
pub fn quick_strip(
    items: &[QuickItem],
    sortable: Option<&sortable::Sortable>,
    cx: &App,
) -> Option<gpui::Div> {
    if items.is_empty() {
        return None;
    }
    Some(
        h_flex()
            .flex_wrap()
            .flex_none()
            .gap(px(tokens::QUICK_GAP))
            .children(items.iter().map(|item| {
                let element = gpui::div()
                    .h(px(tokens::QUICK_ITEM_HEIGHT))
                    .w(px(item.width))
                    .flex_none()
                    .child(item.view.clone());
                match sortable {
                    Some(sortable) => sortable.item(item.id, item.title, None, element, cx),
                    None => element.into_any_element(),
                }
            })),
    )
}

/// The ids of quick items, for a `Sortable`.
pub fn quick_ids(items: &[QuickItem]) -> Vec<SharedString> {
    items
        .iter()
        .map(|item| SharedString::from(item.id))
        .collect()
}

/// The ids of sections, for a `Sortable`.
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
        .tooltip(format!("{} ({})", tooltip.into(), sortable::DRAG_HINT));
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
            let on_select = on_select.clone();
            let tab = Button::new(SharedString::from(format!("section-tab-{}", section.id)))
                .icon(section.icon.clone())
                .ghost()
                .small()
                .size(px(tokens::TAB_BUTTON))
                .tab_stop(true)
                .selected(index == active)
                .tooltip(format!(
                    "{} (⌃⇥ next; {}, or ⌥⇧← / ⌥⇧→)",
                    section.title,
                    sortable::DRAG_HINT
                ))
                .on_click(move |_, window, cx| on_select(index, window, cx));
            sortable.item(section.id, section.title, None, tab, cx)
        }))
}

const POWER_ICON: &str = "icons/toolcrab/power.svg";

/// The app's own icons by asset path.
const OWN_ICONS: &[(&str, &[u8])] = &[(POWER_ICON, include_bytes!("../assets/icons/power.svg"))];

/// The power symbol (for Quit); not in gpui-component's default icon set.
pub fn power_icon() -> Icon {
    Icon::empty().path(POWER_ICON)
}

// Lucide icons outside gpui-component's default bundle; only these are embedded.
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
        MicOff,
        Coffee,
        SlidersHorizontal,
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
        CircleStop
    ]
);

/// gpui-component's icons plus the app's own and the extra Lucide ones. Pass it to `Application::with_assets`.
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
mod tests {
    use super::*;

    #[test]
    fn own_icons_are_served_and_other_icons_fall_through() {
        let svg = Assets.load(POWER_ICON).unwrap().unwrap();
        assert!(std::str::from_utf8(&svg).unwrap().starts_with("<svg"));
        assert!(
            Assets.load("icons/settings.svg").unwrap().is_some(),
            "gpui-component icon"
        );
        assert!(Assets.load("icons/no-such-icon.svg").is_err());
    }

    #[test]
    fn the_lucide_icons_the_app_uses_are_served() {
        for icon in [
            Lucide::Clipboard,
            Lucide::Volume2,
            Lucide::VolumeX,
            Lucide::RotateCcw,
            Lucide::ExternalLink,
            Lucide::ArrowDownWideNarrow,
            Lucide::Mic,
            Lucide::MicOff,
            Lucide::Coffee,
            Lucide::SlidersHorizontal,
            Lucide::RemoveFormatting,
            Lucide::Pipette,
            Lucide::Gauge,
            Lucide::MemoryStick,
            Lucide::Maximize2,
            Lucide::Minimize2,
            Lucide::GripVertical,
            Lucide::Timer,
            Lucide::Pause,
            Lucide::Play,
            Lucide::Plus,
            Lucide::X,
            Lucide::SkipBack,
            Lucide::SkipForward,
            Lucide::Speaker,
            Lucide::Headphones,
            Lucide::Bluetooth,
            Lucide::Usb,
            Lucide::Monitor,
            Lucide::Airplay,
            Lucide::AudioLines,
            Lucide::Layers,
            Lucide::Cpu,
            Lucide::CircleStop,
        ] {
            let path = icon.path();
            assert!(Assets.load(&path).unwrap().is_some(), "{path}");
        }
    }

    #[test]
    fn the_strip_has_no_height_without_items() {
        assert_eq!(quick_rows(&[], 300.0), 0);
        assert_eq!(
            quick_strip_height(&[], 300.0),
            0.0,
            "no empty row, no padding"
        );
    }

    #[test]
    fn items_wrap_to_a_new_row_exactly_when_they_do_not_fit() {
        let t = tokens::QUICK_TOGGLE_WIDTH;
        let g = tokens::QUICK_GAP;
        let exact = 3.0 * t + 2.0 * g;
        assert_eq!(quick_rows(&[t, t, t], exact), 1, "exactly fits");
        assert_eq!(quick_rows(&[t, t, t], exact - 1.0), 2, "one point short");
        assert_eq!(quick_rows(&[t; 7], 3.0 * t + 2.0 * g), 3);
        assert_eq!(
            quick_rows(&[500.0], 100.0),
            1,
            "a too-wide item still takes one row"
        );
        assert_eq!(
            quick_strip_height(&[t, t, t], exact - 1.0),
            2.0 * tokens::QUICK_ITEM_HEIGHT + g + tokens::GAP
        );
        assert_eq!(
            quick_strip_height(&[t], 300.0),
            tokens::QUICK_ITEM_HEIGHT + tokens::GAP
        );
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
}
