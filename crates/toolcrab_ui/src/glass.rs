//! SPIKE: how translucent Toolcrab's windows are, picked at start by `TOOLCRAB_GLASS`
//! (`solid`, `glass`, `blur`, `alpha`, `mica`) and `TOOLCRAB_GLASS_OPACITY` (40–100, in percent
//! of our background colour over what is behind the window). `TOOLCRAB_GLASS_EDGE=1` adds light
//! on a pane's edges. For `glass`: `TOOLCRAB_GLASS_STYLE` (`regular`, `clear`) and
//! `TOOLCRAB_GLASS_TINT` (`system`, `own`), who lays our colour on it.

use std::sync::OnceLock;

use gpui::prelude::*;
use gpui::{AnyElement, App, Background, Hsla, Pixels, Rgba, WindowBackgroundAppearance, px};
use gpui_component::{ActiveTheme, Theme};
use toolcrab_platform::GlassLook;

pub mod mask;

const MODE_ENV: &str = "TOOLCRAB_GLASS";
const OPACITY_ENV: &str = "TOOLCRAB_GLASS_OPACITY";
const MUTED_ENV: &str = "TOOLCRAB_GLASS_MUTED";
const EDGE_ENV: &str = "TOOLCRAB_GLASS_EDGE";
const STYLE_ENV: &str = "TOOLCRAB_GLASS_STYLE";
const TINT_ENV: &str = "TOOLCRAB_GLASS_TINT";
const MIN_OPACITY: u8 = 40;
const MAX_OPACITY: u8 = 100;
const DEFAULT_OPACITY: u8 = 80;
/// The white a pane has at its top edge with `TOOLCRAB_GLASS_EDGE=1`; none at the bottom.
const SHEEN: f32 = 0.04;
/// The corners macOS 27 gives a window without a title bar; it has no public call for them.
const WINDOW_RADIUS: f32 = 16.0;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Solid,
    /// The system's glass material (macOS 26 and later); `Blur` where there is none.
    Glass,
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
            Some("glass") => Self::Glass,
            Some("blur") => Self::Blur,
            Some("alpha") => Self::Alpha,
            Some("mica") => Self::Mica,
            _ => Self::Solid,
        }
    }

    /// The mode a system with or without a glass material can show.
    fn supported(self, glass: bool) -> Self {
        if self == Self::Glass && !glass {
            Self::Blur
        } else {
            self
        }
    }
}

/// The window a surface is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Main,
    /// A window its surface fills: the popover, the launcher window.
    Filled,
    /// A clear window with rounded rectangles in it: the pill, the floating panels.
    Shaped,
    /// A clear window with an outline of its own, which no glass view has.
    Island,
}

/// How a window and the surface in it are drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    pub window: WindowBackgroundAppearance,
    /// 0–1, for the surface's background only, never its text.
    pub alpha: f32,
    /// Something behind the window may show through, so nothing opaque may lie under the surface.
    pub glass: bool,
    /// We paint the surface's colour; otherwise the system's glass is tinted with it.
    pub coat: bool,
    /// The share of white over the surface at its top edge, fading to none at the bottom.
    pub sheen: f32,
}

impl Look {
    /// `colour` as this look's surface paints it, without the sheen.
    pub fn tint(&self, colour: Hsla) -> Hsla {
        match (self.glass, self.coat) {
            (false, _) => colour,
            (true, true) => colour.opacity(self.alpha),
            (true, false) => colour.opacity(0.0),
        }
    }

    /// `colour` as this look's surface paints it. The sheen is part of the background, so it
    /// never lies over text.
    pub fn paint(&self, colour: Hsla) -> Background {
        let tint = self.tint(colour);
        if self.sheen <= 0.0 {
            return tint.into();
        }
        let top = lit(tint, self.sheen * colour.a);
        // From the same hue, or the fade would pass through a grey.
        let bottom = if tint.a > 0.0 { tint } else { top.opacity(0.0) };
        gpui::linear_gradient(
            180.0,
            gpui::linear_color_stop(top, 0.0),
            gpui::linear_color_stop(bottom, 1.0),
        )
    }

