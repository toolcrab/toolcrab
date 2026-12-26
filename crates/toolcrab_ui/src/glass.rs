//! SPIKE: how translucent Toolcrab's windows are, picked at start by `TOOLCRAB_GLASS`
//! (`solid`, `blur`, `alpha`, `mica`) and `TOOLCRAB_GLASS_OPACITY` (40–100, in percent of our
//! background colour over what is behind the window).

use std::sync::OnceLock;

use gpui::{Hsla, WindowBackgroundAppearance};

const MODE_ENV: &str = "TOOLCRAB_GLASS";
const OPACITY_ENV: &str = "TOOLCRAB_GLASS_OPACITY";
const MIN_OPACITY: u8 = 40;
const MAX_OPACITY: u8 = 100;
const DEFAULT_OPACITY: u8 = 80;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Solid,
    /// The system's blur under our colour.
    Blur,
    /// Our colour alone, without a blur.
    Alpha,
    /// Mica under the main window on Windows; solid everywhere else.
    Mica,
}

impl Mode {
    fn parse(word: Option<&str>) -> Self {
        match word.map(str::trim) {
            Some("blur") => Self::Blur,
            Some("alpha") => Self::Alpha,
            Some("mica") => Self::Mica,
            _ => Self::Solid,
        }
    }
}

/// The window a surface is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Main,
    /// A window its surface fills: the popover, the launcher window.
    Filled,
    /// A clear window with a shape in it: the island, the pill, the floating panels.
    Shaped,
}

/// How a window and the surface in it are drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    pub window: WindowBackgroundAppearance,
    /// 0–1, for the surface's background only, never its text.
    pub alpha: f32,
    /// Something behind the window may show through, so nothing opaque may lie under the surface.
    pub glass: bool,
}

impl Look {
    /// `colour` as this look's surface paints it.
    pub fn tint(&self, colour: Hsla) -> Hsla {
        if self.glass {
            colour.opacity(self.alpha)
        } else {
            colour
        }
    }
}

/// The one decision: `opacity` percent is held to 40–100; `windows` is whether the app runs there.
pub fn decide(mode: Mode, opacity: u8, place: Place, windows: bool) -> Look {
    let glass = match mode {
        Mode::Solid => None,
        Mode::Blur => Some(WindowBackgroundAppearance::Blurred),
        Mode::Alpha => Some(WindowBackgroundAppearance::Transparent),
        Mode::Mica => {
            (windows && place == Place::Main).then_some(WindowBackgroundAppearance::MicaBackdrop)
        }
    };
    match glass {
        Some(window) => Look {
            window,
            alpha: f32::from(opacity.clamp(MIN_OPACITY, MAX_OPACITY)) / 100.0,
            glass: true,
        },
        None => Look {
            window: match place {
                Place::Main | Place::Filled => WindowBackgroundAppearance::Opaque,
                Place::Shaped => WindowBackgroundAppearance::Transparent,
            },
            alpha: 1.0,
            glass: false,
        },
    }
}

fn parse_opacity(word: Option<&str>) -> u8 {
    word.and_then(|word| word.trim().parse().ok())
        .unwrap_or(DEFAULT_OPACITY)
}

