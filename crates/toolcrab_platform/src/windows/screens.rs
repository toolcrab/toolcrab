//! The monitors as [`Display`]s. Win32 gives device pixels; GPUI places a window opened without a
//! display in points of the primary monitor's scale (and only on that monitor), so the global
//! points here are device pixels divided by the primary monitor's scale, on every monitor.

use crate::{Display, DisplayId, ScreenRect};

/// A rectangle in device pixels as Win32 gives it (`RECT`), y down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// One monitor as Win32 reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Monitor {
    /// The `HMONITOR`, stable while the monitors do not change.
    pub id: u64,
    pub frame: PixelRect,
    /// The frame without the taskbar (and docked app bars).
    pub work: PixelRect,
    /// Effective dots per inch; 96 is 100 %.
    pub dpi: u32,
    pub primary: bool,
}

/// Device pixels per point at `dpi`; 1 for an unknown (0) dpi.
pub fn scale(dpi: u32) -> f64 {
    if dpi == 0 { 1.0 } else { f64::from(dpi) / 96.0 }
}

/// `rect` in global points, with `primary_scale` device pixels per point.
pub fn to_global(rect: PixelRect, primary_scale: f64) -> ScreenRect {
    let point = |pixels: i32| f64::from(pixels) / primary_scale;
    ScreenRect {
        x: point(rect.left),
        y: point(rect.top),
        width: point(rect.right) - point(rect.left),
        height: point(rect.bottom) - point(rect.top),
    }
}

/// The point a notification-icon message packs into its `wParam` (signed x in the low 16 bits,
/// signed y in the next 16), in device pixels.
pub fn point_from_word(word: usize) -> (i32, i32) {
    let x = (word & 0xFFFF) as u16 as i16;
    let y = ((word >> 16) & 0xFFFF) as u16 as i16;
    (i32::from(x), i32::from(y))
}

/// The scale of the primary monitor among `monitors` (else of the first); 1 without monitors.
pub fn primary_scale(monitors: &[Monitor]) -> f64 {
    monitors
        .iter()
        .find(|monitor| monitor.primary)
        .or(monitors.first())
        .map_or(1.0, |monitor| scale(monitor.dpi))
}

/// `monitors` as displays, the primary one first, the others in the given order.
pub fn displays_from(monitors: &[Monitor]) -> Vec<Display> {
    let primary = primary_scale(monitors);
    let mut ordered: Vec<&Monitor> = monitors.iter().collect();
    ordered.sort_by_key(|monitor| !monitor.primary);
    ordered
        .into_iter()
        .map(|monitor| Display {
            id: DisplayId(monitor.id),
            frame: to_global(monitor.frame, primary),
            visible: to_global(monitor.work, primary),
            scale: scale(monitor.dpi),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> PixelRect {
        PixelRect {
            left,
            top,
            right,
            bottom,
        }
    }

    fn monitor(id: u64, frame: PixelRect, work: PixelRect, dpi: u32, primary: bool) -> Monitor {
        Monitor {
            id,
            frame,
            work,
            dpi,
            primary,
        }
    }

    #[test]
    fn the_scale_is_the_dpi_over_96_and_one_without_a_dpi() {
        assert_eq!(scale(96), 1.0);
        assert_eq!(scale(120), 1.25);
        assert_eq!(scale(144), 1.5);
        assert_eq!(scale(192), 2.0);
        assert_eq!(scale(0), 1.0);
    }

    #[test]
    fn pixels_become_points_of_the_primary_scale() {
        let icon = rect(2880, 2040, 2928, 2088);
        assert_eq!(
            to_global(icon, 2.0),
            ScreenRect {
                x: 1440.0,
                y: 1020.0,
                width: 24.0,
                height: 24.0
            }
        );
        assert_eq!(to_global(icon, 1.0).width, 48.0);
        let odd = to_global(rect(1, 1, 4, 4), 1.5);
        assert!((odd.x - 2.0 / 3.0).abs() < 1e-9 && (odd.width - 2.0).abs() < 1e-9);
    }

    #[test]
    fn a_monitor_left_of_or_above_the_primary_has_negative_points() {
        assert_eq!(
            to_global(rect(-1920, -1080, 0, 0), 1.25),
            ScreenRect {
                x: -1536.0,
                y: -864.0,
                width: 1536.0,
                height: 864.0
            }
        );
    }

    #[test]
    fn the_primary_comes_first_and_sets_the_scale_of_every_display() {
        let side = monitor(
            7,
            rect(-1920, 0, 0, 1080),
            rect(-1920, 0, 0, 1040),
            96,
            false,
        );
        let main = monitor(3, rect(0, 0, 3840, 2160), rect(0, 0, 3840, 2064), 192, true);
        let displays = displays_from(&[side, main]);
        assert_eq!(displays.len(), 2);
        assert_eq!(displays[0].id, DisplayId(3));
        assert_eq!(displays[0].frame.width, 1920.0);
        assert_eq!(displays[0].visible.height, 1032.0);
        assert_eq!(displays[0].scale, 2.0);
        assert_eq!(displays[1].id, DisplayId(7));
        assert_eq!(displays[1].frame.x, -960.0, "halved by the primary's scale");
        assert_eq!(displays[1].scale, 1.0, "its own scale is kept");
    }

    #[test]
    fn a_packed_point_keeps_its_sign_on_both_axes() {
        assert_eq!(point_from_word(0), (0, 0));
        assert_eq!(point_from_word(0x0438_0780), (1920, 1080));
        assert_eq!(point_from_word(0xFFFF_FF00), (-256, -1));
        assert_eq!(point_from_word(0x7FFF_8000), (-32768, 32767));
        assert_eq!(
            point_from_word(0xABCD_0000_0001_0002),
            (2, 1),
            "high bits are ignored"
        );
    }

    #[test]
    fn without_a_primary_the_first_sets_the_scale_and_none_gives_nothing() {
        let a = monitor(1, rect(0, 0, 1500, 1000), rect(0, 0, 1500, 960), 144, false);
        assert_eq!(primary_scale(&[a]), 1.5);
        assert_eq!(primary_scale(&[]), 1.0);
        assert!(displays_from(&[]).is_empty());
    }
}
