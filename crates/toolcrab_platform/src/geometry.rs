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
    display_holding(rect, displays).or(displays.first())
}

/// The display that holds the centre of `rect`, as `display_under` counts edges; `None` when
/// it is off every display.
pub fn display_holding(rect: ScreenRect, displays: &[Display]) -> Option<&Display> {
    let centre = (rect.x + rect.width / 2.0, rect.y + rect.height / 2.0);
    displays
        .iter()
        .find(|display| display.frame.contains(centre))
}

impl ScreenRect {
    /// Whether the point `(x, y)` (same coordinates) is in the rect: its left and top edges
    /// count as in it, its right and bottom edges do not.
    pub fn contains(&self, (x, y): (f64, f64)) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }
}

/// Whether all four values of `rect` are finite.
fn finite(rect: ScreenRect) -> bool {
    [rect.x, rect.y, rect.width, rect.height]
        .iter()
        .all(|value| value.is_finite())
}

/// The tallest caret taken for one: a line of very large text.
pub const MAX_CARET_HEIGHT: f64 = 400.0;

/// Whether `rect`, as an app reports its text caret, can be one: finite, not negative, as tall
/// as a line (above 0, at most `MAX_CARET_HEIGHT`) and not at the origin, where apps that do
/// not know put an empty rect.
pub fn caret_known(rect: ScreenRect) -> bool {
    finite(rect)
        && rect.width >= 0.0
        && rect.height > 0.0
        && rect.height <= MAX_CARET_HEIGHT
        && !(rect.x == 0.0 && rect.y == 0.0)
}

/// Whether `rect`, as an app reports its text selection on screen, can be one: finite, wider
/// and taller than 0 (apps that do not know give an empty rect).
pub(crate) fn solid(rect: ScreenRect) -> bool {
    finite(rect) && rect.width > 0.0 && rect.height > 0.0
}

/// The text caret of the focused app and, when the app tells, the frame of the text element it
/// is in (global points, y down). The field is as the app reports it, unchecked.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Caret {
    pub caret: ScreenRect,
    pub field: Option<ScreenRect>,
}

/// The tallest text element a window placed by the caret keeps clear of as a whole; a taller
/// one is a multi-line editor or a document, where only the caret's line is kept clear, so
/// the window stays by the text.
pub const MAX_FIELD_HEIGHT: f64 = 160.0;

/// The band a window `height` tall placed by `caret` in `visible` keeps clear of, `gap` away:
/// the caret's own rect, or, when the field is usable and the window fits below or above it,
/// a rect with the caret's left edge and width spanning the field and the caret from top to
/// bottom, so the window covers no part of a one-line field. Usable: finite, wider and taller
/// than 0, at most `MAX_FIELD_HEIGHT` tall, overlapping or touching the caret (which also puts
/// it on the caret's display). Feed the result to `caret_side` and `near_caret` in place of
/// the caret. A negative gap counts as zero.
pub fn caret_clearance(caret: Caret, visible: ScreenRect, height: f64, gap: f64) -> ScreenRect {
    let line = caret.caret;
    let Some(field) = caret.field.filter(|field| field_usable(*field, line)) else {
        return line;
    };
    let top = field.y.min(line.y);
    let bottom = (field.y + field.height).max(line.y + line.height);
    let gap = gap.max(0.0);
    let below = visible.y + visible.height - (bottom + gap);
    let above = top - gap - visible.y;
    if below >= height || above >= height {
        ScreenRect {
            y: top,
            height: bottom - top,
            ..line
        }
    } else {
        line
    }
}

fn field_usable(field: ScreenRect, caret: ScreenRect) -> bool {
    solid(field)
        && field.height <= MAX_FIELD_HEIGHT
        && field.x <= caret.x + caret.width
        && caret.x <= field.x + field.width
        && field.y <= caret.y + caret.height
        && caret.y <= field.y + field.height
}

/// The side of the caret's line a window goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaretSide {
    Below,
    Above,
}

/// Where a window `height` tall goes by `caret` in `visible`, `gap` away from the caret's line:
/// below when it fits there, else above when it fits there, else the side with more room.
/// A negative gap counts as zero.
pub fn caret_side(caret: ScreenRect, visible: ScreenRect, height: f64, gap: f64) -> CaretSide {
    let (below, above) = rooms(caret, visible, gap);
    if below >= height || (above < height && below >= above) {
        CaretSide::Below
    } else {
        CaretSide::Above
    }
}

/// Where a window `height` tall goes by `caret` in `visible`, `gap` away from the caret's line:
/// on `prefer` when it fits there, else as `caret_side` (the other side when it fits there, else
/// the side with more room).
pub fn preferred_side(
    caret: ScreenRect,
    visible: ScreenRect,
    height: f64,
    gap: f64,
    prefer: CaretSide,
) -> CaretSide {
    let (below, above) = rooms(caret, visible, gap);
    let room = match prefer {
        CaretSide::Below => below,
        CaretSide::Above => above,
    };
    if room >= height {
        prefer
    } else {
        caret_side(caret, visible, height, gap)
    }
}

/// The heights free below and above `rect` in `visible`, `gap` from it (negative when there is
/// none). A negative gap counts as zero.
fn rooms(rect: ScreenRect, visible: ScreenRect, gap: f64) -> (f64, f64) {
    let gap = gap.max(0.0);
    (
        visible.y + visible.height - (rect.y + rect.height + gap),
        rect.y - gap - visible.y,
    )
}

/// A `(width, height)` rect on `side` of `caret`, `gap` from its line, its left edge at the
/// caret's (global points, y down): below, its top edge stays put whatever its height; above,
/// its bottom edge. Stays inside `visible`: it is pushed back in, and a side that does not fit
/// shrinks to `visible`'s. A negative gap counts as zero.
pub fn near_caret(
    caret: ScreenRect,
    visible: ScreenRect,
    size: (f64, f64),
    gap: f64,
    side: CaretSide,
) -> ScreenRect {
    let (width, height) = fit(size, visible);
    let gap = gap.max(0.0);
    let y = match side {
        CaretSide::Below => caret.y + caret.height + gap,
        CaretSide::Above => caret.y - gap - height,
    };
    pushed_in(caret.x, y, (width, height), visible)
}

/// How far, in points, the edge of a selection a small window stands by may be from the
/// pointer's y (`near_selection`): an app's rect for a selection across several blocks can reach
/// far past the selected text.
pub const SELECTION_REACH: f64 = 160.0;

/// Whether a selection's edge at `edge` is within `SELECTION_REACH` of `pointer_y`.
pub fn within_reach(edge: f64, pointer_y: f64) -> bool {
    (edge - pointer_y).abs() <= SELECTION_REACH
}