    /// The line of light round an outline that is no rectangle: light at its top, dark at its
    /// bottom. `None` without `TOOLCRAB_GLASS_EDGE`.
    pub fn rim(&self, alpha: f32, dark: bool) -> Option<Background> {
        let (light, shade) = edge_colours(dark);
        (self.sheen > 0.0).then(|| {
            gpui::linear_gradient(
                180.0,
                gpui::linear_color_stop(light.opacity(alpha), 0.0),
                gpui::linear_color_stop(shade.opacity(alpha), 1.0),
            )
        })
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
        // The island's outline moves and is no rectangle: a blur with a mask follows it.
        Mode::Glass if place != Place::Island => Some(WindowBackgroundAppearance::Transparent),
        Mode::Glass => Some(WindowBackgroundAppearance::Blurred),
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
            coat: mode != Mode::Glass || place == Place::Island,
            sheen: 0.0,
        },
        None => Look {
            window: match place {
                Place::Main | Place::Filled => WindowBackgroundAppearance::Opaque,
                Place::Shaped | Place::Island => WindowBackgroundAppearance::Transparent,
            },
            alpha: 1.0,
            glass: false,
            coat: true,
            sheen: 0.0,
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

/// What the environment picked.
#[derive(Debug, Clone, Copy)]
struct Choice {
    mode: Mode,
    opacity: u8,
    /// The system's clear glass instead of its regular one.
    clear: bool,
    /// Our colour is painted over the glass instead of tinting it.
    own_tint: bool,
    edge: bool,
}

/// The choice as the environment had it when it was first asked.
fn choice() -> Choice {
    static CHOICE: OnceLock<Choice> = OnceLock::new();
    *CHOICE.get_or_init(|| {
        let read = |name| std::env::var(name).ok();
        let is = |name, value: &str| read(name).is_some_and(|word| word.trim() == value);
        let asked = Mode::parse(read(MODE_ENV).as_deref());
        let mode = asked.supported(toolcrab_platform::glass_available());
        if mode != asked {
            log::warn!("this system has no glass material: a blur is used instead");
        }
        Choice {
            mode,
            opacity: parse_opacity(read(OPACITY_ENV).as_deref()),
            clear: is(STYLE_ENV, "clear"),
            own_tint: is(TINT_ENV, "own"),
            edge: switched_on(read(EDGE_ENV).as_deref()),
        }
    })
}

/// `look` with the choices that only a translucent one has.
fn finished(look: Look, own_tint: bool, edge: bool) -> Look {
    Look {
        coat: look.coat || own_tint,
        sheen: if look.glass && edge { SHEEN } else { 0.0 },
        ..look
    }
}

/// The look of a surface in `place`, as the environment picked it when it was first asked.
pub fn look(place: Place) -> Look {
    let choice = choice();
    let look = decide(
        choice.mode,
        choice.opacity,
        place,
        cfg!(target_os = "windows"),
    );
    finished(look, choice.own_tint, choice.edge)
}

/// `colour` with a coat of white at `share` over it.
fn lit(colour: Hsla, share: f32) -> Hsla {
    let alpha = share + colour.a * (1.0 - share);
    if alpha <= 0.0 {
        return gpui::white().opacity(0.0);
    }
    let mut lit = mix(colour.into(), gpui::white().into(), share / alpha);
    lit.a = alpha;
    lit.into()
}

/// The lines of light and shade inside a pane's edges.
fn edge_colours(dark: bool) -> (Hsla, Hsla) {
    let light = if dark { 0.22 } else { 0.7 };
    (gpui::white().opacity(light), gpui::black().opacity(0.14))
}

/// The unseen and the thin layers of a translucent surface: what keeps the system's blur or
/// glass under it, and the lines on its edges with `TOOLCRAB_GLASS_EDGE=1`. Add them to the
/// element painted with `look(place).paint(..)`, before its content. `radius` is the surface's
/// (`None`: the window's own corners), `border` the width of its border. Nothing in a solid look.
pub fn layers(place: Place, radius: Option<Pixels>, border: Pixels, cx: &App) -> Vec<AnyElement> {
    let look = look(place);
    let theme = cx.theme();
    let radius = radius.unwrap_or(match place {
        Place::Filled if toolcrab_platform::SYSTEM_FRAMES_PANELS => px(WINDOW_RADIUS),
        // Square under the title bar; the window itself cuts its lower corners.
        _ => px(0.0),
    });
    let colour = match place {
        Place::Main | Place::Filled => theme.background,
        Place::Shaped | Place::Island => theme.popover,
    };
    let glass = GlassLook {
        clear: choice().clear,
        dark: theme.is_dark(),
        tint: (!look.coat).then(|| {
            let colour = Rgba::from(colour);
            [colour.r, colour.g, colour.b, look.alpha].map(f64::from)
        }),
    };
    let follower = mask::follower(place, radius, border, glass);
    follower
        .map(IntoElement::into_any_element)
        .into_iter()
        .chain(edge(look, radius - border, theme.is_dark()))
        .collect()
}

/// Light inside the top and left edge of a pane, shade inside the bottom one.
fn edge(look: Look, radius: Pixels, dark: bool) -> Vec<AnyElement> {
    if look.sheen <= 0.0 {
        return Vec::new();
    }
    let (light, shade) = edge_colours(dark);
    let line = || {
        gpui::div()
            .absolute()
            .inset_0()
            .rounded(radius.max(px(0.0)))
    };
    vec![
        line()
            .border_t_1()
            .border_l_1()
            .border_color(light)
            .into_any_element(),
        line().border_b_1().border_color(shade).into_any_element(),
    ]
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
/// from black to white, anywhere from no sheen to `sheen`; the colours count as opaque, mixed in
/// sRGB as the window server does.
fn worst(text: Hsla, surface: Hsla, alpha: f32, sheen: f32) -> f32 {
    let text = luminance(text.into());
    let [dark, light] = [(gpui::black(), 0.0), (gpui::white(), sheen)].map(|(wall, sheen)| {
        let under = mix(wall.into(), surface.into(), alpha);
        luminance(mix(under, gpui::white().into(), sheen))
    });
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
            .all(|surface| worst(text, *surface, look.alpha, look.sheen) >= MUTED_CONTRAST)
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

    const PLACES: [Place; 4] = [Place::Main, Place::Filled, Place::Shaped, Place::Island];

    #[test]
    fn solid_is_todays_look_at_any_opacity() {
        for opacity in [0, 40, 80, 100, 255] {
            for (place, window) in
                PLACES
                    .into_iter()
                    .zip([Opaque, Opaque, Transparent, Transparent])
            {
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
        assert_eq!(Mode::parse(Some("glass")), Mode::Glass);
        assert_eq!(Mode::parse(Some("alpha")), Mode::Alpha);
        assert_eq!(Mode::parse(Some("mica")), Mode::Mica);
        for word in [None, Some(""), Some("solid"), Some("BLUR"), Some("glas")] {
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
            (worst(white, black, 0.0, 0.0) - 1.0).abs() < 0.001,
            "all wallpaper"
        );
        assert!(
            (worst(white, black, 1.0, 0.0) - 21.0).abs() < 0.01,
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
                    [0.0, SHEEN].map(|sheen| {
                        (0..=100)
                            .rev()
                            .take_while(|p| worst(text, surface, *p as f32 / 100.0, sheen) >= ratio)
                            .last()
                    })
                };
                println!(
                    "{name} {what} (black/white wall) {} | without and with sheen 7:1 from {:?}, 4.5:1 from {:?}",
                    cells.join("  "),
                    least(7.0),
                    least(4.5)
                );
            }
        }
        let (light, dark) = (ThemeColor::light(), ThemeColor::dark());
        let default = f32::from(DEFAULT_OPACITY) / 100.0;
        for (name, theme) in [("light", light), ("dark", dark)] {
            for percent in [60, 80, 90] {
                let alpha = percent as f32 / 100.0;
                let on =
                    |text| [0.0, SHEEN].map(|sheen| worst(text, theme.background, alpha, sheen));
                let ([body, lit], [muted, lit_muted]) =
                    (on(theme.foreground), on(theme.muted_foreground));
                println!(
                    "{name} {percent}% worst without / with sheen: body {body:.2} / {lit:.2}, \
                     muted {muted:.2} / {lit_muted:.2}"
                );
            }
            for sheen in [0.0, SHEEN] {
                assert!(worst(theme.foreground, theme.background, default, sheen) >= 7.0);
            }
        }
    }

    #[test]
    fn a_grey_wallpaper_between_the_ends_counts_as_the_worst() {
        let grey = gpui::hsla(0.0, 0.0, 0.5, 1.0);
        for wall in [0.0, 1.0] {
            assert!(contrast_over(grey, gpui::white(), 0.0, wall) > 3.0);
        }
        assert_eq!(worst(grey, gpui::white(), 0.0, 0.0), 1.0);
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
        assert!(worst(body, page, 0.6, 0.0) < 4.5);
        let muted = readable_muted(grey(0.6), body, &[page], look(60));
        assert!(muted.l > 0.1, "no further than needed");
        assert!(muted.l < body.l && worst(muted, page, 0.6, 0.0) >= 4.5);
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

    #[test]
    fn glass_falls_back_to_a_blur_and_only_the_island_keeps_one() {
        assert_eq!(Mode::Glass.supported(true), Mode::Glass);
        assert_eq!(Mode::Glass.supported(false), Mode::Blur);
        for mode in [Mode::Solid, Mode::Blur, Mode::Alpha, Mode::Mica] {
            assert_eq!(mode.supported(false), mode);
        }
        let page = gpui::hsla(0.6, 0.5, 0.4, 1.0);
        for place in PLACES {
            let look = decide(Mode::Glass, 70, place, false);
            let island = place == Place::Island;
            let window = if island { Blurred } else { Transparent };
            assert_eq!((look.window, look.glass, look.coat), (window, true, island));
            assert_eq!(look.tint(page).a, if island { 0.7 } else { 0.0 });
            let own = finished(look, true, false);
            assert_eq!(own.tint(page).a, 0.7, "our own coat, {place:?}");
        }
    }

    #[test]
    fn only_a_translucent_look_with_the_switch_has_edges() {
        for (mode, edge_on, lines) in [
            (Mode::Solid, true, 0),
            (Mode::Mica, true, 0),
            (Mode::Blur, false, 0),
            (Mode::Blur, true, 2),
            (Mode::Alpha, true, 2),
            (Mode::Glass, true, 2),
        ] {
            let look = finished(decide(mode, 80, Place::Filled, false), false, edge_on);
            assert_eq!(edge(look, px(12.0), true).len(), lines, "{mode:?}");
            assert_eq!(look.rim(1.0, true).is_some(), lines > 0, "{mode:?}");
            let colour = gpui::hsla(0.1, 0.2, 0.3, 1.0);
            let plain = Background::from(look.tint(colour));
            assert_eq!(look.paint(colour) == plain, lines == 0, "{mode:?}");
        }
    }

    #[test]
    fn a_lit_colour_covers_as_white_over_it_does() {
        let colour = gpui::hsla(0.6, 0.5, 0.3, 1.0);
        for alpha in [0.0, 0.4, 0.8, 1.0] {
            for wall in [gpui::black(), gpui::white()] {
                let over = |top: Hsla, under: Rgba| mix(under, top.into(), top.a);
                let two = over(
                    gpui::white().opacity(SHEEN),
                    over(colour.opacity(alpha), wall.into()),
                );
                let one = over(lit(colour.opacity(alpha), SHEEN), wall.into());
                for (a, b) in [(one.r, two.r), (one.g, two.g), (one.b, two.b)] {
                    assert!((a - b).abs() < 1e-3, "{alpha}: {one:?} {two:?}");
                }
            }
        }
        assert_eq!(lit(colour.opacity(0.0), 0.0).a, 0.0);
    }

    #[test]
    fn muted_text_reads_under_the_sheen_too() {
        use gpui_component::ThemeColor;
        let dark = ThemeColor::dark();
        let plain = decide(Mode::Blur, 80, Place::Main, false);
        let bright = finished(plain, false, true);
        let (before, after) = (strengthened(&dark, plain), strengthened(&dark, bright));
        assert!(worst(before, dark.background, 0.8, SHEEN) < 4.5);
        for surface in [dark.background, dark.sidebar, dark.popover] {
            for sheen in [0.0, SHEEN / 2.0, SHEEN] {
                assert!(worst(after, surface, 0.8, sheen) >= 4.5);
            }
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
                assert!(worst(muted, own.sidebar, 0.6, 0.0) >= 4.5);
                assert_eq!(cx.theme().foreground, own.foreground, "body text stays");
            }
        });
    }
}
