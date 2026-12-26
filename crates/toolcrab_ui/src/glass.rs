//! What Toolcrab's windows have behind their content: solid colour, our colour over what is
//! behind the window, over the system's blur of it, or over the system's glass. The user picks
//! the kind and the opacity (`set`); what the system offers and asks for (`System`) decides what
//! is shown. We always paint our colour over the system's material ourselves: macOS drops a glass
//! tint while the window is not active.

use std::collections::HashMap;

use gpui::prelude::*;
use gpui::{
    AnyElement, AnyWindowHandle, App, Global, Hsla, Pixels, Rgba, Window,
    WindowBackgroundAppearance, WindowId, px,
};
use gpui_component::{ActiveTheme, Root, Theme};

pub mod mask;

/// What the user has before choosing: the kind of background, and its opacity in percent.
pub const DEFAULT_BACKDROP: Backdrop = Backdrop::Glass;
pub const DEFAULT_OPACITY: u8 = 70;

/// The opacity is one of `MIN_OPACITY`, `MIN_OPACITY + OPACITY_STEP`, … `MAX_OPACITY` percent.
pub const MIN_OPACITY: u8 = 50;
pub const MAX_OPACITY: u8 = 100;
pub const OPACITY_STEP: u8 = 5;

/// The corners macOS 27 gives a window without a title bar; it has no public call for them.
const WINDOW_RADIUS: f32 = 16.0;

/// The kind of a window's background, from the plainest to the one that asks most of the system.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Backdrop {
    #[default]
    Solid,
    /// Our colour alone over what is behind the window, without a blur.
    Transparent,
    /// Our colour over the system's blur.
    Blur,
    /// Our colour over the system's glass material (macOS 26 and later).
    Glass,
}

impl Backdrop {
    pub const ALL: [Self; 4] = [Self::Solid, Self::Transparent, Self::Blur, Self::Glass];

    /// Its word in the config file.
    pub fn as_config(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::Transparent => "transparent",
            Self::Blur => "blur",
            Self::Glass => "glass",
        }
    }

    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_config() == word)
    }

    /// The kind to show where the system cannot show this one.
    fn plainer(self) -> Self {
        match self {
            Self::Glass => Self::Blur,
            Self::Blur => Self::Transparent,
            Self::Transparent | Self::Solid => Self::Solid,
        }
    }
}

/// A setting of the system that asks for solid windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Solidifier {
    ReduceTransparency,
    IncreaseContrast,
}

/// What the system can show behind a window and what the user asked it for. The default offers
/// only solid windows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct System {
    /// Windows can be translucent, with and without a blur.
    pub translucent: bool,
    /// It has a glass material; counts only with `translucent`.
    pub glass: bool,
    pub reduce_transparency: bool,
    pub increase_contrast: bool,
}

impl Global for System {}

impl System {
    /// The system as the app last read it; the default before that.
    pub fn now(cx: &App) -> Self {
        cx.try_global::<Self>().copied().unwrap_or_default()
    }

    pub fn offers(self, kind: Backdrop) -> bool {
        match kind {
            Backdrop::Solid => true,
            Backdrop::Transparent | Backdrop::Blur => self.translucent,
            Backdrop::Glass => self.translucent && self.glass,
        }
    }

    /// `kind`, or the nearest plainer one this system can show.
    pub fn nearest(self, mut kind: Backdrop) -> Backdrop {
        while !self.offers(kind) {
            kind = kind.plainer();
        }
        kind
    }

    /// The setting that makes every window solid now. macOS turns Reduce Transparency on with
    /// Increase Contrast, so the latter is named first: it is the one to turn off.
    pub fn solidifier(self) -> Option<Solidifier> {
        if self.increase_contrast {
            Some(Solidifier::IncreaseContrast)
        } else {
            self.reduce_transparency
                .then_some(Solidifier::ReduceTransparency)
        }
    }
}

/// The one decision: the kind `system` shows when the user chose `chosen`.
pub fn shown(chosen: Backdrop, system: System) -> Backdrop {
    match system.solidifier() {
        Some(_) => Backdrop::Solid,
        None => system.nearest(chosen),
    }
}

