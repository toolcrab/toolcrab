//! SPIKE: cuts the system blur to the shapes our windows draw, with `TOOLCRAB_GLASS_MASK=1` in
//! `blur` mode (macOS only).

use std::collections::HashMap;
use std::sync::OnceLock;

use gpui::prelude::*;
use gpui::{App, Bounds, Global, Pixels, Size, Window, WindowId, canvas};
use toolcrab_platform::{BlurMask, BlurOutline, BlurStep};

use super::Mode;

const MASK_ENV: &str = "TOOLCRAB_GLASS_MASK";

/// How far a curve's control points go toward the corner it rounds: a circle's quarter, and a
/// quadratic curve whose control point is that corner.
const CIRCLE: f64 = 0.552_284_75;
const QUADRATIC: f64 = 2.0 / 3.0;

fn cuts(switch: Option<&str>, mode: Mode, macos: bool) -> bool {
    macos && mode == Mode::Blur && super::switched_on(switch)
}

/// Whether windows cut their blur, as the environment said when it was first asked.
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        cuts(
            std::env::var(MASK_ENV).ok().as_deref(),
            super::choice().0,
            cfg!(target_os = "macos"),
        )
    })
}

/// A rounded rectangle drawn in a window.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Surface {
    bounds: Bounds<Pixels>,
    radius: Pixels,
}

/// The cubic curve from `from` to `to` that rounds `corner`.
fn round(from: (f64, f64), to: (f64, f64), corner: (f64, f64), pull: f64) -> BlurStep {
    let toward = |(x, y): (f64, f64)| (x + (corner.0 - x) * pull, y + (corner.1 - y) * pull);
    BlurStep::Curve {
        to,
        first: toward(from),
        second: toward(to),
    }
}

/// The quadratic curve from `from` to `to` with the control point `control`.
pub fn quadratic(from: (f64, f64), to: (f64, f64), control: (f64, f64)) -> BlurStep {
    round(from, to, control, QUADRATIC)
}

impl Surface {
    fn outline(&self) -> BlurOutline {
        let number = |pixels: Pixels| f64::from(f32::from(pixels));
        let (left, top) = (number(self.bounds.left()), number(self.bounds.top()));
        let (right, bottom) = (number(self.bounds.right()), number(self.bounds.bottom()));
        let r = number(self.radius)
            .min((right - left) / 2.0)
            .min((bottom - top) / 2.0)
            .max(0.0);
        let corner = |from, to, at| round(from, to, at, CIRCLE);
        BlurOutline {
            steps: vec![
                BlurStep::Move((left + r, top)),
                BlurStep::Line((right - r, top)),
                corner((right - r, top), (right, top + r), (right, top)),
                BlurStep::Line((right, bottom - r)),
                corner((right, bottom - r), (right - r, bottom), (right, bottom)),
                BlurStep::Line((left + r, bottom)),
                corner((left + r, bottom), (left, bottom - r), (left, bottom)),
                BlurStep::Line((left, top + r)),
                corner((left, top + r), (left + r, top), (left, top)),
            ],
            alpha: 1.0,
        }
    }
}

/// The mask for `surfaces` in a window of `window` size: one that fills it needs no layout.
fn mask_of(surfaces: &[Surface], window: Size<Pixels>) -> BlurMask {
    let close = |a: Pixels, b: Pixels| (f32::from(a) - f32::from(b)).abs() < 0.5;
    match surfaces {
        [] => BlurMask::Hidden,
        [one]
            if close(one.bounds.left(), gpui::px(0.0))
                && close(one.bounds.top(), gpui::px(0.0))
                && close(one.bounds.right(), window.width)
                && close(one.bounds.bottom(), window.height)
                && one.radius * 2.0 <= window.width.min(window.height) =>
        {
            BlurMask::Rounded(f64::from(f32::from(one.radius)))
        }
        _ => BlurMask::Outlines(surfaces.iter().map(Surface::outline).collect()),
    }
}

/// Per window: the surfaces of the frame being drawn, and the mask it has.
#[derive(Default)]
struct Masks {
    drawn: HashMap<WindowId, Vec<Surface>>,
    set: HashMap<WindowId, BlurMask>,
}

impl Global for Masks {}

/// Gives the window `mask` once the frame being drawn is done. Call only while `on`.
pub fn show(mask: BlurMask, window: &Window, cx: &mut App) {
    window.defer(cx, move |window, cx| set(mask, window, cx));
}

fn set(mask: BlurMask, window: &Window, cx: &mut App) {
    let shown = &mut cx.default_global::<Masks>().set;
    let id = window.window_handle().window_id();
    let changed = shown.get(&id) != Some(&mask);
    if let Err(error) = toolcrab_platform::set_blur_mask(window, &mask, changed)
        && changed
    {
        log::warn!("cannot cut the blur: {error:#}");
    }
    shown.insert(id, mask);
}

/// Takes the blur away until the window's first surface is drawn. Call while the window is built.
pub fn start(window: &Window, cx: &mut App) {
    if on() {
        set(BlurMask::Hidden, window, cx);
    }
}

fn note(surface: Surface, window: &Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    let drawn = cx.default_global::<Masks>().drawn.entry(id).or_default();
    drawn.push(surface);
    if drawn.len() > 1 {
        return;
    }
    window.defer(cx, move |window, cx| {
        let drawn = cx.default_global::<Masks>().drawn.remove(&id);
        let mask = mask_of(&drawn.unwrap_or_default(), window.viewport_size());
        set(mask, window, cx);
    });
}

