//! The one geometry model: a window of Toolcrab's own (popover, island, picker) is placed on
//! one display, in that display's own coordinates (`LocalRect`: logical points, origin at the
//! display's top-left corner, y down), and the display says its scale. Only the backend turns
//! that into the OS's global coordinates (`Display::to_global`, `ScreenRect`): Wayland has no
//! global coordinates and Windows scales each monitor on its own, so nothing outside the
//! platform crate adds two displays' coordinates together.

use crate::ScreenRect;

/// A display, as the backend names it; stable while the set of displays does not change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DisplayId(pub u64);

/// A rectangle on one display: logical points from its top-left corner, y down.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// One display.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Display {
    pub id: DisplayId,
    /// Where the backend has it among the others (global points, top-left origin of the
    /// primary display, y down); for the backend's conversions, not for placing windows.
    pub frame: ScreenRect,
    /// The frame without the menu bar and the Dock (or the panels of a desktop).
    pub visible: ScreenRect,
    /// Device pixels per logical point.
    pub scale: f64,
}

impl Display {
    /// `rect` (global) in this display's own coordinates.
    pub fn to_local(&self, rect: ScreenRect) -> LocalRect {
        LocalRect {
            x: rect.x - self.frame.x,
            y: rect.y - self.frame.y,
            width: rect.width,
            height: rect.height,
        }
    }

    /// `rect` (on this display) in global coordinates.
    pub fn to_global(&self, rect: LocalRect) -> ScreenRect {
        ScreenRect {
            x: rect.x + self.frame.x,
            y: rect.y + self.frame.y,
            width: rect.width,
            height: rect.height,
        }
    }

    /// The visible area in this display's own coordinates.
    pub fn visible_local(&self) -> LocalRect {
        self.to_local(self.visible)
    }

    /// The display's own size.
    pub fn size(&self) -> (f64, f64) {
        (self.frame.width, self.frame.height)
    }
}

/// The display that holds the centre of `rect` (a display's left and top edges count as on it,
/// the right and bottom ones as on the next), else the first one (the primary display).
pub fn display_under(rect: ScreenRect, displays: &[Display]) -> Option<&Display> {
    let (x, y) = (rect.x + rect.width / 2.0, rect.y + rect.height / 2.0);
    let on = |r: ScreenRect| x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height;
    displays
        .iter()
        .find(|display| on(display.frame))
        .or(displays.first())
}

/// The height of the strip at the top of a display that an anchor of unknown size covers
/// (a menu bar's usual height).
pub const FALLBACK_ANCHOR_HEIGHT: f64 = 24.0;

/// Where a panel opened from the tray goes when the system gives no position for the click
/// (the tray icon is hidden, or the desktop delivers none): a zero-wide anchor at the top-right
/// corner of `display` (the one under the pointer, else the primary one).
pub fn fallback_anchor(display: &Display) -> ScreenRect {
    display.to_global(LocalRect {
        x: display.frame.width - 1.0,
        y: 0.0,
        width: 0.0,
        height: FALLBACK_ANCHOR_HEIGHT,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(id: u64, x: f64, y: f64, width: f64, height: f64, scale: f64) -> Display {
        let frame = ScreenRect {
            x,
            y,
            width,
            height,
        };
        Display {
            id: DisplayId(id),
            frame,
            visible: ScreenRect {
                y: y + 24.0,
                height: height - 24.0,
                ..frame
            },
            scale,
        }
    }

    #[test]
    fn local_and_global_coordinates_round_trip_on_displays_with_negative_origins() {
        for shown in [
            display(1, 0.0, 0.0, 1512.0, 982.0, 2.0),
            display(2, -1920.0, -200.0, 1920.0, 1080.0, 1.0),
            display(3, 1512.0, 0.0, 2560.0, 1440.0, 1.5),
            display(4, 0.0, -1080.0, 1920.0, 1080.0, 1.0),
        ] {
            let rect = ScreenRect {
                x: shown.frame.x + 10.5,
                y: shown.frame.y + 30.0,
                width: 332.0,
                height: 400.0,
            };
            let local = shown.to_local(rect);
            assert_eq!((local.x, local.y), (10.5, 30.0), "{shown:?}");
            assert_eq!(shown.to_global(local), rect);
            assert_eq!(shown.visible_local().y, 24.0);
        }
    }

    #[test]
    fn the_display_under_a_rect_is_the_one_holding_its_centre_else_the_primary() {
        let desk = [
            display(1, 0.0, 0.0, 1512.0, 982.0, 2.0),
            display(2, -1920.0, 0.0, 1920.0, 1080.0, 1.0),
            display(3, 0.0, -1080.0, 1920.0, 1080.0, 1.0),
        ];
        let at = |x: f64, y: f64| {
            display_under(
                ScreenRect {
                    x,
                    y,
                    width: 0.0,
                    height: 0.0,
                },
                &desk,
            )
            .map(|display| display.id)
        };
        assert_eq!(at(100.0, 10.0), Some(DisplayId(1)));
        assert_eq!(at(-1.0, 10.0), Some(DisplayId(2)), "left of the primary");
        assert_eq!(at(0.0, 10.0), Some(DisplayId(1)), "a left edge is on it");
        assert_eq!(at(100.0, -1.0), Some(DisplayId(3)), "above");
        assert_eq!(
            at(1512.0, 10.0),
            Some(DisplayId(1)),
            "off every display: the primary"
        );
        assert_eq!(display_under(desk[0].frame, &[]), None);
    }

    #[test]
    fn the_fallback_anchor_sits_at_the_top_right_of_its_display() {
        let primary = display(1, 0.0, 0.0, 1512.0, 982.0, 2.0);
        assert_eq!(
            fallback_anchor(&primary),
            ScreenRect {
                x: 1511.0,
                y: 0.0,
                width: 0.0,
                height: FALLBACK_ANCHOR_HEIGHT,
            }
        );
        let left = display(2, -1920.0, -200.0, 1920.0, 1080.0, 1.0);
        let anchor = fallback_anchor(&left);
        assert_eq!((anchor.x, anchor.y), (-1.0, -200.0));
        assert_eq!(
            display_under(anchor, &[primary, left]).map(|display| display.id),
            Some(DisplayId(2)),
            "the anchor stays on its own display"
        );
    }
}
