//! SPIKE: how translucent Toolcrab's windows are, picked at start by `TOOLCRAB_GLASS`
//! (`solid`, `blur`, `alpha`, `mica`) and `TOOLCRAB_GLASS_OPACITY` (40–100, in percent of our
//! background colour over what is behind the window).

use std::sync::OnceLock;

use gpui::{App, Hsla, Rgba, WindowBackgroundAppearance};
use gpui_component::{ActiveTheme, Theme};

pub mod mask;

const MODE_ENV: &str = "TOOLCRAB_GLASS";
const OPACITY_ENV: &str = "TOOLCRAB_GLASS_OPACITY";
const MUTED_ENV: &str = "TOOLCRAB_GLASS_MUTED";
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

    /// The opacity for a coat of a colour under one coat of it at opacity `over`, so that both
    /// together, tinted, cover as much as a single coat at opacity `whole` (or as the upper one,
    /// where that is more). It keeps a shape steady while another fades in over it.
    pub fn under(&self, whole: f32, over: f32) -> f32 {
        let (whole, over) = (self.alpha * whole, self.alpha * over);
        if over >= whole {
            return 0.0;
        }
        (1.0 - (1.0 - whole) / (1.0 - over)) / self.alpha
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

fn switched_on(word: Option<&str>) -> bool {
    word.is_some_and(|word| word.trim() == "1")
}

/// The mode and opacity the environment picked when they were first asked.
fn choice() -> (Mode, u8) {
    static CHOICE: OnceLock<(Mode, u8)> = OnceLock::new();
    *CHOICE.get_or_init(|| {
        let read = |name| std::env::var(name).ok();
        (
            Mode::parse(read(MODE_ENV).as_deref()),
            parse_opacity(read(OPACITY_ENV).as_deref()),
        )
    })
}

/// The look of a surface in `place`, as the environment picked it when it was first asked.
pub fn look(place: Place) -> Look {
    let (mode, opacity) = choice();
    decide(mode, opacity, place, cfg!(target_os = "windows"))
}

/// The contrast muted text keeps on glass (WCAG 2 AA).
const MUTED_CONTRAST: f32 = 4.5;

/// WCAG 2 relative luminance of an opaque colour.
fn luminance(colour: Rgba) -> f32 {
    let linear = |c: f32| {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(colour.r) + 0.7152 * linear(colour.g) + 0.0722 * linear(colour.b)
}

/// `a` and `b` mixed in sRGB, `share` of `b`, opaque.
fn mix(a: Rgba, b: Rgba, share: f32) -> Rgba {
    let part = |a: f32, b: f32| a * (1.0 - share) + b * share;
    Rgba {
        r: part(a.r, b.r),
        g: part(a.g, b.g),
        b: part(a.b, b.b),
        a: 1.0,
    }
}

/// The WCAG 2 contrast of `text` on `surface` at `alpha` over the wallpaper that is worst for it,
/// from black to white; the colours count as opaque, mixed in sRGB as the window server does.
fn worst(text: Hsla, surface: Hsla, alpha: f32) -> f32 {
    let text = luminance(text.into());
    let [dark, light] = [gpui::black(), gpui::white()]
        .map(|wall| luminance(mix(wall.into(), surface.into(), alpha)));
    if (dark..=light).contains(&text) {
        return 1.0;
    }
    let ratio = |under: f32| (text.max(under) + 0.05) / (text.min(under) + 0.05);
    ratio(dark).min(ratio(light))
}

/// `muted` made as much stronger as it needs to be readable on each of `surfaces` under `look`:
/// first toward the body text `body`, then toward black or white. Unchanged without glass, at
/// full opacity and where it is strong enough. Where nothing is, the strongest colour there is.
pub fn readable_muted(muted: Hsla, body: Hsla, surfaces: &[Hsla], look: Look) -> Hsla {
    const STEPS: u8 = 100;
    if !look.glass || look.alpha >= 1.0 {
        return muted;
    }
    let reads = |text: Hsla| {
        surfaces
            .iter()
            .all(|surface| worst(text, *surface, look.alpha) >= MUTED_CONTRAST)
    };
    if reads(muted) {
        return muted;
    }
    let darker = surfaces
        .first()
        .is_some_and(|page| luminance((*page).into()) > luminance(body.into()));
    let end = if darker { gpui::black() } else { gpui::white() };
    [(muted, body), (body, end)]
        .into_iter()
        .flat_map(|(from, to)| {
            (1..=STEPS).map(move |step| {
                Hsla::from(mix(
                    from.into(),
                    to.into(),
                    f32::from(step) / f32::from(STEPS),
                ))
            })
        })
        .find(|text| reads(*text))
        .unwrap_or(end)
}

/// Strengthens the theme's muted text for the glass, with `TOOLCRAB_GLASS_MUTED=1`. Call after
/// every theme change, which puts the theme's own colour back.
pub fn apply_theme(cx: &mut App) {
    if switched_on(std::env::var(MUTED_ENV).ok().as_deref()) {
        strengthen(look(Place::Main), cx);
    }
}

fn strengthen(look: Look, cx: &mut App) {
    let theme = cx.theme();
    let muted = readable_muted(
        theme.muted_foreground,
        theme.foreground,
        &[theme.background, theme.sidebar, theme.popover],
        look,
    );
    if muted != theme.muted_foreground {
        Theme::update(cx, |theme| theme.muted_foreground = muted);
    }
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

    /// The contrast of `text` on `surface` at `alpha` over a wallpaper of the grey `wall`.
    fn contrast_over(text: Hsla, surface: Hsla, alpha: f32, wall: f32) -> f32 {
        let wall = gpui::hsla(0.0, 0.0, wall, 1.0);
        let under = luminance(mix(wall.into(), surface.into(), alpha));
        let text = luminance(text.into());
        (text.max(under) + 0.05) / (text.min(under) + 0.05)
    }

    #[test]
    fn the_contrast_formula_knows_its_ends() {
        let (white, black) = (gpui::white(), gpui::black());
        assert!((contrast_over(white, black, 1.0, 0.5) - 21.0).abs() < 0.01);
        assert!((contrast_over(white, white, 1.0, 0.5) - 1.0).abs() < 0.001);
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
                        let [black, white] =
                            [0.0, 1.0].map(|wall| contrast_over(text, surface, alpha, wall));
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

    #[test]
    fn a_grey_wallpaper_between_the_ends_counts_as_the_worst() {
        let grey = gpui::hsla(0.0, 0.0, 0.5, 1.0);
        for wall in [0.0, 1.0] {
            assert!(contrast_over(grey, gpui::white(), 0.0, wall) > 3.0);
        }
        assert_eq!(worst(grey, gpui::white(), 0.0), 1.0);
    }

    fn strengthened(theme: &gpui_component::ThemeColor, look: Look) -> Hsla {
        readable_muted(
            theme.muted_foreground,
            theme.foreground,
            &[theme.background, theme.sidebar, theme.popover],
            look,
        )
    }

    #[test]
    fn muted_text_reads_over_every_wallpaper_and_is_no_stronger_than_needed() {
        use gpui_component::ThemeColor;
        for (name, theme) in [("light", ThemeColor::light()), ("dark", ThemeColor::dark())] {
            for mode in [Mode::Blur, Mode::Alpha] {
                for opacity in [90, 80, 60] {
                    let look = decide(mode, opacity, Place::Main, false);
                    let muted = strengthened(&theme, look);
                    let mut least = f32::MAX;
                    for surface in [theme.background, theme.sidebar, theme.popover] {
                        for wall in 0..=20 {
                            let wall = wall as f32 / 20.0;
                            let ratio = contrast_over(muted, surface, look.alpha, wall);
                            assert!(ratio >= 4.5, "{name} {opacity}% wall {wall}: {ratio}");
                            least = least.min(ratio);
                        }
                    }
                    if muted != theme.muted_foreground {
                        assert!(least < 4.8, "{name} {opacity}%: {least} is too strong");
                    }
                    println!("{name} {opacity}%: {:?} {least:.2}", muted.to_rgb());
                }
            }
        }
    }

    #[test]
    fn muted_text_stays_the_themes_when_nothing_shows_through_or_it_reads_already() {
        use gpui_component::ThemeColor;
        let (light, dark) = (ThemeColor::light(), ThemeColor::dark());
        for theme in [&light, &dark] {
            for (mode, opacity) in [
                (Mode::Solid, 40),
                (Mode::Solid, 100),
                (Mode::Mica, 40),
                (Mode::Blur, 100),
                (Mode::Alpha, 100),
            ] {
                let look = decide(mode, opacity, Place::Main, false);
                assert_eq!(strengthened(theme, look), theme.muted_foreground);
            }
        }
        let (page, weak) = (gpui::white(), gpui::hsla(0.0, 0.0, 0.8, 1.0));
        for (mode, opacity) in [(Mode::Solid, 90), (Mode::Blur, 100)] {
            let look = decide(mode, opacity, Place::Main, false);
            let kept = readable_muted(weak, gpui::black(), &[page], look);
            assert_eq!(kept, weak, "a theme's own weak colour is its own business");
        }
        let at = |opacity| decide(Mode::Blur, opacity, Place::Main, false);
        assert_eq!(strengthened(&dark, at(90)), dark.muted_foreground);
        assert_ne!(strengthened(&dark, at(80)), dark.muted_foreground);
        assert_ne!(strengthened(&light, at(99)), light.muted_foreground);
    }

    #[test]
    fn muted_text_goes_past_a_weak_body_text_and_ends_at_the_strongest_colour() {
        let grey = |l| gpui::hsla(0.0, 0.0, l, 1.0);
        let look = |opacity| decide(Mode::Blur, opacity, Place::Main, false);
        // The body text itself does not read at 60 %.
        let (page, body) = (grey(1.0), grey(0.45));
        assert!(worst(body, page, 0.6) < 4.5);
        let muted = readable_muted(grey(0.6), body, &[page], look(60));
        assert!(muted.l > 0.1, "no further than needed");
        assert!(muted.l < body.l && worst(muted, page, 0.6) >= 4.5);
        // At 40 % not even white reads on a dark page.
        let muted = readable_muted(grey(0.6), grey(0.9), &[grey(0.1)], look(40));
        assert_eq!(muted, gpui::white());
    }

    #[test]
    fn a_shape_stays_as_dense_while_another_fades_in_over_it() {
        for opacity in [40, 80, 90, 100] {
            let look = decide(Mode::Blur, opacity, Place::Shaped, false);
            for whole in [0.5, 1.0] {
                for over in [0.0, 0.01, 0.5, 0.99, 1.0] {
                    let coat = |part: f32| 1.0 - look.alpha * part;
                    let covered = 1.0 - coat(look.under(whole, over)) * coat(over);
                    let wanted = look.alpha * whole.max(over);
                    assert!(
                        (covered - wanted).abs() < 1e-4,
                        "{opacity}% {whole} {over}: {covered}"
                    );
                }
            }
            assert_eq!(look.under(1.0, 1.0), 0.0);
        }
    }

    #[gpui::test]
    fn the_whole_apps_muted_colour_changes_until_the_next_theme_change(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui_component::ThemeMode;
        cx.update(|cx| {
            gpui_component::init(cx);
            for mode in [ThemeMode::Light, ThemeMode::Dark, ThemeMode::Light] {
                Theme::change(mode, None, cx);
                let own = cx.theme().colors;
                strengthen(decide(Mode::Solid, 60, Place::Main, false), cx);
                assert_eq!(cx.theme().muted_foreground, own.muted_foreground);
                let glass = decide(Mode::Blur, 60, Place::Main, false);
                strengthen(glass, cx);
                let muted = cx.theme().muted_foreground;
                assert_ne!(muted, own.muted_foreground);
                assert!(worst(muted, own.sidebar, 0.6) >= 4.5);
                assert_eq!(cx.theme().foreground, own.foreground, "body text stays");
            }
        });
    }
}
