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

/// A stand-in for the tray icon's frame from the point `(x, y)` (global points) where a tray
/// host says the icon was clicked: a square as tall as the panel along the top of the display
/// holding the point, centred on it, so a popover goes right under the panel. `None` when the
/// point says nothing usable: the origin (what hosts that do not know send), a point off every
/// display (such as one in device pixels on a scaled display), or one not in a top panel.
pub fn click_anchor(x: f64, y: f64, displays: &[Display]) -> Option<ScreenRect> {
    if x == 0.0 && y == 0.0 {
        return None;
    }
    let on = |r: ScreenRect| x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height;
    let display = displays.iter().find(|display| on(display.frame))?;
    if y >= display.visible.y {
        return None;
    }
    let panel = display.visible.y - display.frame.y;
    Some(ScreenRect {
        x: x - panel / 2.0,
        y: display.frame.y,
        width: panel,
        height: panel,
    })
}

/// A `(width, height)` rect centred horizontally in `visible` with its bottom edge `margin`
/// above `visible`'s bottom edge (global points, y down, so the bottom edge is the larger y).
/// Stays inside `visible`: the margin gives way first, then the size shrinks to `visible`'s.
/// A negative margin counts as zero.
pub fn bottom_centre(visible: ScreenRect, size: (f64, f64), margin: f64) -> ScreenRect {
    let width = size.0.clamp(0.0, visible.width.max(0.0));
    let height = size.1.clamp(0.0, visible.height.max(0.0));
    let bottom = visible.y + visible.height - margin.max(0.0);
    ScreenRect {
        x: visible.x + (visible.width - width) / 2.0,
        y: (bottom - height).max(visible.y),
        width,
        height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> ScreenRect {
        ScreenRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn bottom_centre_sits_centred_a_margin_above_the_bottom_edge() {
        let visible = rect(0.0, 24.0, 1512.0, 900.0);
        assert_eq!(
            bottom_centre(visible, (300.0, 60.0), 16.0),
            rect(606.0, 848.0, 300.0, 60.0)
        );
        assert_eq!(
            bottom_centre(visible, (300.0, 60.0), 0.0),
            rect(606.0, 864.0, 300.0, 60.0),
            "zero margin: on the bottom edge"
        );
        assert_eq!(
            bottom_centre(visible, (300.0, 60.0), -10.0),
            bottom_centre(visible, (300.0, 60.0), 0.0),
            "a negative margin counts as zero"
        );
    }

    #[test]
    fn bottom_centre_follows_a_display_left_of_and_above_the_primary() {
        let visible = rect(-1920.0, -200.0, 1920.0, 1040.0);
        assert_eq!(
            bottom_centre(visible, (320.0, 64.0), 20.0),
            rect(-1120.0, 756.0, 320.0, 64.0)
        );
    }

    #[test]
    fn bottom_centre_keeps_fractional_sizes() {
        let placed = bottom_centre(rect(0.0, 0.0, 1000.0, 800.0), (300.5, 60.25), 12.5);
        assert_eq!(placed, rect(349.75, 727.25, 300.5, 60.25));
    }

    #[test]
    fn bottom_centre_stays_inside_a_visible_area_too_small_for_it() {
        let visible = rect(100.0, 50.0, 200.0, 70.0);
        assert_eq!(
            bottom_centre(visible, (150.0, 60.0), 16.0),
            rect(125.0, 50.0, 150.0, 60.0),
            "the margin gives way first"
        );
        assert_eq!(
            bottom_centre(visible, (150.0, 60.0), 10.0),
            rect(125.0, 50.0, 150.0, 60.0),
            "exactly enough room"
        );
        assert_eq!(
            bottom_centre(visible, (300.0, 100.0), 16.0),
            visible,
            "then the size"
        );
        assert_eq!(
            bottom_centre(visible, (300.0, 40.0), 16.0),
            rect(100.0, 64.0, 200.0, 40.0),
            "only the side that does not fit shrinks"
        );
        let empty = rect(10.0, 20.0, 0.0, 0.0);
        assert_eq!(
            bottom_centre(empty, (300.0, 60.0), 16.0),
            rect(10.0, 20.0, 0.0, 0.0)
        );
    }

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
    fn a_click_in_a_top_panel_anchors_a_panel_tall_square_on_it() {
        let desk = [
            display(1, 0.0, 0.0, 1280.0, 800.0, 1.0),
            display(2, 1280.0, -200.0, 1920.0, 1080.0, 1.0),
        ];
        let square = |x: f64, top: f64| ScreenRect {
            x: x - 12.0,
            y: top,
            width: 24.0,
            height: 24.0,
        };
        assert_eq!(click_anchor(1200.0, 12.0, &desk), Some(square(1200.0, 0.0)));
        assert_eq!(
            click_anchor(1279.0, 23.0, &desk),
            Some(square(1279.0, 0.0)),
            "the last point of the panel"
        );
        assert_eq!(
            click_anchor(1280.0, -190.0, &desk),
            Some(square(1280.0, -200.0)),
            "a left edge belongs to the display right of it"
        );
        assert_eq!(
            click_anchor(0.0, 5.0, &desk),
            Some(square(0.0, 0.0)),
            "only the origin itself means no point"
        );
    }

    #[test]
    fn a_point_that_tells_nothing_is_no_anchor() {
        let desk = [display(1, 0.0, 0.0, 1280.0, 800.0, 1.0)];
        assert_eq!(click_anchor(0.0, 0.0, &desk), None, "the origin");
        assert_eq!(
            click_anchor(1280.0, 12.0, &desk),
            None,
            "right of every display"
        );
        assert_eq!(
            click_anchor(2400.0, 24.0, &desk),
            None,
            "device pixels at scale 2"
        );
        assert_eq!(click_anchor(-1.0, 12.0, &desk), None);
        assert_eq!(
            click_anchor(600.0, 24.0, &desk),
            None,
            "the panel's lower edge"
        );
        assert_eq!(click_anchor(600.0, 790.0, &desk), None, "a bottom panel");
        assert_eq!(click_anchor(600.0, 12.0, &[]), None, "no displays");
        let bare = Display {
            visible: desk[0].frame,
            ..desk[0]
        };
        assert_eq!(
            click_anchor(600.0, 0.0, &[bare]),
            None,
            "a display without a panel"
        );
    }
}
