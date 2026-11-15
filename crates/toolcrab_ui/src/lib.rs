//! UI pieces shared by the app and the feature crates: design tokens (sizes only; colours come
//! from gpui-component's theme), an icon button with a tooltip, the app's extra icons, and the
//! description of a popover section.

use std::borrow::Cow;
use std::rc::Rc;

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

/// Called with the index of the tab the user picked.
pub type SelectTab = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// The row of icon tabs over the sections, `active` highlighted; each tooltip names the
/// section and the key that steps to the next one.
pub fn tab_strip(
    sections: &[Section],
    active: usize,
    on_select: SelectTab,
) -> impl IntoElement + use<> {
    h_flex()
        .h(px(tokens::TAB_BUTTON))
        .flex_none()
        .gap_1()
        .children(sections.iter().enumerate().map(|(index, section)| {
            let on_select = on_select.clone();
            Button::new(("section-tab", index))
                .icon(section.icon.clone())
                .ghost()
                .small()
                .size(px(tokens::TAB_BUTTON))
                .selected(index == active)
                .tooltip(format!("{} (⌃⇥ next)", section.title))
                .on_click(move |_, window, cx| on_select(index, window, cx))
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
        ArrowDownWideNarrow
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
        ] {
            let path = icon.path();
            assert!(Assets.load(&path).unwrap().is_some(), "{path}");
        }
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
