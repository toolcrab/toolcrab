//! The X11 screen as `Display`s: RandR monitors and `_NET_WORKAREA` in device pixels, turned
//! into the logical points GPUI uses under X11 (one scale for the whole X screen). Plain Rust, so
//! it builds and is tested on every OS; `x11` reads the facts.

use crate::{Display, DisplayId, ScreenRect};

/// A rectangle on the X screen in device pixels, from its top-left corner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// An active RandR monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Monitor {
    /// The monitor's name atom, stable while the monitors do not change.
    pub id: u32,
    pub rect: PixelRect,
    /// Physical size; 0 when unknown.
    pub width_mm: u32,
    pub height_mm: u32,
    pub primary: bool,
}

/// The whole X screen (the root window's size in pixels and millimetres) as one primary monitor
/// with id 0, for a server that lists no RandR monitors.
pub fn root_monitor(width: u16, height: u16, width_mm: u16, height_mm: u16) -> Monitor {
    Monitor {
        id: 0,
        rect: PixelRect {
            x: 0,
            y: 0,
            width: u32::from(width),
            height: u32::from(height),
        },
        width_mm: u32::from(width_mm),
        height_mm: u32::from(height_mm),
        primary: true,
    }
}

/// The device pixels per logical point GPUI uses for every window on the X screen, in its
/// order: `GPUI_X11_SCALE_FACTOR` (`env`) when it is a positive number, the RandR scale when it
/// is `randr`; else `Xft.dpi` / 96; else the RandR scale; else 1. The RandR scale is the primary
/// monitor's DPI factor, else the first monitor's with a physical size.
pub fn gpui_scale(env: Option<&str>, xft_dpi: Option<f32>, monitors: &[Monitor]) -> f64 {
    let env = env.map(str::trim).filter(|value| !value.is_empty());
    if let Some(value) = env {
        if value.eq_ignore_ascii_case("randr") {
            return randr_scale(monitors).unwrap_or(1.0);
        }
        if let Ok(scale) = value.parse::<f32>()
            && valid(scale)
        {
            return f64::from(scale);
        }
    }
    if let Some(dpi) = xft_dpi {
        return f64::from(dpi / 96.0);
    }
    randr_scale(monitors).unwrap_or(1.0)
}

fn valid(scale: f32) -> bool {
    scale.is_sign_positive() && scale.is_normal()
}

fn randr_scale(monitors: &[Monitor]) -> Option<f64> {
    let sized = |monitor: &&Monitor| monitor.width_mm > 0 && monitor.height_mm > 0;
    let primary = monitors
        .iter()
        .filter(sized)
        .find(|monitor| monitor.primary);
    primary
        .or_else(|| monitors.iter().find(sized))
        .map(dpi_factor)
}

/// GPUI's DPI factor: pixels per inch over 96, in steps of 1/12, from 1 to 20 (above: 1).
fn dpi_factor(monitor: &Monitor) -> f64 {
    let pixels = f64::from(monitor.rect.width) * f64::from(monitor.rect.height);
    let millimetres = f64::from(monitor.width_mm) * f64::from(monitor.height_mm);
    let per_mm = (pixels / millimetres).sqrt();
    let factor = ((per_mm * (12.0 * 25.4 / 96.0)).round() / 12.0).max(1.0);
    if factor <= 20.0 { factor } else { 1.0 }
}

/// The displays for `monitors` at `scale`, the primary one first (else in RandR's order). A
/// display's visible area is its part of `workarea` (the desktop's area without panels, one
/// rectangle for the whole screen), or the whole display where they do not overlap.
pub fn displays_from(
    monitors: &[Monitor],
    workarea: Option<PixelRect>,
    scale: f64,
) -> Vec<Display> {
    let mut ordered: Vec<&Monitor> = monitors.iter().collect();
    ordered.sort_by_key(|monitor| !monitor.primary);
    ordered
        .into_iter()
        .map(|monitor| {
            let visible = workarea
                .and_then(|area| intersection(monitor.rect, area))
                .unwrap_or(monitor.rect);
            Display {
                id: DisplayId(u64::from(monitor.id)),
                frame: points(monitor.rect, scale),
                visible: points(visible, scale),
                scale,
            }
        })
        .collect()
}

fn intersection(a: PixelRect, b: PixelRect) -> Option<PixelRect> {
    let right = |r: PixelRect| i64::from(r.x) + i64::from(r.width);
    let bottom = |r: PixelRect| i64::from(r.y) + i64::from(r.height);
    let (x, y) = (a.x.max(b.x), a.y.max(b.y));
    let (width, height) = (
        right(a).min(right(b)) - i64::from(x),
        bottom(a).min(bottom(b)) - i64::from(y),
    );
    (width > 0 && height > 0).then_some(PixelRect {
        x,
        y,
        width: width as u32,
        height: height as u32,
    })
}