/// An unseen child of a surface with corners of `radius` and a border of `border` that keeps the
/// blur under it; `None` while the blur is not cut.
pub fn follower(radius: Pixels, border: Pixels) -> Option<impl IntoElement> {
    on().then(|| noted(radius, border))
}

fn noted(radius: Pixels, border: Pixels) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| {
            let bounds = bounds.dilate(border);
            note(Surface { bounds, radius }, window, cx);
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px, size};

    fn surface(x: f32, y: f32, width: f32, height: f32, radius: f32) -> Surface {
        Surface {
            bounds: Bounds::new(point(px(x), px(y)), size(px(width), px(height))),
            radius: px(radius),
        }
    }

    #[test]
    fn only_the_switch_in_blur_mode_on_macos_cuts() {
        assert!(cuts(Some("1"), Mode::Blur, true));
        assert!(!cuts(Some("1"), Mode::Blur, false), "another system");
        for mode in [Mode::Solid, Mode::Alpha, Mode::Mica] {
            assert!(!cuts(Some("1"), mode, true), "{mode:?}");
        }
        for word in [None, Some(""), Some("0"), Some("yes")] {
            assert!(!cuts(word, Mode::Blur, true), "{word:?}");
        }
    }

    #[test]
    fn one_surface_over_the_whole_window_stretches_and_anything_else_is_drawn() {
        let window = size(px(300.0), px(100.0));
        assert_eq!(mask_of(&[], window), BlurMask::Hidden);
        for full in [
            surface(0.0, 0.0, 300.0, 100.0, 12.0),
            surface(0.4, 0.0, 299.6, 100.4, 12.0),
        ] {
            assert_eq!(mask_of(&[full], window), BlurMask::Rounded(12.0));
        }
        for part in [
            surface(0.0, 1.0, 300.0, 99.0, 12.0),
            surface(0.0, 0.0, 299.0, 100.0, 12.0),
            surface(0.0, 0.0, 300.0, 100.0, 51.0),
        ] {
            let mask = mask_of(&[part], window);
            assert_eq!(mask, BlurMask::Outlines(vec![part.outline()]), "{part:?}");
        }
        let full = surface(0.0, 0.0, 300.0, 100.0, 12.0);
        let menu = surface(10.0, 10.0, 50.0, 40.0, 12.0);
        assert_eq!(
            mask_of(&[full, menu], window),
            BlurMask::Outlines(vec![full.outline(), menu.outline()])
        );
    }

    /// The point of a cubic curve at its middle.
    fn middle(from: (f64, f64), step: BlurStep) -> (f64, f64) {
        let BlurStep::Curve { to, first, second } = step else {
            panic!("not a curve: {step:?}");
        };
        let mix = |a: f64, b: f64, c: f64, d: f64| (a + 3.0 * b + 3.0 * c + d) / 8.0;
        (
            mix(from.0, first.0, second.0, to.0),
            mix(from.1, first.1, second.1, to.1),
        )
    }

    #[test]
    fn a_surface_corner_is_a_quarter_circle_of_its_radius_or_half_the_short_side() {
        for (radius, real) in [(0.0, 0.0), (10.0, 10.0), (20.0, 20.0), (90.0, 20.0)] {
            let steps = surface(5.0, 7.0, 100.0, 40.0, radius).outline().steps;
            assert_eq!(steps[0], BlurStep::Move((5.0 + real, 7.0)));
            let from = (105.0 - real, 7.0);
            assert_eq!(steps[1], BlurStep::Line(from));
            let (x, y) = middle(from, steps[2]);
            let (cx, cy) = (105.0 - real, 7.0 + real);
            let away = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
            assert!((away - real).abs() < 0.01, "{away} for {radius}");
        }
    }

    #[test]
    fn a_quadratic_curve_keeps_its_middle() {
        let step = quadratic((0.0, 0.0), (10.0, 10.0), (10.0, 0.0));
        let (x, y) = middle((0.0, 0.0), step);
        // (from + 2 × control + to) / 4
        assert!((x - 7.5).abs() < 1e-9 && (y - 2.5).abs() < 1e-9, "{x} {y}");
    }

    #[gpui::test]
    fn a_window_is_cut_to_the_surfaces_of_its_last_frame(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        let mut masks = Vec::new();
        for menu in [false, true, false] {
            cx.draw(
                point(px(0.0), px(0.0)),
                size(px(400.0), px(300.0)),
                |_, _| {
                    let popup = |x: f32, width: f32| {
                        gpui::div()
                            .absolute()
                            .left(px(x))
                            .top(px(20.0))
                            .w(px(width))
                            .h(px(40.0))
                            .flex()
                            .gap(px(5.0))
                            .p(px(7.0))
                            .border_1()
                            .child(noted(px(8.0), px(1.0)))
                    };
                    gpui::div()
                        .size_full()
                        .child(popup(10.0, 100.0))
                        .when(menu, |all| all.child(popup(150.0, 60.0)))
                },
            );
            cx.run_until_parked();
            masks.push(cx.update(|window, cx| {
                let masks = cx.global::<Masks>();
                assert!(masks.drawn.is_empty());
                masks.set[&window.window_handle().window_id()].clone()
            }));
        }
        let row = surface(10.0, 20.0, 100.0, 40.0, 8.0).outline();
        let menu = surface(150.0, 20.0, 60.0, 40.0, 8.0).outline();
        assert_eq!(masks[0], BlurMask::Outlines(vec![row.clone()]));
        assert_eq!(masks[1], BlurMask::Outlines(vec![row, menu]));
        assert_eq!(masks[2], masks[0], "the closed menu's blur is gone");
    }
}
