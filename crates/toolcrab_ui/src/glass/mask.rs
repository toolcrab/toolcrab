//! Keeps the system's material under the shapes our windows draw (macOS only): cuts the blur to
//! them in the clear windows, and lays panes of glass, except for the island, which has the cut
//! blur instead.

use std::collections::HashMap;

use gpui::prelude::*;
use gpui::{App, Bounds, Global, Pixels, Size, Window, WindowId, canvas};
use gpui_component::ActiveTheme;
use toolcrab_platform::{BlurMask, BlurOutline, BlurStep, GlassPane};

use super::{Backdrop, Place};

/// How far a curve's control points go toward the corner it rounds: a circle's quarter, and a
/// quadratic curve whose control point is that corner.
const CIRCLE: f64 = 0.552_284_75;
const QUADRATIC: f64 = 2.0 / 3.0;

fn cuts(kind: Backdrop, place: Place) -> bool {
    matches!(
        (kind, place),
        (Backdrop::Blur, Place::Shaped | Place::Island) | (Backdrop::Glass, Place::Island)
    )
}

/// Whether a window in `place` cuts its blur now.
pub fn on(place: Place, cx: &App) -> bool {
    cuts(super::now(cx).kind, place)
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
    fn pane(&self) -> GlassPane {
        let number = |pixels: Pixels| f64::from(f32::from(pixels));
        GlassPane {
            x: number(self.bounds.left()),
            y: number(self.bounds.top()),
            width: number(self.bounds.size.width),
            height: number(self.bounds.size.height),
            radius: number(self.radius),
        }
    }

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

/// The glass a window has, and the size the window had when it was laid: the panes are placed
/// for that size.
#[derive(Debug, Clone, PartialEq)]
struct Laid {
    panes: Vec<GlassPane>,
    dark: bool,
    window: Size<Pixels>,
}

/// Per window: the surfaces of the frame being drawn, and the mask or the glass it has.
#[derive(Default)]
struct Masks {
    drawn: HashMap<WindowId, Vec<Surface>>,
    set: HashMap<WindowId, BlurMask>,
    glass: HashMap<WindowId, Laid>,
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

/// Returns whether the panes had to be laid: the window did not have them, or had another size.
fn set_glass(panes: Vec<GlassPane>, dark: bool, window: &Window, cx: &mut App) -> bool {
    let shown = &mut cx.default_global::<Masks>().glass;
    let id = window.window_handle().window_id();
    let wanted = Laid {
        panes,
        dark,
        window: window.viewport_size(),
    };
    if shown.get(&id) == Some(&wanted) {
        return false;
    }
    if let Err(error) = toolcrab_platform::set_glass(window, &wanted.panes, dark) {
        log::warn!("cannot lay the glass: {error:#}");
    }
    shown.insert(id, wanted);
    true
}

/// Takes the panes of glass away from under a window that has some.
pub(super) fn clear_glass(window: &Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    if cx.default_global::<Masks>().glass.contains_key(&id) {
        set_glass(Vec::new(), false, window, cx);
        cx.default_global::<Masks>().glass.remove(&id);
    }
}

/// Forgets every window that is not among `open`.
pub(super) fn keep(open: &[WindowId], cx: &mut App) {
    let masks = cx.default_global::<Masks>();
    masks.drawn.retain(|id, _| open.contains(id));
    masks.set.retain(|id, _| open.contains(id));
    masks.glass.retain(|id, _| open.contains(id));
}

/// Takes the blur away until the next surface of the window in `place` is drawn. Call when the
/// window gets its blur.
pub(super) fn start(place: Place, window: &Window, cx: &mut App) {
    if on(place, cx) {
        set(BlurMask::Hidden, window, cx);
    }
}

/// What is kept under a window's surfaces.
#[derive(Debug, Clone, Copy)]
enum Under {
    Blur,
    Glass { dark: bool },
}

fn note(surface: Surface, under: Under, window: &Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    let drawn = cx.default_global::<Masks>().drawn.entry(id).or_default();
    drawn.push(surface);
    if drawn.len() > 1 {
        return;
    }
    window.defer(cx, move |window, cx| {
        let drawn = cx.default_global::<Masks>().drawn.remove(&id);
        let drawn = drawn.unwrap_or_default();
        match under {
            Under::Blur => set(mask_of(&drawn, window.viewport_size()), window, cx),
            Under::Glass { dark } => {
                set_glass(drawn.iter().map(Surface::pane).collect(), dark, window, cx);
            }
        }
    });
}

/// An unseen child of a surface with corners of `radius` and a border of `border` that keeps the
/// cut blur, or the glass, under it; `None` while neither follows surfaces.
pub(super) fn follower(
    place: Place,
    radius: Pixels,
    border: Pixels,
    cx: &App,
) -> Option<impl IntoElement + use<>> {
    let under = if on(place, cx) {
        Under::Blur
    } else if super::now(cx).kind == Backdrop::Glass {
        // The glass follows the app's theme, not the system's appearance.
        let dark = cx.theme().is_dark();
        Under::Glass { dark }
    } else {
        return None;
    };
    Some(noted(radius, border, under))
}

fn noted(radius: Pixels, border: Pixels, under: Under) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| {
            let bounds = bounds.dilate(border);
            note(Surface { bounds, radius }, under, window, cx);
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
    fn a_blur_is_cut_to_shapes_and_glass_leaves_only_the_islands() {
        for place in [Place::Main, Place::Filled, Place::Shaped, Place::Island] {
            let shape = matches!(place, Place::Shaped | Place::Island);
            assert_eq!(cuts(Backdrop::Blur, place), shape, "{place:?}");
            let island = place == Place::Island;
            assert_eq!(cuts(Backdrop::Glass, place), island, "{place:?}");
            for kind in [Backdrop::Solid, Backdrop::Transparent] {
                assert!(!cuts(kind, place), "{kind:?}");
            }
        }
    }

    #[gpui::test]
    fn a_system_without_translucent_windows_cuts_no_blur(cx: &mut gpui::TestAppContext) {
        use super::super::{self as glass, System};
        for translucent in [true, false] {
            cx.update(|cx| {
                cx.set_global(System {
                    translucent,
                    ..System::default()
                });
                glass::set(Backdrop::Blur, 70, cx);
                for place in [Place::Shaped, Place::Island] {
                    assert_eq!(on(place, cx), translucent, "{place:?}");
                }
            });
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
                            .child(noted(px(8.0), px(1.0), Under::Blur))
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

    #[gpui::test]
    fn each_surface_gets_a_pane_of_glass_with_its_border(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        let mut seen = Vec::new();
        for menu in [true, false] {
            cx.draw(
                point(px(0.0), px(0.0)),
                size(px(400.0), px(300.0)),
                |_, _| {
                    let popup = |x: f32| {
                        gpui::div()
                            .absolute()
                            .left(px(x))
                            .top(px(20.0))
                            .w(px(60.0))
                            .h(px(40.0))
                            .border_1()
                            .child(noted(px(8.0), px(1.0), Under::Glass { dark: true }))
                    };
                    gpui::div()
                        .size_full()
                        .child(popup(10.0))
                        .when(menu, |all| all.child(popup(150.0)))
                },
            );
            cx.run_until_parked();
            seen.push(cx.update(|window, cx| {
                let id = window.window_handle().window_id();
                let Laid { panes, dark, .. } = cx.global::<Masks>().glass[&id].clone();
                (panes, dark)
            }));
        }
        let pane = |x| GlassPane {
            x,
            y: 20.0,
            width: 60.0,
            height: 40.0,
            radius: 8.0,
        };
        assert_eq!(seen[0], (vec![pane(10.0), pane(150.0)], true));
        assert_eq!(
            seen[1],
            (vec![pane(10.0)], true),
            "the closed menu's is gone"
        );
    }

    #[gpui::test]
    fn the_same_panes_are_laid_again_only_in_a_window_of_another_size(
        cx: &mut gpui::TestAppContext,
    ) {
        let cx = cx.add_empty_window();
        let row = surface(0.0, 0.0, 300.0, 40.0, 8.0).pane();
        let menu = surface(0.0, 50.0, 300.0, 90.0, 8.0).pane();
        cx.simulate_resize(size(px(300.0), px(140.0)));
        let mut lay = |window: Option<(f32, f32)>, panes: &[GlassPane], dark| {
            if let Some((width, height)) = window {
                cx.simulate_resize(size(px(width), px(height)));
            }
            cx.update(|window, cx| set_glass(panes.to_vec(), dark, window, cx))
        };
        assert!(lay(None, &[row, menu], true), "the first");
        assert!(!lay(None, &[row, menu], true), "nothing changed");
        assert!(lay(None, &[row], true), "drawn before the window shrinks");
        assert!(lay(Some((300.0, 40.0)), &[row], true), "shrunk");
        assert!(!lay(Some((300.0, 40.0)), &[row], true), "the same size");
        assert!(lay(Some((300.0, 41.0)), &[row], true), "a little taller");
        assert!(lay(Some((301.0, 41.0)), &[row], true), "wider");
        assert!(lay(None, &[row], false), "another theme");
        assert!(!lay(None, &[row], false), "nothing changed again");
    }

    #[gpui::test]
    fn a_window_loses_its_glass_and_every_note_of_a_closed_one_goes(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|window, cx| {
            let id = window.window_handle().window_id();
            clear_glass(window, cx);
            let panes = vec![surface(0.0, 0.0, 10.0, 10.0, 2.0).pane()];
            set_glass(panes, true, window, cx);
            set(BlurMask::Hidden, window, cx);
            keep(&[id], cx);
            assert!(cx.global::<Masks>().glass.contains_key(&id));
            assert!(cx.global::<Masks>().set.contains_key(&id));
            clear_glass(window, cx);
            assert!(!cx.global::<Masks>().glass.contains_key(&id));

            set_glass(Vec::new(), true, window, cx);
            cx.global_mut::<Masks>().drawn.insert(id, Vec::new());
            keep(&[], cx);
            let masks = cx.global::<Masks>();
            assert!(masks.glass.is_empty() && masks.set.is_empty() && masks.drawn.is_empty());
        });
    }

    #[gpui::test]
    fn the_glass_goes_with_another_kind_and_stays_with_another_opacity(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::super::{self as glass, System};
        let cx = cx.add_empty_window();
        cx.update(|window, cx| {
            cx.set_global(System {
                translucent: true,
                glass: true,
                ..System::default()
            });
            glass::set(Backdrop::Glass, 70, cx);
            glass::follow(Place::Filled, window, cx);
            let panes = vec![surface(0.0, 0.0, 10.0, 10.0, 2.0).pane()];
            set_glass(panes, true, window, cx);
        });
        let mut has_glass = |kind, opacity| {
            cx.update(|_, cx| glass::set(kind, opacity, cx));
            cx.run_until_parked();
            cx.update(|window, cx| {
                let id = window.window_handle().window_id();
                cx.global::<Masks>().glass.contains_key(&id)
            })
        };
        assert!(has_glass(Backdrop::Glass, 60));
        // The window itself stays clear: only the panes tell the two kinds apart.
        assert!(!has_glass(Backdrop::Transparent, 60));
    }

    #[gpui::test]
    fn a_new_blur_is_hidden_until_it_is_cut_and_surfaces_are_followed_only_for_a_material(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::super::{self as glass, System};
        let cx = cx.add_empty_window();
        cx.update(|window, cx| {
            gpui_component::init(cx);
            cx.set_global(System {
                translucent: true,
                glass: true,
                ..System::default()
            });
            glass::follow(Place::Shaped, window, cx);
        });
        for (kind, filled, shaped, mask) in [
            (Backdrop::Transparent, false, false, None),
            (Backdrop::Glass, true, true, None),
            (Backdrop::Blur, false, true, Some(BlurMask::Hidden)),
        ] {
            cx.update(|_, cx| glass::set(kind, 70, cx));
            cx.run_until_parked();
            cx.update(|window, cx| {
                let follows = |place| follower(place, px(0.0), px(0.0), cx).is_some();
                assert_eq!(follows(Place::Filled), filled, "{kind:?}");
                assert_eq!(follows(Place::Shaped), shaped, "{kind:?}");
                let id = window.window_handle().window_id();
                assert_eq!(cx.global::<Masks>().set.get(&id), mask.as_ref(), "{kind:?}");
            });
        }
    }
}
