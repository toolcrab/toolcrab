//! Maps the `ThemeMode` setting onto gpui-component's light / dark theme.

use gpui::{App, Subscription, Window, WindowAppearance};
use gpui_component::Theme;
use serde_json::json;
use toolcrab_core::ThemeMode;
use toolcrab_core::setting::{Kind, SettingSpec};

use crate::settings;

/// The top-level `theme` for the settings registry; `settings::update` applies a change.
pub fn setting() -> SettingSpec {
    SettingSpec::new(
        "",
        "theme",
        "Theme",
        Kind::Enum(vec!["system", "light", "dark"]),
        json!(ThemeMode::default()),
        "Light, dark, or follow the macOS appearance.",
    )
    .page("General")
}

/// Switches every open window to `mode`. For `System`, uses the current macOS appearance.
pub fn apply(mode: ThemeMode, cx: &mut App) {
    // The app-wide appearance also colours the native title bar, so it matches the theme.
    let forced = match mode {
        ThemeMode::System => None,
        ThemeMode::Light => Some(WindowAppearance::Light),
        ThemeMode::Dark => Some(WindowAppearance::Dark),
    };
    cx.set_window_appearance(forced);
    Theme::change(forced.unwrap_or_else(|| cx.window_appearance()), None, cx);
    toolcrab_ui::tooltip::apply_theme(cx);
}

/// Keeps the theme in step with macOS light / dark changes while the setting is `System`.
/// Every window calls this once and keeps the subscription.
pub fn follow_system(window: &mut Window) -> Subscription {
    window.observe_window_appearance(|window, cx| {
        if settings::get(cx).theme == ThemeMode::System {
            Theme::change(window.appearance(), None, cx);
            toolcrab_ui::tooltip::apply_theme(cx);
        }
    })
}

#[cfg(test)]
mod tests {
    use gpui::{Hsla, Rgba};
    use toolcrab_color::service::color::{Rgb, contrast};
    use toolcrab_ui::tooltip::surface;

    fn hex(value: u32) -> Hsla {
        Rgba {
            r: ((value >> 16) & 0xff) as f32 / 255.0,
            g: ((value >> 8) & 0xff) as f32 / 255.0,
            b: (value & 0xff) as f32 / 255.0,
            a: 1.0,
        }
        .into()
    }

    fn rgb(color: Hsla) -> Rgb {
        let Rgba { r, g, b, .. } = color.to_rgb();
        let byte = |v: f32| (v * 255.0).round() as u8;
        Rgb::new(byte(r), byte(g), byte(b))
    }

    /// gpui-component's default themes (Tailwind neutral): window background, text, border.
    const LIGHT: (u32, u32, u32) = (0xffffff, 0x0a0a0a, 0xe5e5e5);
    const DARK: (u32, u32, u32) = (0x0a0a0a, 0xfafafa, 0x262626);
    /// The island's shell is always black; its content card is the theme background.
    const ISLAND: u32 = 0x000000;

    #[test]
    fn the_tooltip_stands_out_from_every_surface_and_its_text_stays_readable() {
        for (dark, (background, text, border)) in [(false, LIGHT), (true, DARK)] {
            let tooltip = surface(hex(background), dark);
            let (tooltip_rgb, text_rgb) = (rgb(tooltip), rgb(hex(text)));
            assert!(
                contrast(text_rgb, tooltip_rgb) >= 4.5,
                "AA text, dark {dark}"
            );
            let window = contrast(tooltip_rgb, rgb(hex(background)));
            assert!(
                window >= 1.08,
                "differs from the window: {window:.2}, dark {dark}"
            );
            if dark {
                assert!(tooltip.l > hex(background).l, "lighter in the dark theme");
            } else {
                assert!(
                    tooltip.l < hex(background).l,
                    "a shade darker in the light theme"
                );
            }
            let border_l = hex(border).l;
            let (low, high) = if dark {
                (hex(background).l, tooltip.l)
            } else {
                (tooltip.l, hex(background).l)
            };
            assert!(
                border_l < low.max(high) && (border_l - tooltip.l).abs() > 0.05,
                "the border is a visible edge, dark {dark}"
            );
            assert!(
                contrast(tooltip_rgb, rgb(hex(ISLAND))) >= 1.5,
                "over the island shell"
            );
        }
    }

    #[test]
    fn the_surface_stays_in_range_for_extreme_backgrounds() {
        assert_eq!(
            surface(hex(0xffffff), true).l,
            1.0,
            "a white dark theme cannot go lighter"
        );
        assert_eq!(
            surface(hex(0x000000), false).l,
            0.0,
            "a black light theme stays black"
        );
        let tinted = surface(hex(0x1e3a5f), true);
        assert_eq!(
            (tinted.h, tinted.s),
            (hex(0x1e3a5f).h, hex(0x1e3a5f).s),
            "keeps the hue"
        );
    }
}
