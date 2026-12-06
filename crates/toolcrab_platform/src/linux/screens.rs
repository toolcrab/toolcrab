//! The X11 screen as `Display`s: RandR monitors and `_NET_WORKAREA` in device pixels, turned
//! into the logical points GPUI uses under X11 (one scale for the whole X screen). Plain Rust, so
//! it builds and is tested on every OS; `x11` reads the facts.

use crate::{Display, DisplayId, LocalRect, ScreenRect, TopOfScreen};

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
/// is `randr`; else `Xft.dpi` / 96 when that is a positive number; else the RandR scale; else 1. The RandR scale is the primary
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
    if let Some(scale) = xft_dpi.map(|dpi| dpi / 96.0).filter(|scale| valid(*scale)) {
        return f64::from(scale);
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

/// The top of the first of `displays` (the primary one, as `displays_from` orders them) for
/// `top_of_screen` on Linux and on Windows: its frame, the height of the panel above its
/// visible area (0 where nothing covers its top), no notch, the middle of its visible area's
/// span (where the desktop centres its clock) and the top belonging to the panel or the
/// windows; `None` without displays.
pub fn top_from(displays: &[Display]) -> Option<TopOfScreen> {
    let primary = displays.first()?;
    let bar = (primary.visible.y - primary.frame.y).clamp(0.0, primary.frame.height);
    Some(TopOfScreen {
        screen: primary.frame,
        menu_bar_height: bar,
        notch: None,
        centre_x: Some(primary.visible.x + primary.visible.width / 2.0),
        over_foreign_content: true,
    })
}

/// `zone` (points from a window's top-left corner) in that window's device pixels at `scale`:
/// edges rounded outwards to whole pixels and clipped to the window, `width` × `height` pixels;
/// `None` when nothing of it is left (no zone, or one outside the window or without area).
pub fn input_rect(
    zone: Option<LocalRect>,
    width: u32,
    height: u32,
    scale: f64,
) -> Option<PixelRect> {
    let zone = zone?;
    let edge = |value: f64, round: fn(f64) -> f64, limit: u32| {
        let pixels = round(value * scale);
        if pixels.is_nan() {
            0.0
        } else {
            pixels.clamp(0.0, f64::from(limit))
        }
    };
    let left = edge(zone.x, f64::floor, width);
    let top = edge(zone.y, f64::floor, height);
    let right = edge(zone.x + zone.width, f64::ceil, width);
    let bottom = edge(zone.y + zone.height, f64::ceil, height);
    (right > left && bottom > top).then_some(PixelRect {
        x: left as i32,
        y: top as i32,
        width: (right - left) as u32,
        height: (bottom - top) as u32,
    })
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
    fn a_bad_xft_dpi_falls_through_to_the_randr_scale() {
        let hidpi = [monitor(1, rect(0, 0, 3840, 2160), (508, 286), true)];
        for dpi in [
            0.0,
            -0.0,
            -96.0,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::MIN_POSITIVE,
        ] {
            assert_eq!(gpui_scale(None, Some(dpi), &hidpi), 2.0, "{dpi:?}");
            assert_eq!(gpui_scale(None, Some(dpi), &[]), 1.0, "{dpi:?}: then one");
        }
        assert_eq!(
            gpui_scale(Some("1.5"), Some(f32::NAN), &hidpi),
            1.5,
            "the environment still wins"
        );
    }

    #[test]
    fn a_usable_xft_dpi_is_taken_as_it_is_like_the_environment_value() {
        let hidpi = [monitor(1, rect(0, 0, 3840, 2160), (508, 286), true)];
        for (dpi, scale) in [(96.0, 1.0), (120.0, 1.25), (192.0, 2.0), (48.0, 0.5)] {
            assert_eq!(gpui_scale(None, Some(dpi), &hidpi), scale, "{dpi}");
        }
        assert_eq!(
            gpui_scale(None, Some(96_000.0), &hidpi),
            1000.0,
            "no upper limit, as for GPUI_X11_SCALE_FACTOR"
        );
        assert_eq!(gpui_scale(Some("1000"), None, &hidpi), 1000.0);
        let tiny = gpui_scale(None, Some(1.0), &hidpi);
        assert!(tiny > 0.0 && tiny < 0.02, "{tiny}");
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

    fn display(frame: ScreenRect, visible: ScreenRect, scale: f64) -> Display {
        Display {
            id: DisplayId(1),
            frame,
            visible,
            scale,
        }
    }

    fn screen_rect(x: f64, y: f64, width: f64, height: f64) -> ScreenRect {
        ScreenRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn the_top_bar_is_the_part_of_the_primary_above_its_work_area() {
        // The measured session: 1280 × 800, `_NET_WORKAREA` 67,32 1213×768 (a 32-pixel top
        // panel and a 67-pixel dock on the left).
        let monitors = [monitor(1, rect(0, 0, 1280, 800), (339, 212), true)];
        let displays = displays_from(&monitors, Some(rect(67, 32, 1213, 768)), 1.0);
        let top = top_from(&displays).unwrap();
        assert_eq!(top.screen, screen_rect(0.0, 0.0, 1280.0, 800.0));
        assert_eq!(top.menu_bar_height, 32.0);
        assert_eq!(top.notch, None, "a desktop panel has no notch");
        assert!(
            top.over_foreign_content,
            "the panel's clock sits under the island"
        );
    }

    #[test]
    fn the_top_bar_of_a_primary_away_from_the_origin_is_its_own() {
        // The primary on the right of another monitor, lower by 100 pixels; the work area
        // covers both, its top (32) on the left monitor only matters there.
        let monitors = [
            monitor(1, rect(0, 0, 1920, 1080), (508, 286), false),
            monitor(2, rect(1920, 100, 1280, 800), (339, 212), true),
        ];
        let workarea = rect(0, 132, 3200, 768);
        let top = top_from(&displays_from(&monitors, Some(workarea), 1.0)).unwrap();
        assert_eq!(top.screen, screen_rect(1920.0, 100.0, 1280.0, 800.0));
        assert_eq!(top.menu_bar_height, 32.0, "measured from its own top");
    }

    #[test]
    fn no_panel_or_a_work_area_off_the_primary_is_no_top_bar() {
        let monitors = [monitor(1, rect(0, 0, 1280, 800), (339, 212), true)];
        let none = top_from(&displays_from(&monitors, None, 1.0)).unwrap();
        assert_eq!(none.menu_bar_height, 0.0, "no work area");
        let elsewhere = top_from(&displays_from(
            &monitors,
            Some(rect(2000, 0, 800, 600)),
            1.0,
        ));
        assert_eq!(
            elsewhere.unwrap().menu_bar_height,
            0.0,
            "misses the monitor"
        );
        let bottom_only = top_from(&displays_from(&monitors, Some(rect(0, 0, 1280, 752)), 1.0));
        assert_eq!(
            bottom_only.unwrap().menu_bar_height,
            0.0,
            "a panel at the bottom"
        );
        assert_eq!(top_from(&[]), None);
    }

    fn centre(monitors: &[Monitor], workarea: Option<PixelRect>, scale: f64) -> Option<f64> {
        top_from(&displays_from(monitors, workarea, scale))?.centre_x
    }

    #[test]
    fn the_centre_is_the_middle_of_the_work_area_span_a_side_dock_moves() {
        let monitors = [monitor(1, rect(0, 0, 1280, 800), (339, 212), true)];
        // The measured session: a 67-pixel dock on the left; GNOME's clock sits 33.5 right.
        let left = centre(&monitors, Some(rect(67, 32, 1213, 768)), 1.0);
        assert_eq!(left, Some(673.5));
        let right = centre(&monitors, Some(rect(0, 32, 1213, 768)), 1.0);
        assert_eq!(right, Some(606.5), "a dock on the right");
        let top_only = centre(&monitors, Some(rect(0, 32, 1280, 768)), 1.0);
        assert_eq!(top_only, Some(640.0), "no side dock: the screen's centre");
        let bottom_dock = centre(&monitors, Some(rect(0, 32, 1280, 700)), 1.0);
        assert_eq!(bottom_dock, Some(640.0), "a bottom dock does not move it");
        assert_eq!(
            centre(&monitors, Some(rect(67, 32, 1213, 768)), 2.0),
            Some(336.75)
        );
    }

    #[test]
    fn a_missing_empty_or_disjoint_work_area_centres_on_the_monitor() {
        let monitors = [monitor(1, rect(0, 0, 1280, 800), (339, 212), true)];
        assert_eq!(centre(&monitors, None, 1.0), Some(640.0), "missing");
        assert_eq!(
            centre(&monitors, Some(rect(67, 32, 0, 768)), 1.0),
            Some(640.0),
            "no width"
        );
        assert_eq!(
            centre(&monitors, Some(rect(2000, 0, 800, 600)), 1.0),
            Some(640.0),
            "off the monitor"
        );
        assert_eq!(
            centre(&monitors, Some(rect(1280, 0, 100, 800)), 1.0),
            Some(640.0),
            "touching its right edge only"
        );
    }

    #[test]
    fn the_centre_of_a_primary_away_from_the_origin_uses_its_own_part_of_the_work_area() {
        // One work area for the whole X screen, the dock on the left monitor only.
        let monitors = [
            monitor(1, rect(0, 0, 1920, 1080), (508, 286), false),
            monitor(2, rect(1920, 100, 1280, 800), (339, 212), true),
        ];
        let workarea = rect(67, 132, 3133, 768);
        assert_eq!(centre(&monitors, Some(workarea), 1.0), Some(2560.0));
        let docked_right = rect(0, 132, 3100, 768);
        assert_eq!(
            centre(&monitors, Some(docked_right), 1.0),
            Some(1920.0 + 1180.0 / 2.0)
        );
        let left_primary = [
            monitor(1, rect(0, 0, 1920, 1080), (508, 286), true),
            monitor(2, rect(1920, 100, 1280, 800), (339, 212), false),
        ];
        assert_eq!(
            centre(&left_primary, Some(workarea), 1.0),
            Some(67.0 + 1853.0 / 2.0)
        );
    }

    #[test]
    fn the_top_bar_is_in_points_at_fractional_and_double_scales() {
        let monitors = [monitor(1, rect(0, 0, 2560, 1600), (339, 212), true)];
        let workarea = Some(rect(0, 32, 2560, 1568));
        let at = |scale: f64| top_from(&displays_from(&monitors, workarea, scale)).unwrap();
        let quarter = at(1.25);
        assert!((quarter.menu_bar_height - 25.6).abs() < 1e-9);
        assert_eq!(
            (quarter.menu_bar_height * 1.25).round(),
            32.0,
            "back to the panel's pixels"
        );
        assert_eq!(quarter.screen.width, 2048.0);
        let double = at(2.0);
        assert_eq!(double.menu_bar_height, 16.0);
        assert_eq!(double.screen, screen_rect(0.0, 0.0, 1280.0, 800.0));
    }

    #[test]
    fn a_work_area_above_the_frame_never_gives_a_negative_or_oversized_bar() {
        let above = display(
            screen_rect(0.0, 100.0, 800.0, 600.0),
            screen_rect(0.0, 50.0, 800.0, 600.0),
            1.0,
        );
        assert_eq!(top_from(&[above]).unwrap().menu_bar_height, 0.0);
        let below = display(
            screen_rect(0.0, 0.0, 800.0, 600.0),
            screen_rect(0.0, 900.0, 800.0, 10.0),
            1.0,
        );
        assert_eq!(top_from(&[below]).unwrap().menu_bar_height, 600.0);
    }

    fn zone(x: f64, y: f64, width: f64, height: f64) -> Option<LocalRect> {
        Some(LocalRect {
            x,
            y,
            width,
            height,
        })
    }

    #[test]
    fn an_input_zone_is_whole_pixels_in_the_window() {
        assert_eq!(
            input_rect(zone(266.0, 0.0, 180.0, 36.0), 712, 624, 1.0),
            Some(rect(266, 0, 180, 36))
        );
        assert_eq!(
            input_rect(zone(266.0, 0.0, 180.0, 36.0), 1424, 1248, 2.0),
            Some(rect(532, 0, 360, 72))
        );
    }

    #[test]
    fn a_fractional_zone_grows_to_the_pixels_it_touches() {
        // 10.3 .. 20.5 points at 1.25: 12.875 .. 25.625 pixels → 12 .. 26.
        assert_eq!(
            input_rect(zone(10.3, 10.3, 10.2, 10.2), 100, 100, 1.25),
            Some(rect(12, 12, 14, 14))
        );
        assert_eq!(
            input_rect(zone(0.4, 0.0, 0.2, 1.0), 100, 100, 1.0),
            Some(rect(0, 0, 1, 1)),
            "a sliver still takes its pixel"
        );
    }

    #[test]
    fn a_zone_past_the_window_edges_is_clipped_to_them() {
        assert_eq!(
            input_rect(zone(-4.0, -4.0, 188.0, 40.0), 712, 624, 1.0),
            Some(rect(0, 0, 184, 36)),
            "the margin above the top edge"
        );
        assert_eq!(
            input_rect(zone(700.0, 600.0, 50.0, 50.0), 712, 624, 1.0),
            Some(rect(700, 600, 12, 24))
        );
        assert_eq!(
            input_rect(zone(-10.0, -10.0, 10_000.0, 10_000.0), 712, 624, 1.0),
            Some(rect(0, 0, 712, 624)),
            "the whole window at most"
        );
    }

    #[test]
    fn no_zone_or_one_without_pixels_in_the_window_takes_nothing() {
        assert_eq!(input_rect(None, 712, 624, 1.0), None);
        assert_eq!(
            input_rect(zone(800.0, 0.0, 50.0, 50.0), 712, 624, 1.0),
            None
        );
        assert_eq!(
            input_rect(zone(-60.0, 0.0, 50.0, 50.0), 712, 624, 1.0),
            None
        );
        assert_eq!(input_rect(zone(10.0, 10.0, 0.0, 30.0), 712, 624, 1.0), None);
        assert_eq!(
            input_rect(zone(10.0, 10.0, -5.0, 30.0), 712, 624, 1.0),
            None
        );
        assert_eq!(
            input_rect(zone(f64::NAN, 0.0, 10.0, 10.0), 712, 624, 1.0),
            None
        );
        assert_eq!(input_rect(zone(0.0, 0.0, 10.0, 10.0), 0, 0, 1.0), None);
    }
}