/// The look of a surface in `place`, as the environment picked it when it was first asked.
pub fn look(place: Place) -> Look {
    static CHOICE: OnceLock<(Mode, u8)> = OnceLock::new();
    let (mode, opacity) = *CHOICE.get_or_init(|| {
        let read = |name| std::env::var(name).ok();
        (
            Mode::parse(read(MODE_ENV).as_deref()),
            parse_opacity(read(OPACITY_ENV).as_deref()),
        )
    });
    decide(mode, opacity, place, cfg!(target_os = "windows"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use WindowBackgroundAppearance::{Blurred, MicaBackdrop, Opaque, Transparent};

    const PLACES: [Place; 3] = [Place::Main, Place::Filled, Place::Shaped];

    #[test]
    fn solid_is_todays_look_at_any_opacity() {
        for opacity in [0, 40, 80, 100, 255] {
            for (place, window) in PLACES.into_iter().zip([Opaque, Opaque, Transparent]) {
                let look = decide(Mode::Solid, opacity, place, false);
                assert_eq!((look.window, look.alpha, look.glass), (window, 1.0, false));
                let colour = gpui::hsla(0.3, 0.4, 0.5, 0.9);
                assert_eq!(look.tint(colour), colour, "the very same colour");
            }
        }
    }

    #[test]
    fn blur_and_alpha_hold_the_opacity_to_its_range_in_every_place() {
        for (mode, window) in [(Mode::Blur, Blurred), (Mode::Alpha, Transparent)] {
            for place in PLACES {
                for (opacity, alpha) in [
                    (0, 0.4),
                    (39, 0.4),
                    (40, 0.4),
                    (41, 0.41),
                    (80, 0.8),
                    (99, 0.99),
                    (100, 1.0),
                    (255, 1.0),
                ] {
                    let look = decide(mode, opacity, place, false);
                    assert_eq!((look.window, look.glass), (window, true));
                    assert_eq!(look.alpha, alpha, "{mode:?} {opacity}");
                    assert_eq!(look.tint(gpui::white()).a, alpha);
                }
            }
        }
    }

    #[test]
    fn mica_is_only_the_main_window_on_windows() {
        for windows in [true, false] {
            for place in PLACES {
                let look = decide(Mode::Mica, 40, place, windows);
                if windows && place == Place::Main {
                    assert_eq!((look.window, look.alpha), (MicaBackdrop, 0.4));
                } else {
                    assert_eq!(look, decide(Mode::Solid, 40, place, windows));
                }
            }
        }
    }

    #[test]
    fn unknown_words_are_solid_and_the_default_opacity() {
        assert_eq!(Mode::parse(Some(" blur ")), Mode::Blur);
        assert_eq!(Mode::parse(Some("alpha")), Mode::Alpha);
        assert_eq!(Mode::parse(Some("mica")), Mode::Mica);
        for word in [None, Some(""), Some("solid"), Some("BLUR"), Some("glass")] {
            assert_eq!(Mode::parse(word), Mode::Solid, "{word:?}");
        }
        assert_eq!(parse_opacity(Some(" 65 ")), 65);
        for word in [None, Some(""), Some("-1"), Some("80%"), Some("256")] {
            assert_eq!(parse_opacity(word), DEFAULT_OPACITY, "{word:?}");
        }
    }

    /// WCAG 2 contrast ratio of two opaque colours.
    fn contrast(a: gpui::Rgba, b: gpui::Rgba) -> f32 {
        let luminance = |colour: gpui::Rgba| {
            let linear = |c: f32| {
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear(colour.r) + 0.7152 * linear(colour.g) + 0.0722 * linear(colour.b)
        };
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// `top` at `alpha` over `under`, mixed in sRGB as the window server and GPUI's targets do.
    fn over(top: gpui::Rgba, alpha: f32, under: f32) -> gpui::Rgba {
        let mix = |c: f32| c * alpha + under * (1.0 - alpha);
        gpui::Rgba {
            r: mix(top.r),
            g: mix(top.g),
            b: mix(top.b),
            a: 1.0,
        }
    }

    /// The lower of the contrasts over a white and over a black wallpaper.
    fn worst(text: Hsla, surface: Hsla, alpha: f32) -> f32 {
        [0.0, 1.0]
            .map(|wall| contrast(text.into(), over(surface.into(), alpha, wall)))
            .into_iter()
            .fold(f32::MAX, f32::min)
    }

    #[test]
    fn the_contrast_formula_knows_its_ends() {
        let (white, black) = (gpui::white(), gpui::black());
        assert!((contrast(white.into(), black.into()) - 21.0).abs() < 0.01);
        assert!((contrast(white.into(), white.into()) - 1.0).abs() < 0.001);
        assert!(
            (worst(white, black, 0.0) - 1.0).abs() < 0.001,
            "all wallpaper"
        );
        assert!(
            (worst(white, black, 1.0) - 21.0).abs() < 0.01,
            "all surface"
        );
    }

    /// Prints the table of the spike's report: `cargo test -p toolcrab_ui contrast_table --
    /// --nocapture`.
    #[test]
    fn contrast_table() {
        use gpui_component::ThemeColor;
        for (name, theme) in [("light", ThemeColor::light()), ("dark", ThemeColor::dark())] {
            let rows = [
                ("body", theme.foreground, theme.background),
                ("muted", theme.muted_foreground, theme.background),
                ("sidebar body", theme.sidebar_foreground, theme.sidebar),
                ("sidebar muted", theme.muted_foreground, theme.sidebar),
                ("popup body", theme.popover_foreground, theme.popover),
                ("island ears", gpui::white(), gpui::black()),
            ];
            for (what, text, surface) in rows {
                let cells: Vec<String> = [60, 70, 80, 85, 90, 95, 100]
                    .iter()
                    .map(|percent| {
                        let alpha = *percent as f32 / 100.0;
                        let [black, white] = [0.0, 1.0]
                            .map(|wall| contrast(text.into(), over(surface.into(), alpha, wall)));
                        format!("{percent}%: {black:.2}/{white:.2}")
                    })
                    .collect();
                let least = |ratio: f32| {
                    (0..=100)
                        .rev()
                        .take_while(|p| worst(text, surface, *p as f32 / 100.0) >= ratio)
                        .last()
                };
                println!(
                    "{name} {what} (black/white wall) {} | 7:1 from {:?}, 4.5:1 from {:?}",
                    cells.join("  "),
                    least(7.0),
                    least(4.5)
                );
            }
        }
        let (light, dark) = (ThemeColor::light(), ThemeColor::dark());
        let default = f32::from(DEFAULT_OPACITY) / 100.0;
        for theme in [light, dark] {
            assert!(worst(theme.foreground, theme.background, default) >= 7.0);
        }
    }
}