/// A `(width, height)` rect for a small window at a text selection (global points, y down),
/// `gap` from what it sits by, inside `visible`, the visible area of the display holding
/// `pointer` (where the selecting button went up), on `side` when it can (`Above` shown; `Below`
/// swaps every "above" and "below"):
/// - above `selection` when its top edge is inside `visible`, within reach of `pointer`'s y
///   (`within_reach`) and the window fits above it, else below it when its bottom edge is within
///   reach and the window fits there;
/// - else (no `selection`, its top edge outside `visible`, no side within reach and with room)
///   above `pointer`, or below it without room above.
///
/// Its point `lead` from its left edge follows `pointer`'s x, kept between `selection`'s left and
/// right edges whatever the selection's width, then the window is pushed into `visible`; a side
/// larger than `visible` shrinks to it. A `selection` that does not overlap `visible`
/// horizontally counts as none. A negative gap counts as zero; a lead outside the window's width
/// counts as its nearer edge, one that is not finite as its centre.
pub fn near_selection(
    selection: Option<ScreenRect>,
    pointer: (f64, f64),
    visible: ScreenRect,
    size: (f64, f64),
    lead: f64,
    gap: f64,
    side: CaretSide,
) -> ScreenRect {
    let (width, height) = fit(size, visible);
    let gap = gap.max(0.0);
    let (selection, in_sight) = sighted(selection, visible);
    let (top, bottom) = (visible.y, visible.y + visible.height);
    let other = match side {
        CaretSide::Below => CaretSide::Above,
        CaretSide::Above => CaretSide::Below,
    };
    let on = |side: CaretSide, (upper, lower): (f64, f64)| match side {
        CaretSide::Above => Some(upper - gap - height).filter(|y| *y >= top),
        CaretSide::Below => Some(lower + gap).filter(|y| y + height <= bottom),
    };
    let near = |side: CaretSide, (upper, lower): (f64, f64)| {
        let edge = match side {
            CaretSide::Above => upper,
            CaretSide::Below => lower,
        };
        on(side, (upper, lower)).filter(|_| within_reach(edge, pointer.1))
    };
    let point = (pointer.1, pointer.1);
    let y = in_sight
        .map(|rect| (rect.y, rect.y + rect.height))
        .and_then(|edges| near(side, edges).or_else(|| near(other, edges)))
        .or_else(|| on(side, point))
        .unwrap_or(match other {
            CaretSide::Above => pointer.1 - gap - height,
            CaretSide::Below => pointer.1 + gap,
        });
    pushed_in(
        led(selection, pointer.0, width, lead),
        y,
        (width, height),
        visible,
    )
}

/// A `(width, height)` rect for a window showing a result about a text selection (global
/// points, y down), `gap` from what it sits by, inside `visible`, the visible area of the
/// display holding `pointer` (where the selecting button went up):
/// - below `selection` when the whole window fits there, else above it when it fits there;
/// - else on the side with more room (below on a tie), as tall as that room, never over
///   `selection`;
/// - only when that room is under `floor` (the least usable height): `floor` tall on that side,
///   pushed into `visible`, over `selection`;
/// - without `selection` (none, one that does not overlap `visible` horizontally, or one whose
///   top edge is outside `visible`) the same around `pointer`.
///
/// Horizontally its centre follows `pointer`'s x, kept between `selection`'s left and right edges
/// (centred on a selection narrower than it), then it is pushed into `visible`. A negative gap or
/// floor counts as zero.
pub fn below_selection(
    selection: Option<ScreenRect>,
    pointer: (f64, f64),
    visible: ScreenRect,
    size: (f64, f64),
    gap: f64,
    floor: f64,
) -> ScreenRect {
    let (width, height) = fit(size, visible);
    let (selection, in_sight) = sighted(selection, visible);
    let anchor = in_sight.unwrap_or(ScreenRect {
        x: pointer.0,
        y: pointer.1,
        width: 0.0,
        height: 0.0,
    });
    let side = caret_side(anchor, visible, height, gap);
    let (below, above) = rooms(anchor, visible, gap);
    let room = match side {
        CaretSide::Below => below,
        CaretSide::Above => above,
    };
    let height = height.min(room.max(floor.max(0.0)));
    let x = across(selection, pointer.0, width);
    near_caret(
        ScreenRect { x, ..anchor },
        visible,
        (width, height),
        gap,
        side,
    )
}

/// `selection` when it overlaps `visible` horizontally, and the same when its top edge is inside
/// `visible` too.
fn sighted(
    selection: Option<ScreenRect>,
    visible: ScreenRect,
) -> (Option<ScreenRect>, Option<ScreenRect>) {
    let selection = selection
        .filter(|rect| rect.x < visible.x + visible.width && rect.x + rect.width > visible.x);
    let in_sight =
        selection.filter(|rect| rect.y >= visible.y && rect.y < visible.y + visible.height);
    (selection, in_sight)
}

/// The left edge of a window `width` wide centred on `pointer_x`, kept between `selection`'s
/// left and right edges (centred on a selection narrower than it).
fn across(selection: Option<ScreenRect>, pointer_x: f64, width: f64) -> f64 {
    let centred = pointer_x - width / 2.0;
    match selection {
        Some(rect) if rect.width >= width => centred.max(rect.x).min(rect.x + rect.width - width),
        Some(rect) => rect.x + (rect.width - width) / 2.0,
        None => centred,
    }
}

/// The left edge of a window `width` wide whose point `lead` from that edge is at `pointer_x`,
/// kept between `selection`'s left and right edges.
fn led(selection: Option<ScreenRect>, pointer_x: f64, width: f64, lead: f64) -> f64 {
    let lead = if lead.is_finite() {
        lead.clamp(0.0, width)
    } else {
        width / 2.0
    };
    let x = match selection {
        Some(rect) => pointer_x.max(rect.x).min(rect.x + rect.width),
        None => pointer_x,
    };
    x - lead
}

/// `size` with each side kept between 0 and `visible`'s; a side that is not finite counts as 0.
fn fit(size: (f64, f64), visible: ScreenRect) -> (f64, f64) {
    let side = |length: f64, room: f64| {
        if length.is_finite() {
            length.clamp(0.0, room.max(0.0))
        } else {
            0.0
        }
    };
    (side(size.0, visible.width), side(size.1, visible.height))
}