/// `percent` held to the opacities there are: the nearest step in the range.
pub fn held_opacity(percent: i64) -> u8 {
    let held = percent.clamp(i64::from(MIN_OPACITY), i64::from(MAX_OPACITY)) as u8;
    let step = OPACITY_STEP;
    MIN_OPACITY + (held - MIN_OPACITY + step / 2) / step * step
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
}

impl Look {
    /// `colour` as this look's surface paints it.
    pub fn paint(&self, colour: Hsla) -> Hsla {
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

/// How a surface in `place` is drawn on a background of `kind`; solid ignores `opacity`.
fn decide(kind: Backdrop, opacity: u8, place: Place) -> Look {
    let window = match kind {
        Backdrop::Solid => {
            return Look {
                window: match place {
                    Place::Main | Place::Filled => WindowBackgroundAppearance::Opaque,
                    Place::Shaped | Place::Island => WindowBackgroundAppearance::Transparent,
                },
                alpha: 1.0,
                glass: false,
            };
        }
        // The island's outline moves and is no rectangle: a blur with a mask follows it.
        Backdrop::Glass if place != Place::Island => WindowBackgroundAppearance::Transparent,
        Backdrop::Glass | Backdrop::Blur => WindowBackgroundAppearance::Blurred,
        Backdrop::Transparent => WindowBackgroundAppearance::Transparent,
    };
    Look {
        window,
        alpha: f32::from(opacity) / 100.0,
        glass: true,
    }
}

/// The background every window has now; solid until the first `set`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Shown {
    kind: Backdrop,
    opacity: u8,
}

impl Global for Shown {}

fn now(cx: &App) -> Shown {
    cx.try_global::<Shown>().copied().unwrap_or_default()
}

/// An open window and the background it was given last.
struct Followed {
    handle: AnyWindowHandle,
    place: Place,
    window: WindowBackgroundAppearance,
}

#[derive(Default)]
struct Windows(HashMap<WindowId, Followed>);

impl Global for Windows {}

/// Shows the user's choice, as far as the system lets it (`shown`), in every open window that
/// `follow`s and in those opened later. Call `apply_theme` after it.
pub fn set(chosen: Backdrop, opacity: u8, cx: &mut App) {
    let next = Shown {
        kind: shown(chosen, System::now(cx)),
        opacity,
    };
    if now(cx) == next {
        return;
    }
    cx.set_global(next);
    // Deferred: the change may come from one of these windows, which cannot be reached then.
    cx.defer(|cx| {
        let windows: Vec<_> = cx
            .default_global::<Windows>()
            .0
            .iter()
            .map(|(id, followed)| (*id, followed.handle))
            .collect();
        for (id, handle) in windows {
            if handle
                .update(cx, |_, window, cx| refit(window, cx))
                .is_err()
            {
                cx.default_global::<Windows>().0.remove(&id);
            }
        }
        cx.refresh_windows();
    });
}

/// Keeps the background of a window in `place` in step with `set`. Call while the window is
/// built, with `look(place, cx).window` as its background.
pub fn follow(place: Place, window: &Window, cx: &mut App) {
    let open: Vec<WindowId> = cx.windows().iter().map(|open| open.window_id()).collect();
    let followed = Followed {
        handle: window.window_handle(),
        place,
        window: look(place, cx).window,
    };
    let windows = &mut cx.default_global::<Windows>().0;
    windows.retain(|id, _| open.contains(id));
    windows.insert(followed.handle.window_id(), followed);
    mask::keep(&open, cx);
    mask::start(place, window, cx);
}

/// Gives a followed window the background there is now.
fn refit(window: &mut Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    let Some(place) = cx.default_global::<Windows>().0.get(&id).map(|w| w.place) else {
        return;
    };
    let wanted = look(place, cx).window;
    if let Some(followed) = cx.default_global::<Windows>().0.get_mut(&id)
        && followed.window != wanted
    {
        followed.window = wanted;
        window.set_background_appearance(wanted);
        mask::start(place, window, cx);
    }
    if now(cx).kind != Backdrop::Glass {
        mask::clear_glass(window, cx);
    }
}

/// `root` without a background of its own where windows can be translucent: its view paints the
/// whole window then, opaque in a solid look.
pub fn clear_root(root: Root, cx: &App) -> Root {
    if System::now(cx).translucent {
        root.bg(gpui::transparent_black())
    } else {
        root
    }
}

/// The look of a surface in `place` now.
pub fn look(place: Place, cx: &App) -> Look {
    let Shown { kind, opacity } = now(cx);
    decide(kind, opacity, place)
}

/// The unseen child of a translucent surface that keeps the system's blur or glass under it. Add
/// it to the element painted with `look(place, cx).paint(..)`. `radius` is the surface's
/// (`None`: the window's own corners), `border` the width of its border.
pub fn material(
    place: Place,
    radius: Option<Pixels>,
    border: Pixels,
    cx: &App,
) -> Option<AnyElement> {
    let radius = radius.unwrap_or(match place {
        Place::Filled if toolcrab_platform::SYSTEM_FRAMES_PANELS => px(WINDOW_RADIUS),
        // Square under the title bar; the window itself cuts its lower corners.
        _ => px(0.0),
    });
    mask::follower(place, radius, border, cx).map(IntoElement::into_any_element)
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

/// Strengthens the theme's muted text while windows are translucent. Call after every theme
/// change, which puts the theme's own colour back.
pub fn apply_theme(cx: &mut App) {
    strengthen(look(Place::Main, cx), cx);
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
    use WindowBackgroundAppearance::{Blurred, Opaque, Transparent};

    const PLACES: [Place; 4] = [Place::Main, Place::Filled, Place::Shaped, Place::Island];

    #[test]
    fn solid_is_an_opaque_colour_at_any_opacity() {
        for opacity in [50, 80, 100] {
            for (place, window) in
                PLACES
                    .into_iter()
                    .zip([Opaque, Opaque, Transparent, Transparent])
            {
                let look = decide(Backdrop::Solid, opacity, place);
                assert_eq!((look.window, look.alpha, look.glass), (window, 1.0, false));
                let colour = gpui::hsla(0.3, 0.4, 0.5, 0.9);
                assert_eq!(look.paint(colour), colour, "the very same colour");
            }
        }
    }

    #[test]
    fn our_colour_has_the_chosen_opacity_in_every_place() {
        for (kind, window) in [
            (Backdrop::Blur, Blurred),
            (Backdrop::Transparent, Transparent),
        ] {
            for place in PLACES {
                for (opacity, alpha) in [(50, 0.5), (80, 0.8), (100, 1.0)] {
                    let look = decide(kind, opacity, place);
                    assert_eq!((look.window, look.glass), (window, true));
                    assert_eq!(look.alpha, alpha, "{kind:?} {opacity}");
                    assert_eq!(look.paint(gpui::white()).a, alpha);
                }
            }
        }
    }

    #[test]
    fn an_opacity_is_held_to_the_range_and_to_its_steps() {
        for (percent, held) in [
            (i64::MIN, 50),
            (-1, 50),
            (0, 50),
            (45, 50),
            (49, 50),
            (50, 50),
            (52, 50),
            (53, 55),
            (57, 55),
            (60, 60),
            (97, 95),
            (98, 100),
            (100, 100),
            (101, 100),
            (296, 100),
            (i64::MAX, 100),
        ] {
            assert_eq!(held_opacity(percent), held, "{percent}");
        }
        assert_eq!(held_opacity(DEFAULT_OPACITY.into()), DEFAULT_OPACITY);
    }

    #[test]
    fn each_kind_has_its_own_word_and_no_other_word_is_one() {
        let words = Backdrop::ALL.map(Backdrop::as_config);
        assert_eq!(words, ["solid", "transparent", "blur", "glass"]);
        for kind in Backdrop::ALL {
            assert_eq!(Backdrop::parse(kind.as_config()), Some(kind));
        }
        for word in ["", "Blur", " blur", "alpha", "mica", "glas"] {
            assert_eq!(Backdrop::parse(word), None, "{word:?}");
        }
    }

    #[test]
    fn the_shown_kind_is_the_nearest_the_system_offers_and_solid_when_it_asks_for_that() {
        use Backdrop::{Blur, Glass, Solid, Transparent};
        for (translucent, glass, expected) in [
            (true, true, [Solid, Transparent, Blur, Glass]),
            (true, false, [Solid, Transparent, Blur, Blur]),
            (false, true, [Solid; 4]),
            (false, false, [Solid; 4]),
        ] {
            for (chosen, expected) in Backdrop::ALL.into_iter().zip(expected) {
                for (reduce_transparency, increase_contrast, solidifier) in [
                    (false, false, None),
                    (true, false, Some(Solidifier::ReduceTransparency)),
                    (false, true, Some(Solidifier::IncreaseContrast)),
                    (true, true, Some(Solidifier::IncreaseContrast)),
                ] {
                    let system = System {
                        translucent,
                        glass,
                        reduce_transparency,
                        increase_contrast,
                    };
                    assert_eq!(system.solidifier(), solidifier, "{system:?}");
                    let expected = if solidifier.is_some() {
                        Solid
                    } else {
                        expected
                    };
                    assert_eq!(shown(chosen, system), expected, "{chosen:?} {system:?}");
                }
            }
        }
    }

    const MAC: System = System {
        translucent: true,
        glass: true,
        reduce_transparency: false,
        increase_contrast: false,
    };

    fn background(window: &Window, cx: &App) -> WindowBackgroundAppearance {
        cx.global::<Windows>().0[&window.window_handle().window_id()].window
    }

    #[gpui::test]
    fn a_change_reaches_every_open_window_also_from_inside_one(cx: &mut gpui::TestAppContext) {
        let windows: Vec<AnyWindowHandle> = PLACES
            .into_iter()
            .map(|place| {
                let window = cx.add_window(|window, cx| {
                    follow(place, window, cx);
                    gpui::Empty
                });
                window.into()
            })
            .collect();
        let seen = |cx: &mut gpui::TestAppContext| {
            cx.run_until_parked();
            windows
                .iter()
                .map(|open| {
                    open.update(cx, |_, window, cx| background(window, cx))
                        .unwrap()
                })
                .collect::<Vec<_>>()
        };
        let solid = [Opaque, Opaque, Transparent, Transparent];
        assert_eq!(seen(cx), solid);
        cx.update(|cx| {
            cx.set_global(MAC);
            set(Backdrop::Blur, 60, cx);
            assert_eq!(look(Place::Main, cx).alpha, 0.6, "at once");
        });
        assert_eq!(seen(cx), [Blurred; 4]);
        let inside = windows[0].update(cx, |_, _, cx| set(Backdrop::Glass, 60, cx));
        inside.unwrap();
        assert_eq!(seen(cx), [Transparent, Transparent, Transparent, Blurred]);
        cx.update(|cx| {
            cx.set_global(System {
                reduce_transparency: true,
                ..MAC
            });
            set(Backdrop::Glass, 60, cx);
        });
        assert_eq!(seen(cx), solid);
    }

    #[gpui::test]
    fn a_new_opacity_draws_the_windows_again_and_the_same_choice_does_not(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Counted(std::rc::Rc<std::cell::Cell<usize>>);
        impl Render for Counted {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                self.0.set(self.0.get() + 1);
                gpui::div()
            }
        }
        let drawn = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = drawn.clone();
        cx.add_window(|window, cx| {
            follow(Place::Main, window, cx);
            Counted(count)
        });
        cx.update(|cx| cx.set_global(MAC));
        for (opacity, redrawn) in [(60, true), (60, false), (65, true)] {
            cx.run_until_parked();
            let before = drawn.get();
            cx.update(|cx| set(Backdrop::Blur, opacity, cx));
            cx.run_until_parked();
            assert_eq!(drawn.get() > before, redrawn, "{opacity}");
        }
    }

    #[gpui::test]
    fn a_closed_window_is_forgotten_when_the_next_one_opens(cx: &mut gpui::TestAppContext) {
        let open = |cx: &mut gpui::TestAppContext| -> AnyWindowHandle {
            let window = cx.add_window(|window, cx| {
                follow(Place::Shaped, window, cx);
                gpui::Empty
            });
            window.into()
        };
        let (first, kept) = (open(cx), open(cx));
        first
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
        let last = open(cx);
        cx.update(|cx| {
            let known = &cx.global::<Windows>().0;
            assert_eq!(known.len(), 2);
            assert!(known.contains_key(&kept.window_id()) && known.contains_key(&last.window_id()));
        });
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

    /// Prints the contrast at each opacity: `cargo test -p toolcrab_ui contrast_table --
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
                let cells: Vec<String> = [50, 60, 70, 80, 85, 90, 95, 100]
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
        let default = f32::from(DEFAULT_OPACITY) / 100.0;
        for theme in [ThemeColor::light(), ThemeColor::dark()] {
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
            for kind in [Backdrop::Blur, Backdrop::Transparent] {
                for opacity in [90, 80, 60] {
                    let look = decide(kind, opacity, Place::Main);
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
            for (kind, opacity) in [
                (Backdrop::Solid, 50),
                (Backdrop::Solid, 100),
                (Backdrop::Blur, 100),
                (Backdrop::Transparent, 100),
            ] {
                let look = decide(kind, opacity, Place::Main);
                assert_eq!(strengthened(theme, look), theme.muted_foreground);
            }
        }
        let (page, weak) = (gpui::white(), gpui::hsla(0.0, 0.0, 0.8, 1.0));
        for (kind, opacity) in [(Backdrop::Solid, 90), (Backdrop::Blur, 100)] {
            let look = decide(kind, opacity, Place::Main);
            let kept = readable_muted(weak, gpui::black(), &[page], look);
            assert_eq!(kept, weak, "a theme's own weak colour is its own business");
        }
        let at = |opacity| decide(Backdrop::Blur, opacity, Place::Main);
        assert_eq!(strengthened(&dark, at(90)), dark.muted_foreground);
        assert_ne!(strengthened(&dark, at(80)), dark.muted_foreground);
        assert_ne!(strengthened(&light, at(99)), light.muted_foreground);
    }

    #[test]
    fn muted_text_goes_past_a_weak_body_text_and_ends_at_the_strongest_colour() {
        let grey = |l| gpui::hsla(0.0, 0.0, l, 1.0);
        let look = |opacity| decide(Backdrop::Blur, opacity, Place::Main);
        // The body text itself does not read at 60 %.
        let (page, body) = (grey(1.0), grey(0.45));
        assert!(worst(body, page, 0.6) < 4.5);
        let muted = readable_muted(grey(0.6), body, &[page], look(60));
        assert!(muted.l > 0.1, "no further than needed");
        assert!(muted.l < body.l && worst(muted, page, 0.6) >= 4.5);
        // At 50 % not even white reads on a dark page.
        let muted = readable_muted(grey(0.6), grey(0.9), &[grey(0.1)], look(50));
        assert_eq!(muted, gpui::white());
    }

    #[test]
    fn a_shape_stays_as_dense_while_another_fades_in_over_it() {
        for opacity in [50, 80, 90, 100] {
            let look = decide(Backdrop::Blur, opacity, Place::Shaped);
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
    fn glass_lies_under_a_clear_window_and_the_island_has_a_blur() {
        for place in PLACES {
            let look = decide(Backdrop::Glass, 70, place);
            let island = place == Place::Island;
            let window = if island { Blurred } else { Transparent };
            assert_eq!((look.window, look.glass), (window, true));
        }
    }

    /// The system changes its own colour on a window that is not active, never what we paint.
    #[test]
    fn our_own_colour_lies_over_every_translucent_material_in_every_place() {
        let page = gpui::hsla(0.6, 0.5, 0.4, 1.0);
        for kind in [Backdrop::Glass, Backdrop::Blur, Backdrop::Transparent] {
            for place in PLACES {
                for (opacity, alpha) in [(50, 0.5), (70, 0.7), (100, 1.0)] {
                    let look = decide(kind, opacity, place);
                    assert_eq!(look.paint(page), page.opacity(alpha), "{kind:?} {place:?}");
                }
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
                strengthen(decide(Backdrop::Solid, 60, Place::Main), cx);
                assert_eq!(cx.theme().muted_foreground, own.muted_foreground);
                let glass = decide(Backdrop::Blur, 60, Place::Main);
                strengthen(glass, cx);
                let muted = cx.theme().muted_foreground;
                assert_ne!(muted, own.muted_foreground);
                assert!(worst(muted, own.sidebar, 0.6) >= 4.5);
                assert_eq!(cx.theme().foreground, own.foreground, "body text stays");
            }
        });
    }
}