fn points(rect: PixelRect, scale: f64) -> ScreenRect {
    ScreenRect {
        x: f64::from(rect.x) / scale,
        y: f64::from(rect.y) / scale,
        width: f64::from(rect.width) / scale,
        height: f64::from(rect.height) / scale,
    }
}

/// `frame` (logical points) in device pixels at `scale`, rounded to whole pixels.
pub fn pixels(frame: ScreenRect, scale: f64) -> PixelRect {
    PixelRect {
        x: (frame.x * scale).round() as i32,
        y: (frame.y * scale).round() as i32,
        width: (frame.width * scale).round().max(1.0) as u32,
        height: (frame.height * scale).round().max(1.0) as u32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, width: u32, height: u32) -> PixelRect {
        PixelRect {
            x,
            y,
            width,
            height,
        }
    }

    fn monitor(id: u32, rect: PixelRect, mm: (u32, u32), primary: bool) -> Monitor {
        Monitor {
            id,
            rect,
            width_mm: mm.0,
            height_mm: mm.1,
            primary,
        }
    }

    /// 1920 × 1080 at 96 dpi: 508 × 285.75 mm.
    fn plain(id: u32, x: i32, primary: bool) -> Monitor {
        monitor(id, rect(x, 0, 1920, 1080), (508, 286), primary)
    }

    #[test]
    fn the_environment_wins_then_xft_dpi_then_randr_then_one() {
        let hidpi = [monitor(1, rect(0, 0, 3840, 2160), (508, 286), true)];
        assert_eq!(gpui_scale(Some("1.5"), Some(192.0), &hidpi), 1.5);
        assert_eq!(gpui_scale(Some(" 2 "), None, &[]), 2.0);
        assert_eq!(gpui_scale(Some("randr"), Some(144.0), &hidpi), 2.0);
        assert_eq!(
            gpui_scale(Some("RandR"), None, &[]),
            1.0,
            "nothing to measure"
        );
        assert_eq!(gpui_scale(None, Some(144.0), &hidpi), 1.5);
        assert_eq!(gpui_scale(None, Some(96.0), &hidpi), 1.0);
        assert_eq!(gpui_scale(None, None, &hidpi), 2.0);
        assert_eq!(gpui_scale(None, None, &[]), 1.0);
    }

    #[test]
    fn an_empty_or_bad_environment_value_is_not_set() {
        for value in ["", "  ", "0", "-1", "abc", "NaN", "inf"] {
            assert_eq!(gpui_scale(Some(value), Some(120.0), &[]), 1.25, "{value:?}");
        }
    }

    #[test]
    fn the_randr_scale_prefers_the_primary_and_skips_monitors_without_a_size() {
        let unsized_primary = monitor(1, rect(0, 0, 3840, 2160), (0, 0), true);
        let hidpi = monitor(2, rect(0, 0, 3840, 2160), (508, 286), false);
        let plain_primary = plain(3, 3840, true);
        assert_eq!(gpui_scale(None, None, &[hidpi, plain_primary]), 1.0);
        assert_eq!(gpui_scale(None, None, &[unsized_primary, hidpi]), 2.0);
        assert_eq!(gpui_scale(None, None, &[unsized_primary]), 1.0);
        let half_sized = monitor(4, rect(0, 0, 3840, 2160), (508, 0), false);
        assert_eq!(gpui_scale(None, None, &[half_sized]), 1.0);
    }

    #[test]
    fn the_dpi_factor_steps_by_twelfths_and_stays_between_one_and_twenty() {
        let at =
            |width: u32, mm: u32| dpi_factor(&monitor(1, rect(0, 0, width, width), (mm, mm), true));
        assert_eq!(at(1200, 254), 1.25, "120 dpi");
        assert_eq!(at(1300, 254), 16.0 / 12.0, "130 dpi: the nearest twelfth");
        assert_eq!(at(960, 254), 1.0, "96 dpi");
        assert_eq!(at(1440, 254), 1.5, "144 dpi");
        assert_eq!(at(500, 254), 1.0, "low dpi is never below one");
        assert_eq!(at(19200, 254), 20.0, "1920 dpi: the largest");
        assert_eq!(at(20000, 254), 1.0, "above twenty: one");
    }

    #[test]
    fn one_monitor_under_a_top_bar() {
        let displays = displays_from(&[plain(7, 0, true)], Some(rect(0, 32, 1920, 1048)), 1.0);
        assert_eq!(displays.len(), 1);
        let display = displays[0];
        assert_eq!(display.id, DisplayId(7));
        assert_eq!(
            display.frame,
            ScreenRect {
                x: 0.0,
                y: 0.0,
                width: 1920.0,
                height: 1080.0
            }
        );
        assert_eq!(
            display.visible,
            ScreenRect {
                x: 0.0,
                y: 32.0,
                width: 1920.0,
                height: 1048.0
            }
        );
        assert_eq!(display.scale, 1.0);
    }

    #[test]
    fn points_are_pixels_over_the_scale() {
        let hidpi = monitor(1, rect(0, 0, 2560, 1600), (0, 0), true);
        let displays = displays_from(&[hidpi], Some(rect(0, 64, 2560, 1536)), 2.0);
        assert_eq!(
            displays[0].frame,
            ScreenRect {
                x: 0.0,
                y: 0.0,
                width: 1280.0,
                height: 800.0
            }
        );
        assert_eq!(
            displays[0].visible,
            ScreenRect {
                x: 0.0,
                y: 32.0,
                width: 1280.0,
                height: 768.0
            }
        );
        assert_eq!(displays[0].scale, 2.0);
    }

    #[test]
    fn the_primary_comes_first_and_each_display_gets_its_part_of_the_work_area() {
        let left = plain(1, -1920, false);
        let primary = plain(2, 0, true);
        let right = monitor(3, rect(1920, 200, 1280, 800), (0, 0), false);
        let area = rect(-1920, 32, 5120, 1048);
        let displays = displays_from(&[left, primary, right], Some(area), 1.0);
        let ids: Vec<u64> = displays.iter().map(|display| display.id.0).collect();
        assert_eq!(
            ids,
            [2, 1, 3],
            "the primary first, the others in their order"
        );
        assert_eq!(
            displays[1].visible,
            ScreenRect {
                x: -1920.0,
                y: 32.0,
                width: 1920.0,
                height: 1048.0
            }
        );
        assert_eq!(
            displays[2].visible,
            ScreenRect {
                x: 1920.0,
                y: 200.0,
                width: 1280.0,
                height: 800.0
            },
            "a monitor inside the work area keeps all of it"
        );
    }

    #[test]
    fn no_or_a_disjoint_work_area_leaves_the_whole_display_visible() {
        let whole = ScreenRect {
            x: 0.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
        };
        assert_eq!(
            displays_from(&[plain(1, 0, true)], None, 1.0)[0].visible,
            whole
        );
        let elsewhere = Some(rect(5000, 0, 100, 100));
        assert_eq!(
            displays_from(&[plain(1, 0, true)], elsewhere, 1.0)[0].visible,
            whole
        );
        let touching = Some(rect(1920, 0, 100, 1080));
        assert_eq!(
            displays_from(&[plain(1, 0, true)], touching, 1.0)[0].visible,
            whole,
            "edge only"
        );
    }

    #[test]
    fn a_root_only_screen_is_one_primary_display_with_the_work_area() {
        let root = root_monitor(2560, 1440, 677, 381);
        assert!(root.primary);
        let displays = displays_from(&[root], Some(rect(0, 27, 2560, 1413)), 1.0);
        assert_eq!(displays.len(), 1);
        assert_eq!(displays[0].id, DisplayId(0));
        assert_eq!(
            displays[0].frame,
            ScreenRect {
                x: 0.0,
                y: 0.0,
                width: 2560.0,
                height: 1440.0
            }
        );
        assert_eq!(
            displays[0].visible,
            ScreenRect {
                x: 0.0,
                y: 27.0,
                width: 2560.0,
                height: 1413.0
            }
        );
        assert_eq!(gpui_scale(None, None, &[root]), 1.0, "96 dpi");
        let no_size = root_monitor(3840, 2160, 0, 0);
        assert_eq!(gpui_scale(None, None, &[no_size]), 1.0, "no size: one");
        assert_eq!(
            gpui_scale(None, None, &[root_monitor(3840, 2160, 508, 286)]),
            2.0
        );
    }

    #[test]
    fn no_monitors_no_displays() {
        assert!(displays_from(&[], Some(rect(0, 0, 10, 10)), 1.0).is_empty());
    }

    #[test]
    fn a_frame_in_points_becomes_whole_pixels() {
        let frame = ScreenRect {
            x: 1000.25,
            y: 32.0,
            width: 360.0,
            height: 500.4,
        };
        assert_eq!(pixels(frame, 1.0), rect(1000, 32, 360, 500));
        assert_eq!(pixels(frame, 2.0), rect(2001, 64, 720, 1001));
        assert_eq!(pixels(frame, 1.25), rect(1250, 40, 450, 626));
        let tiny = ScreenRect {
            x: -10.0,
            y: 0.0,
            width: 0.0,
            height: 0.2,
        };
        assert_eq!(pixels(tiny, 1.0), rect(-10, 0, 1, 1), "never empty");
    }
}