/// A rect of `size` at `(x, y)`, moved the least to be inside `visible` (its left and top edges
/// win when it is larger).
pub fn pushed_in(x: f64, y: f64, (width, height): (f64, f64), visible: ScreenRect) -> ScreenRect {
    ScreenRect {
        x: x.min(visible.x + visible.width - width).max(visible.x),
        y: y.min(visible.y + visible.height - height).max(visible.y),
        width,
        height,
    }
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
    let display = displays
        .iter()
        .find(|display| display.frame.contains((x, y)))?;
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
    let (width, height) = fit(size, visible);
    let bottom = visible.y + visible.height - margin.max(0.0);
    pushed_in(
        visible.x + (visible.width - width) / 2.0,
        bottom - height,
        (width, height),
        visible,
    )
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

    /// The visible area of a 1512 × 948 display under a 24 point menu bar.
    const SCREEN: ScreenRect = ScreenRect {
        x: 0.0,
        y: 24.0,
        width: 1512.0,
        height: 900.0,
    };
    const PANEL: (f64, f64) = (400.0, 40.0);

    /// Side and frame of `PANEL` by `caret` on `SCREEN`, 8 points away.
    fn by(caret: ScreenRect) -> (CaretSide, ScreenRect) {
        let side = caret_side(caret, SCREEN, PANEL.1, 8.0);
        (side, near_caret(caret, SCREEN, PANEL, 8.0, side))
    }

    #[test]
    fn the_panel_goes_below_the_caret_line_from_the_carets_left_edge() {
        assert_eq!(
            by(rect(300.0, 400.0, 2.0, 18.0)),
            (CaretSide::Below, rect(300.0, 426.0, 400.0, 40.0))
        );
        let fractional = rect(300.25, 400.5, 1.0, 17.25);
        assert_eq!(by(fractional).1, rect(300.25, 425.75, 400.0, 40.0));
    }

    #[test]
    fn a_caret_at_a_side_edge_keeps_the_panel_on_the_screen() {
        assert_eq!(by(rect(0.0, 400.0, 2.0, 18.0)).1.x, 0.0, "the left edge");
        assert_eq!(by(rect(-30.0, 400.0, 2.0, 18.0)).1.x, 0.0, "left of it");
        assert_eq!(
            by(rect(1112.0, 400.0, 2.0, 18.0)).1.x,
            1112.0,
            "exactly room on the right"
        );
        assert_eq!(
            by(rect(1113.0, 400.0, 2.0, 18.0)).1.x,
            1112.0,
            "one point short: pushed left"
        );
        assert_eq!(
            by(rect(1511.0, 400.0, 1.0, 18.0)).1.x,
            1112.0,
            "the right edge"
        );
    }

    #[test]
    fn a_caret_in_each_corner_puts_the_panel_inside_that_corner() {
        assert_eq!(
            by(rect(1.0, 24.0, 2.0, 18.0)),
            (CaretSide::Below, rect(1.0, 50.0, 400.0, 40.0)),
            "top left"
        );
        assert_eq!(
            by(rect(1510.0, 24.0, 2.0, 18.0)),
            (CaretSide::Below, rect(1112.0, 50.0, 400.0, 40.0)),
            "top right"
        );
        assert_eq!(
            by(rect(1.0, 906.0, 2.0, 18.0)),
            (CaretSide::Above, rect(1.0, 858.0, 400.0, 40.0)),
            "bottom left"
        );
        assert_eq!(
            by(rect(1510.0, 906.0, 2.0, 18.0)),
            (CaretSide::Above, rect(1112.0, 858.0, 400.0, 40.0)),
            "bottom right"
        );
    }

    #[test]
    fn without_room_below_the_panel_goes_above_the_caret() {
        assert_eq!(
            by(rect(300.0, 858.0, 2.0, 18.0)),
            (CaretSide::Below, rect(300.0, 884.0, 400.0, 40.0)),
            "exactly room below"
        );
        assert_eq!(
            by(rect(300.0, 859.0, 2.0, 18.0)),
            (CaretSide::Above, rect(300.0, 811.0, 400.0, 40.0)),
            "one point short"
        );
    }

    #[test]
    fn without_room_on_either_side_the_roomier_one_wins_and_the_panel_stays_inside() {
        let low = rect(0.0, 0.0, 500.0, 100.0);
        let place = |caret: ScreenRect, height: f64| {
            let side = caret_side(caret, low, height, 8.0);
            (side, near_caret(caret, low, (400.0, height), 8.0, side))
        };
        assert_eq!(
            place(rect(10.0, 40.0, 2.0, 18.0), 40.0),
            (CaretSide::Below, rect(10.0, 60.0, 400.0, 40.0)),
            "34 below, 32 above: below, pushed up over the caret"
        );
        assert_eq!(
            place(rect(10.0, 50.0, 2.0, 18.0), 60.0),
            (CaretSide::Above, rect(10.0, 0.0, 400.0, 60.0)),
            "24 below, 42 above: above, pushed down"
        );
        assert_eq!(
            place(rect(10.0, 41.0, 2.0, 18.0), 60.0).0,
            CaretSide::Below,
            "33 each: below"
        );
    }

    #[test]
    fn the_preferred_side_wins_where_it_fits_else_the_other_else_the_roomier() {
        let low = rect(0.0, 0.0, 500.0, 100.0);
        let caret = rect(10.0, 40.0, 2.0, 18.0);
        let side = |height: f64, prefer| preferred_side(caret, low, height, 8.0, prefer);
        assert_eq!(side(30.0, CaretSide::Above), CaretSide::Above, "32 above");
        assert_eq!(side(30.0, CaretSide::Below), CaretSide::Below, "34 below");
        assert_eq!(
            side(33.0, CaretSide::Above),
            CaretSide::Below,
            "no room above"
        );
        assert_eq!(
            side(40.0, CaretSide::Above),
            CaretSide::Below,
            "neither: roomier"
        );
        let high = rect(10.0, 50.0, 2.0, 18.0);
        assert_eq!(
            preferred_side(high, low, 30.0, 8.0, CaretSide::Below),
            CaretSide::Above,
            "24 below, 42 above"
        );
    }

    #[test]
    fn a_panel_larger_than_the_display_fills_it() {
        let small = rect(100.0, 50.0, 200.0, 70.0);
        for side in [CaretSide::Below, CaretSide::Above] {
            assert_eq!(
                near_caret(
                    rect(150.0, 60.0, 2.0, 18.0),
                    small,
                    (400.0, 100.0),
                    8.0,
                    side
                ),
                small,
                "{side:?}"
            );
        }
        assert_eq!(
            near_caret(
                rect(150.0, 60.0, 2.0, 18.0),
                small,
                (400.0, 30.0),
                8.0,
                CaretSide::Below
            ),
            rect(100.0, 86.0, 200.0, 30.0),
            "only the side that does not fit shrinks"
        );
        let empty = rect(10.0, 20.0, 0.0, 0.0);
        assert_eq!(
            near_caret(
                rect(10.0, 20.0, 2.0, 18.0),
                empty,
                PANEL,
                8.0,
                CaretSide::Below
            ),
            rect(10.0, 20.0, 0.0, 0.0)
        );
    }

    #[test]
    fn a_caret_on_a_display_left_of_and_above_the_primary_places_the_panel_there() {
        let desk = [
            display(1, 0.0, 0.0, 1512.0, 982.0, 2.0),
            display(2, -1920.0, -200.0, 1920.0, 1080.0, 1.0),
        ];
        let caret = rect(-1000.0, 100.0, 2.0, 20.0);
        let on = display_holding(caret, &desk).unwrap();
        assert_eq!(on.id, DisplayId(2));
        let side = caret_side(caret, on.visible, PANEL.1, 8.0);
        assert_eq!(
            (side, near_caret(caret, on.visible, PANEL, 8.0, side)),
            (CaretSide::Below, rect(-1000.0, 128.0, 400.0, 40.0))
        );
        let right = rect(-10.0, -150.0, 2.0, 20.0);
        assert_eq!(
            near_caret(right, on.visible, PANEL, 8.0, CaretSide::Above),
            rect(-400.0, -176.0, 400.0, 40.0),
            "pushed left of the primary and below the menu bar"
        );
        assert_eq!(
            display_holding(rect(-2500.0, 100.0, 2.0, 20.0), &desk),
            None,
            "off every display: none, where `display_under` gives the primary"
        );
        assert_eq!(display_holding(caret, &[]), None);
    }

    #[test]
    fn a_zero_size_caret_is_a_point_and_a_negative_gap_counts_as_zero() {
        assert_eq!(
            by(rect(300.0, 400.0, 0.0, 0.0)),
            (CaretSide::Below, rect(300.0, 408.0, 400.0, 40.0))
        );
        let caret = rect(300.0, 400.0, 2.0, 18.0);
        assert_eq!(
            near_caret(caret, SCREEN, PANEL, -5.0, CaretSide::Below),
            near_caret(caret, SCREEN, PANEL, 0.0, CaretSide::Below)
        );
        assert_eq!(caret_side(caret, SCREEN, 40.0, -5.0), CaretSide::Below);
    }

    /// The frame of a `PANEL` by `caret` in `field` on `visible`, 8 points away.
    fn clear_of(caret: ScreenRect, field: Option<ScreenRect>, visible: ScreenRect) -> ScreenRect {
        let clear = caret_clearance(Caret { caret, field }, visible, PANEL.1, 8.0);
        let side = caret_side(clear, visible, PANEL.1, 8.0);
        near_caret(clear, visible, PANEL, 8.0, side)
    }

    #[test]
    fn the_panel_goes_below_a_one_line_field_not_over_it() {
        let caret = rect(300.0, 400.0, 2.0, 18.0);
        let field = rect(280.0, 390.0, 600.0, 36.0);
        assert_eq!(
            clear_of(caret, Some(field), SCREEN),
            rect(300.0, 434.0, 400.0, 40.0),
            "top: the field's bottom 426 + 8; left edge: the caret's"
        );
        assert_eq!(
            clear_of(caret, None, SCREEN),
            rect(300.0, 426.0, 400.0, 40.0),
            "no field: under the caret line, as before"
        );
    }

    #[test]
    fn below_the_field_exactly_fits_and_one_point_short_goes_above_it() {
        // Room below: 924 - (field bottom + 8); the panel is 40 tall.
        let fits = rect(280.0, 840.0, 600.0, 36.0);
        assert_eq!(
            clear_of(rect(300.0, 849.0, 2.0, 18.0), Some(fits), SCREEN),
            rect(300.0, 884.0, 400.0, 40.0)
        );
        let short = rect(280.0, 841.0, 600.0, 36.0);
        assert_eq!(
            clear_of(rect(300.0, 850.0, 2.0, 18.0), Some(short), SCREEN),
            rect(300.0, 793.0, 400.0, 40.0),
            "bottom edge at the field's top 841 - 8"
        );
    }

    #[test]
    fn above_the_field_exactly_fits_and_without_room_either_side_the_caret_line_rule_holds() {
        let low = rect(0.0, 0.0, 1000.0, 200.0);
        let caret = rect(10.0, 100.0, 2.0, 18.0);
        // Field 48..168: 40 above it after the gap, 24 below.
        assert_eq!(
            clear_of(caret, Some(rect(0.0, 48.0, 500.0, 120.0)), low),
            rect(10.0, 0.0, 400.0, 40.0)
        );
        // Field 47..167: 39 above, 25 below: neither fits.
        assert_eq!(
            clear_of(caret, Some(rect(0.0, 47.0, 500.0, 120.0)), low),
            clear_of(caret, None, low),
        );
        assert_eq!(clear_of(caret, None, low), rect(10.0, 126.0, 400.0, 40.0));
    }

    #[test]
    fn a_field_up_to_the_height_limit_is_cleared_and_a_taller_editor_only_at_the_caret_line() {
        let caret = rect(300.0, 400.0, 2.0, 18.0);
        let field = |height| Some(rect(280.0, 300.0, 600.0, height));
        assert_eq!(
            clear_of(caret, field(MAX_FIELD_HEIGHT), SCREEN),
            rect(300.0, 468.0, 400.0, 40.0),
            "exactly the limit: below the whole field"
        );
        assert_eq!(
            clear_of(caret, field(MAX_FIELD_HEIGHT + 0.5), SCREEN),
            rect(300.0, 426.0, 400.0, 40.0),
            "an editor: under the caret line"
        );
    }

    #[test]
    fn a_field_away_from_the_caret_or_absurd_is_ignored() {
        let caret = rect(300.0, 400.0, 2.0, 18.0);
        let line = clear_of(caret, None, SCREEN);
        for field in [
            rect(280.0, 600.0, 600.0, 36.0),
            rect(400.0, 390.0, 600.0, 36.0),
            rect(5000.0, 390.0, 600.0, 36.0),
            rect(280.0, 390.0, 0.0, 36.0),
            rect(280.0, 390.0, 600.0, 0.0),
            rect(280.0, 426.0, 600.0, -36.0),
            rect(280.0, 390.0, -600.0, 36.0),
            rect(f64::NAN, 390.0, 600.0, 36.0),
            rect(280.0, 390.0, f64::INFINITY, 36.0),
        ] {
            assert_eq!(clear_of(caret, Some(field), SCREEN), line, "{field:?}");
        }
    }

    #[test]
    fn a_field_touching_the_caret_counts_and_the_caret_stays_clear_too() {
        let caret = rect(300.0, 400.0, 2.0, 18.0);
        assert_eq!(
            clear_of(caret, Some(rect(280.0, 364.0, 600.0, 36.0)), SCREEN),
            rect(300.0, 426.0, 400.0, 40.0),
            "a field ending where the caret starts: below both"
        );
        assert_eq!(
            clear_of(caret, Some(rect(302.0, 390.0, 600.0, 36.0)), SCREEN),
            rect(300.0, 434.0, 400.0, 40.0),
            "a field starting at the caret's right edge"
        );
    }

    #[test]
    fn a_field_wider_than_the_display_or_a_caret_at_its_right_edge_keeps_the_panel_on_it() {
        let field = rect(-100.0, 390.0, 3000.0, 36.0);
        assert_eq!(
            clear_of(rect(300.0, 400.0, 2.0, 18.0), Some(field), SCREEN),
            rect(300.0, 434.0, 400.0, 40.0)
        );
        assert_eq!(
            clear_of(
                rect(1510.0, 400.0, 2.0, 18.0),
                Some(rect(1000.0, 390.0, 512.0, 36.0)),
                SCREEN
            ),
            rect(1112.0, 434.0, 400.0, 40.0)
        );
    }

    #[test]
    fn a_field_at_the_bottom_of_a_display_left_of_and_above_the_primary_puts_the_panel_above() {
        let visible = rect(-1920.0, -200.0, 1920.0, 1040.0);
        let caret = rect(-1000.0, 800.0, 2.0, 18.0);
        let field = rect(-1200.0, 790.0, 500.0, 36.0);
        assert_eq!(
            clear_of(caret, Some(field), visible),
            rect(-1000.0, 742.0, 400.0, 40.0),
            "6 below the field, so above it: bottom edge at 790 - 8"
        );
    }

    #[test]
    fn a_growing_panel_keeps_the_edge_toward_the_caret_until_the_screen_ends() {
        let caret = rect(300.0, 400.0, 2.0, 18.0);
        let grown = |side| {
            (
                near_caret(caret, SCREEN, PANEL, 8.0, side),
                near_caret(caret, SCREEN, (400.0, 140.0), 8.0, side),
            )
        };
        let (short, tall) = grown(CaretSide::Below);
        assert_eq!(
            (short.y, short.x),
            (tall.y, tall.x),
            "below: the top edge stays"
        );
        let (short, tall) = grown(CaretSide::Above);
        assert_eq!(
            (short.y + short.height, short.x),
            (tall.y + tall.height, tall.x),
            "above: the bottom edge stays"
        );
        let low = rect(300.0, 800.0, 2.0, 18.0);
        assert_eq!(caret_side(low, SCREEN, 40.0, 8.0), CaretSide::Below);
        assert_eq!(
            near_caret(low, SCREEN, (400.0, 140.0), 8.0, CaretSide::Below),
            rect(300.0, 784.0, 400.0, 140.0),
            "grown past the bottom: pushed up"
        );
        let high = rect(300.0, 60.0, 2.0, 18.0);
        assert_eq!(
            near_caret(high, SCREEN, (400.0, 140.0), 8.0, CaretSide::Above).y,
            24.0,
            "grown past the top: pushed down"
        );
    }

    #[test]
    fn only_a_line_tall_rect_away_from_the_origin_is_a_caret() {
        assert!(caret_known(rect(300.0, 400.0, 2.0, 18.0)));
        assert!(caret_known(rect(300.0, 400.0, 0.0, 18.0)), "no width");
        assert!(
            caret_known(rect(-1000.0, -150.0, 1.0, 20.0)),
            "left of and above the primary"
        );
        assert!(caret_known(rect(0.0, 400.0, 1.0, 18.0)), "on the left edge");
        assert!(caret_known(rect(300.0, 400.0, 1.0, MAX_CARET_HEIGHT)));
        assert!(!caret_known(rect(
            300.0,
            400.0,
            1.0,
            MAX_CARET_HEIGHT + 1.0
        )));
        assert!(
            !caret_known(rect(0.0, 0.0, 0.0, 0.0)),
            "the empty rect of an Electron app"
        );
        assert!(!caret_known(rect(0.0, 0.0, 1.0, 18.0)), "at the origin");
        assert!(!caret_known(rect(300.0, 400.0, 2.0, 0.0)), "no height");
        assert!(!caret_known(rect(300.0, 400.0, -2.0, 18.0)));
        assert!(!caret_known(rect(300.0, 400.0, 2.0, -18.0)));
        assert!(!caret_known(rect(f64::NAN, 400.0, 2.0, 18.0)));
        assert!(!caret_known(rect(300.0, f64::INFINITY, 2.0, 18.0)));
    }

    /// A small window and a large one.
    const SMALL: (f64, f64) = (180.0, 36.0);
    const LARGE: (f64, f64) = (260.0, 52.0);

    /// The lead of every test window: its first button's centre.
    const LEAD: f64 = 18.0;

    /// The frame of a window of `size` by `selection` and `pointer` on `SCREEN`, 8 points away.
    fn window(selection: Option<ScreenRect>, pointer: (f64, f64), size: (f64, f64)) -> ScreenRect {
        near_selection(
            selection,
            pointer,
            SCREEN,
            size,
            LEAD,
            8.0,
            CaretSide::Above,
        )
    }

    /// The x of the first button's centre of the window at `frame`.
    fn first_button(frame: ScreenRect) -> f64 {
        frame.x + LEAD
    }

    #[test]
    fn the_window_sits_above_the_selection_with_its_lead_at_the_pointers_x() {
        let lines = Some(rect(300.0, 400.0, 600.0, 40.0));
        assert_eq!(
            window(lines, (500.0, 420.0), SMALL),
            rect(482.0, 356.0, 180.0, 36.0)
        );
        assert_eq!(
            window(lines, (500.0, 420.0), LARGE),
            rect(482.0, 340.0, 260.0, 52.0),
            "a large window keeps its bottom edge the gap above the selection"
        );
        assert_eq!(
            window(lines, (500.0, 300.0), SMALL).y,
            356.0,
            "released above the selection's top (a drag upwards): still above the top"
        );
    }

    #[test]
    fn the_first_buttons_centre_stays_between_the_selections_left_and_right_edges() {
        let lines = Some(rect(300.0, 400.0, 600.0, 40.0));
        for size in [SMALL, LARGE] {
            for (pointer_x, centre) in [(310.0, 310.0), (100.0, 300.0), (890.0, 890.0)] {
                let placed = window(lines, (pointer_x, 420.0), size);
                assert_eq!(first_button(placed), centre, "{size:?} {pointer_x}");
            }
            assert_eq!(
                first_button(window(lines, (1400.0, 420.0), size)),
                900.0,
                "right of the selection: at its right edge, {size:?}"
            );
        }
    }

    #[test]
    fn without_a_selection_rect_the_first_buttons_centre_is_at_the_pointers_x() {
        for size in [SMALL, LARGE] {
            for pointer_x in [300.0, 500.0, 900.0] {
                let placed = window(None, (pointer_x, 300.0), size);
                assert_eq!(first_button(placed), pointer_x, "{size:?}");
            }
        }
    }

    #[test]
    fn in_a_selection_wider_than_the_window_the_first_buttons_centre_is_at_the_pointers_x() {
        let lines = Some(rect(300.0, 400.0, 600.0, 40.0));
        for size in [SMALL, LARGE] {
            for pointer_x in [300.0, 320.0, 600.0, 880.0, 900.0] {
                let placed = window(lines, (pointer_x, 420.0), size);
                assert_eq!(first_button(placed), pointer_x, "{size:?}");
            }
        }
    }

    #[test]
    fn on_a_selection_narrower_than_the_window_the_first_buttons_centre_is_at_the_pointers_x() {
        let word = Some(rect(500.0, 400.0, 100.0, 18.0));
        assert_eq!(
            window(word, (590.0, 410.0), SMALL),
            rect(572.0, 356.0, 180.0, 36.0),
            "not centred on the word"
        );
        for size in [SMALL, LARGE] {
            for pointer_x in [500.0, 505.0, 550.0, 600.0] {
                let placed = window(word, (pointer_x, 410.0), size);
                assert_eq!(first_button(placed), pointer_x, "{size:?}");
            }
        }
    }

    #[test]
    fn left_or_right_of_the_selection_the_first_buttons_centre_is_at_that_edge() {
        let word = Some(rect(500.0, 400.0, 100.0, 18.0));
        for size in [SMALL, LARGE] {
            assert_eq!(first_button(window(word, (420.0, 410.0), size)), 500.0);
            assert_eq!(first_button(window(word, (700.0, 410.0), size)), 600.0);
        }
    }

    #[test]
    fn near_the_displays_right_edge_the_window_is_pushed_in_whole() {
        let right = SCREEN.x + SCREEN.width;
        for size in [SMALL, LARGE] {
            for selection in [None, Some(rect(1300.0, 400.0, 212.0, 18.0))] {
                let placed = window(selection, (1500.0, 410.0), size);
                assert_eq!(placed.x, right - size.0, "{selection:?} {size:?}");
                assert!(
                    first_button(placed) < 1500.0,
                    "the first button left of the pointer"
                );
            }
        }
        assert_eq!(
            first_button(window(None, (right - SMALL.0 + LEAD, 300.0), SMALL)),
            right - SMALL.0 + LEAD,
            "just room: at the pointer"
        );
    }

    #[test]
    fn a_lead_outside_the_windows_width_counts_as_its_nearer_edge() {
        let at = |lead: f64| {
            near_selection(
                None,
                (500.0, 300.0),
                SCREEN,
                SMALL,
                lead,
                8.0,
                CaretSide::Above,
            )
            .x
        };
        assert_eq!(at(-20.0), 500.0);
        assert_eq!(at(400.0), 320.0);
        assert_eq!(at(f64::NAN), 410.0, "not finite: the centre");
    }

    #[test]
    fn without_room_above_the_selection_the_window_goes_below_it() {
        let at = |top: f64, size: (f64, f64)| {
            window(
                Some(rect(300.0, top, 600.0, 40.0)),
                (500.0, top + 20.0),
                size,
            )
            .y
        };
        assert_eq!(at(68.0, SMALL), 24.0, "exactly room above");
        assert_eq!(at(67.0, SMALL), 115.0, "one point short: 67 + 40 + 8");
        assert_eq!(at(84.0, LARGE), 24.0, "exactly room above a large window");
        assert_eq!(at(83.0, LARGE), 131.0);
    }

    #[test]
    fn a_selection_whose_top_is_out_of_sight_puts_the_window_above_the_pointer() {
        let tall = Some(rect(300.0, 10.0, 600.0, 700.0));
        assert_eq!(
            window(tall, (500.0, 300.0), SMALL),
            rect(482.0, 256.0, 180.0, 36.0)
        );
        assert_eq!(window(tall, (500.0, 300.0), LARGE).y, 240.0);
        let below_sight = Some(rect(300.0, 924.0, 600.0, 40.0));
        assert_eq!(
            window(below_sight, (500.0, 900.0), SMALL).y,
            856.0,
            "a top under the visible area is out of sight too"
        );
        let filling = Some(rect(300.0, 30.0, 600.0, 890.0));
        assert_eq!(
            window(filling, (500.0, 500.0), SMALL).y,
            456.0,
            "top in sight but no room on either side: above the pointer"
        );
    }

    #[test]
    fn without_a_selection_rect_the_window_sits_above_the_pointer_or_below_it_at_the_top() {
        assert_eq!(
            window(None, (500.0, 300.0), SMALL),
            rect(482.0, 256.0, 180.0, 36.0)
        );
        assert_eq!(
            window(None, (500.0, 300.0), LARGE),
            rect(482.0, 240.0, 260.0, 52.0)
        );
        assert_eq!(window(None, (500.0, 68.0), SMALL).y, 24.0, "exactly room");
        assert_eq!(window(None, (500.0, 67.0), SMALL).y, 75.0, "below: 67 + 8");
    }

    #[test]
    fn the_window_never_leaves_the_display() {
        for size in [SMALL, LARGE] {
            for (selection, pointer) in [
                (None, (1511.0, 300.0)),
                (None, (0.0, 300.0)),
                (None, (500.0, 923.0)),
                (None, (500.0, 24.0)),
                (Some(rect(1300.0, 400.0, 600.0, 40.0)), (1500.0, 410.0)),
                (Some(rect(-200.0, 400.0, 600.0, 40.0)), (5.0, 410.0)),
                (Some(rect(300.0, 900.0, 600.0, 60.0)), (500.0, 920.0)),
                (Some(rect(300.0, -100.0, 600.0, 2000.0)), (500.0, 920.0)),
            ] {
                let placed = window(selection, pointer, size);
                assert!(
                    placed.x >= SCREEN.x
                        && placed.y >= SCREEN.y
                        && placed.x + placed.width <= SCREEN.x + SCREEN.width
                        && placed.y + placed.height <= SCREEN.y + SCREEN.height,
                    "{selection:?} {pointer:?} {size:?}: {placed:?}"
                );
                assert_eq!((placed.width, placed.height), size);
            }
        }
        let left = rect(-1920.0, -200.0, 1920.0, 1040.0);
        assert_eq!(
            near_selection(
                Some(rect(-300.0, -190.0, 600.0, 40.0)),
                (-5.0, -180.0),
                left,
                SMALL,
                LEAD,
                8.0,
                CaretSide::Above,
            ),
            rect(-180.0, -142.0, 180.0, 36.0),
            "a display left of and above the primary: below the selection, against the display's right edge"
        );
        let small = rect(100.0, 50.0, 150.0, 30.0);
        assert_eq!(
            near_selection(
                None,
                (120.0, 60.0),
                small,
                SMALL,
                LEAD,
                8.0,
                CaretSide::Above
            ),
            small,
            "larger than the display: shrunk to it"
        );
        assert_eq!(
            near_selection(
                None,
                (500.0, 300.0),
                SCREEN,
                SMALL,
                LEAD,
                -5.0,
                CaretSide::Above
            ),
            near_selection(
                None,
                (500.0, 300.0),
                SCREEN,
                SMALL,
                LEAD,
                0.0,
                CaretSide::Above
            ),
            "a negative gap counts as zero"
        );
        assert_eq!(
            near_selection(
                None,
                (500.0, 300.0),
                SCREEN,
                (f64::NAN, 36.0),
                LEAD,
                8.0,
                CaretSide::Above
            ),
            rect(500.0, 256.0, 0.0, 36.0),
            "a side that is not finite counts as 0"
        );
    }

    #[test]
    fn a_selection_beside_the_display_counts_as_none() {
        let visible = rect(0.0, 24.0, 1440.0, 900.0);
        let beside = Some(rect(2000.0, 400.0, 600.0, 40.0));
        assert_eq!(
            near_selection(
                beside,
                (700.0, 420.0),
                visible,
                SMALL,
                LEAD,
                8.0,
                CaretSide::Above
            ),
            near_selection(
                None,
                (700.0, 420.0),
                visible,
                SMALL,
                LEAD,
                8.0,
                CaretSide::Above
            ),
        );
        assert_eq!(
            near_selection(
                beside,
                (700.0, 420.0),
                visible,
                SMALL,
                LEAD,
                8.0,
                CaretSide::Above
            ),
            rect(682.0, 376.0, 180.0, 36.0),
            "the lead at the pointer's x, above the pointer"
        );
    }

    #[test]
    fn preferring_below_mirrors_the_sides_and_keeps_the_x() {
        let below = |selection, pointer: (f64, f64), size| {
            near_selection(
                selection,
                pointer,
                SCREEN,
                size,
                LEAD,
                8.0,
                CaretSide::Below,
            )
        };
        let lines = |top: f64| Some(rect(300.0, top, 600.0, 40.0));
        let beside = Some(rect(2000.0, 400.0, 600.0, 40.0));
        for (selection, pointer, size, want, why) in [
            (
                lines(400.0),
                (500.0, 420.0),
                SMALL,
                rect(482.0, 448.0, 180.0, 36.0),
                "room on both sides: below",
            ),
            (
                lines(400.0),
                (500.0, 420.0),
                LARGE,
                rect(482.0, 448.0, 260.0, 52.0),
                "a large one: below",
            ),
            (
                lines(840.0),
                (500.0, 860.0),
                SMALL,
                rect(482.0, 888.0, 180.0, 36.0),
                "exactly room below",
            ),
            (
                lines(841.0),
                (500.0, 861.0),
                SMALL,
                rect(482.0, 797.0, 180.0, 36.0),
                "one point short: above",
            ),
            (
                lines(824.0),
                (500.0, 844.0),
                LARGE,
                rect(482.0, 872.0, 260.0, 52.0),
                "exactly room below a large one",
            ),
            (
                lines(825.0),
                (500.0, 845.0),
                LARGE,
                rect(482.0, 765.0, 260.0, 52.0),
                "a large one short: above",
            ),
            (
                Some(rect(300.0, 30.0, 600.0, 890.0)),
                (500.0, 500.0),
                SMALL,
                rect(482.0, 508.0, 180.0, 36.0),
                "no room on either side: below the pointer",
            ),
            (
                Some(rect(300.0, 10.0, 600.0, 700.0)),
                (500.0, 300.0),
                SMALL,
                rect(482.0, 308.0, 180.0, 36.0),
                "top out of sight: below the pointer",
            ),
            (
                None,
                (500.0, 300.0),
                SMALL,
                rect(482.0, 308.0, 180.0, 36.0),
                "no selection: below the pointer",
            ),
            (
                None,
                (500.0, 880.0),
                SMALL,
                rect(482.0, 888.0, 180.0, 36.0),
                "exactly room below the pointer",
            ),
            (
                None,
                (500.0, 881.0),
                SMALL,
                rect(482.0, 837.0, 180.0, 36.0),
                "no room below the pointer: above it",
            ),
            (
                beside,
                (700.0, 420.0),
                SMALL,
                rect(682.0, 428.0, 180.0, 36.0),
                "beside the display: as none",
            ),
        ] {
            assert_eq!(below(selection, pointer, size), want, "{why}");
            assert_eq!(
                below(selection, pointer, size).x,
                window(selection, pointer, size).x,
                "the same x on both sides: {why}"
            );
        }
    }

    /// `window` preferring below the selection.
    fn window_below(
        selection: Option<ScreenRect>,
        pointer: (f64, f64),
        size: (f64, f64),
    ) -> ScreenRect {
        near_selection(
            selection,
            pointer,
            SCREEN,
            size,
            LEAD,
            8.0,
            CaretSide::Below,
        )
    }

    #[test]
    fn a_rect_whose_top_is_far_above_the_pointer_and_whose_bottom_is_near_it_puts_the_window_below()
    {
        let messages = Some(rect(300.0, 164.0, 600.0, 596.0));
        assert_eq!(
            window(messages, (500.0, 755.0), SMALL),
            rect(482.0, 768.0, 180.0, 36.0),
            "the top 591 points up is out of reach: below the bottom edge, 5 points from the pointer"
        );
        assert_eq!(window(messages, (500.0, 755.0), LARGE).y, 768.0);
    }

    #[test]
    fn a_rect_with_both_edges_out_of_reach_puts_the_window_by_the_pointer_as_without_a_rect() {
        let tall = Some(rect(300.0, 100.0, 600.0, 700.0));
        for size in [SMALL, LARGE] {
            assert_eq!(
                window(tall, (500.0, 450.0), size).y,
                window(None, (500.0, 450.0), size).y,
                "{size:?}"
            );
            assert_eq!(
                window_below(tall, (500.0, 450.0), size).y,
                window_below(None, (500.0, 450.0), size).y,
                "{size:?}"
            );
        }
        assert_eq!(
            window(tall, (500.0, 450.0), SMALL).y,
            406.0,
            "above the pointer"
        );
        assert_eq!(
            window_below(tall, (500.0, 450.0), SMALL).y,
            458.0,
            "below the pointer"
        );
        assert_eq!(
            first_button(window(tall, (500.0, 450.0), SMALL)),
            500.0,
            "the x as before"
        );
    }

    #[test]
    fn a_rect_whose_top_is_within_reach_keeps_the_window_above_it() {
        let block = Some(rect(300.0, 600.0, 600.0, 300.0));
        assert_eq!(
            window(block, (500.0, 750.0), SMALL),
            rect(482.0, 556.0, 180.0, 36.0)
        );
    }

    #[test]
    fn an_edge_exactly_at_the_reach_counts_and_one_point_over_it_does_not() {
        let reach = SELECTION_REACH;
        let lower = Some(rect(300.0, 400.0, 600.0, 400.0));
        assert_eq!(
            window(lower, (500.0, 400.0 + reach), SMALL).y,
            356.0,
            "the top exactly at the reach: above it"
        );
        assert_eq!(
            window(lower, (500.0, 401.0 + reach), SMALL).y,
            401.0 + reach - 44.0,
            "one point over, the bottom 239 away: above the pointer"
        );
        let upper = Some(rect(300.0, 200.0, 600.0, 400.0));
        assert_eq!(
            window(upper, (500.0, 600.0 - reach), SMALL).y,
            608.0,
            "the bottom exactly at the reach: below it"
        );
        assert_eq!(
            window(upper, (500.0, 599.0 - reach), SMALL).y,
            599.0 - reach - 44.0,
            "one point over, the top 239 away: above the pointer"
        );
        assert_eq!(
            window_below(lower, (500.0, 800.0 - reach), SMALL).y,
            808.0,
            "preferring below, the bottom exactly at the reach: below it"
        );
        assert_eq!(
            window_below(lower, (500.0, 799.0 - reach), SMALL).y,
            799.0 - reach + 8.0,
            "one point over, the top 239 away: below the pointer"
        );
    }

    #[test]
    fn preferring_below_a_far_bottom_puts_the_window_above_a_near_top_or_by_the_pointer() {
        let messages = Some(rect(300.0, 164.0, 600.0, 596.0));
        assert_eq!(
            window_below(messages, (500.0, 170.0), SMALL),
            rect(482.0, 120.0, 180.0, 36.0),
            "the bottom 590 points down is out of reach: above the top, 6 points from the pointer"
        );
        assert_eq!(
            window_below(messages, (500.0, 755.0), SMALL).y,
            768.0,
            "the bottom in reach: below it"
        );
        let upper = Some(rect(300.0, 200.0, 600.0, 400.0));
        assert_eq!(
            window_below(upper, (500.0, 400.0), SMALL).y,
            408.0,
            "both edges 200 away: below the pointer"
        );
    }

    #[test]
    fn near_the_displays_bottom_a_bottom_in_reach_without_room_below_puts_the_window_by_the_pointer()
     {
        let low = Some(rect(300.0, 300.0, 600.0, 600.0));
        assert_eq!(
            window(low, (500.0, 890.0), SMALL).y,
            846.0,
            "the top 590 up, no room under the bottom: above the pointer"
        );
        assert_eq!(
            window_below(low, (500.0, 890.0), SMALL).y,
            846.0,
            "preferring below: no room below the pointer either, so above it"
        );
    }

    #[test]
    fn a_drag_upwards_over_a_tall_selection_puts_the_window_above_it() {
        let tall = Some(rect(300.0, 200.0, 600.0, 500.0));
        assert_eq!(window(tall, (500.0, 205.0), SMALL).y, 156.0);
        assert_eq!(
            window_below(tall, (500.0, 205.0), SMALL).y,
            156.0,
            "preferring below, the bottom 495 down: above the top"
        );
    }

    const RESULT: (f64, f64) = (420.0, 260.0);
    const FLOOR: f64 = 120.0;

    /// The frame of a result window by `selection` and `pointer` on `visible`, 8 points away.
    fn result(
        selection: Option<ScreenRect>,
        pointer: (f64, f64),
        visible: ScreenRect,
    ) -> ScreenRect {
        below_selection(selection, pointer, visible, RESULT, 8.0, FLOOR)
    }

    #[test]
    fn a_result_window_goes_right_below_the_selection_when_it_fits() {
        let lines = Some(rect(300.0, 400.0, 600.0, 40.0));
        assert_eq!(
            result(lines, (500.0, 420.0), SCREEN),
            rect(300.0, 448.0, 420.0, 260.0)
        );
        assert_eq!(
            result(
                Some(rect(300.0, 616.0, 600.0, 40.0)),
                (500.0, 630.0),
                SCREEN
            )
            .y,
            664.0,
            "exactly room below: 616 + 40 + 8"
        );
    }

    #[test]
    fn without_room_below_a_result_window_goes_right_above_the_selection() {
        assert_eq!(
            result(
                Some(rect(300.0, 617.0, 600.0, 40.0)),
                (500.0, 630.0),
                SCREEN
            ),
            rect(300.0, 349.0, 420.0, 260.0),
            "one point short below: its bottom edge 8 above the selection's top"
        );
    }

    #[test]
    fn without_room_on_either_side_a_result_window_shrinks_to_the_larger_one() {
        let above = rect(300.0, 250.0, 600.0, 450.0);
        assert_eq!(
            result(Some(above), (500.0, 400.0), SCREEN),
            rect(300.0, 24.0, 420.0, 218.0),
            "218 above, 216 below: up to the top edge, its bottom 8 above the selection"
        );
        let below = rect(300.0, 240.0, 600.0, 460.0);
        assert_eq!(
            result(Some(below), (500.0, 400.0), SCREEN),
            rect(300.0, 708.0, 420.0, 216.0),
            "208 above, 216 below: from 8 under the selection down to the bottom edge"
        );
        assert_eq!(
            below_selection(Some(above), (500.0, 400.0), SCREEN, RESULT, 8.0, 218.0).height,
            218.0,
            "a room exactly the floor is still that room"
        );
    }

    #[test]
    fn a_larger_side_under_the_floor_keeps_the_floor_and_covers_the_selection() {
        let filling = rect(300.0, 100.0, 600.0, 780.0);
        assert_eq!(
            result(Some(filling), (500.0, 400.0), SCREEN),
            rect(300.0, 24.0, 420.0, 120.0),
            "68 above, 36 below: the floor above, pushed down to the top edge"
        );
        let low = rect(300.0, 60.0, 600.0, 820.0);
        assert_eq!(
            result(Some(low), (500.0, 400.0), SCREEN),
            rect(300.0, 804.0, 420.0, 120.0),
            "28 above, 36 below: the floor below, pushed up to the bottom edge"
        );
        assert_eq!(
            below_selection(Some(filling), (500.0, 400.0), SCREEN, RESULT, 8.0, -5.0).height,
            68.0,
            "a negative floor counts as zero"
        );
    }

    #[test]
    fn without_a_selection_a_result_window_goes_by_the_pointer_by_the_same_rule() {
        assert_eq!(
            result(None, (500.0, 300.0), SCREEN),
            rect(290.0, 308.0, 420.0, 260.0),
            "below the pointer"
        );
        assert_eq!(
            result(None, (500.0, 700.0), SCREEN),
            rect(290.0, 432.0, 420.0, 260.0),
            "above it"
        );
        let short = rect(0.0, 24.0, 1512.0, 500.0);
        assert_eq!(
            result(None, (500.0, 280.0), short),
            rect(290.0, 24.0, 420.0, 248.0),
            "248 above, 236 below: the larger side, shrunk"
        );
        let top_out_of_sight = Some(rect(300.0, 10.0, 600.0, 700.0));
        let beside = Some(rect(2000.0, 400.0, 600.0, 40.0));
        for selection in [top_out_of_sight, beside] {
            assert_eq!(
                result(selection, (500.0, 300.0), SCREEN).y,
                308.0,
                "{selection:?} counts as none"
            );
        }
    }

    #[test]
    fn a_result_window_is_centred_on_the_pointers_x_between_the_selections_edges() {
        let left = rect(-1920.0, -200.0, 1920.0, 1040.0);
        for (selection, pointer, visible, x, why) in [
            (
                Some(rect(300.0, 400.0, 600.0, 40.0)),
                (310.0, 420.0),
                SCREEN,
                300.0,
                "kept to the selection's left edge",
            ),
            (
                Some(rect(300.0, 400.0, 600.0, 40.0)),
                (1400.0, 420.0),
                SCREEN,
                480.0,
                "kept to its right edge",
            ),
            (
                Some(rect(500.0, 400.0, 100.0, 18.0)),
                (590.0, 410.0),
                SCREEN,
                340.0,
                "centred on a narrower selection",
            ),
            (
                Some(rect(-200.0, 400.0, 600.0, 40.0)),
                (5.0, 410.0),
                SCREEN,
                0.0,
                "pushed in from the left",
            ),
            (
                Some(rect(1300.0, 400.0, 600.0, 40.0)),
                (1500.0, 410.0),
                SCREEN,
                1092.0,
                "pushed in from the right",
            ),
            (
                Some(rect(1450.0, 400.0, 60.0, 18.0)),
                (1480.0, 410.0),
                SCREEN,
                1092.0,
                "a narrow one at the right",
            ),
            (None, (5.0, 300.0), SCREEN, 0.0, "no selection"),
            (
                Some(rect(-300.0, -190.0, 600.0, 40.0)),
                (-5.0, -180.0),
                left,
                -420.0,
                "a display left of the primary",
            ),
        ] {
            let placed = result(selection, pointer, visible);
            assert_eq!(placed.x, x, "{why}: {selection:?} {pointer:?}");
            assert_eq!(placed.width, RESULT.0);
        }
        let narrow = rect(100.0, 50.0, 300.0, 400.0);
        assert_eq!(
            result(None, (120.0, 60.0), narrow).width,
            300.0,
            "wider than the visible area: shrunk to it"
        );
    }

    #[test]
    fn a_rect_holds_its_left_and_top_edges_but_not_its_right_and_bottom_ones() {
        let frame = rect(-100.0, 24.0, 200.0, 50.0);
        assert!(frame.contains((0.0, 40.0)));
        assert!(frame.contains((-100.0, 40.0)), "left edge");
        assert!(frame.contains((0.0, 24.0)), "top edge");
        assert!(frame.contains((-100.0, 24.0)), "top-left corner");
        assert!(!frame.contains((100.0, 40.0)), "right edge");
        assert!(!frame.contains((0.0, 74.0)), "bottom edge");
        assert!(
            frame.contains((99.5, 73.5)),
            "just inside the bottom-right corner"
        );
        assert!(!frame.contains((-100.5, 40.0)), "left of it");
        assert!(!frame.contains((0.0, 23.5)), "above it");
        assert!(!frame.contains((f64::NAN, 40.0)));
    }

    #[test]
    fn only_a_finite_rect_with_an_area_is_a_selections() {
        assert!(solid(rect(300.0, 400.0, 600.0, 40.0)));
        assert!(
            solid(rect(-1000.0, -150.0, 1.0, 1.0)),
            "left of and above the primary"
        );
        for empty in [
            rect(0.0, 0.0, 0.0, 0.0),
            rect(300.0, 400.0, 0.0, 18.0),
            rect(300.0, 400.0, 600.0, 0.0),
            rect(300.0, 400.0, -600.0, 18.0),
            rect(f64::NAN, 400.0, 600.0, 18.0),
            rect(300.0, f64::INFINITY, 600.0, 18.0),
        ] {
            assert!(!solid(empty), "{empty:?}");
        }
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
