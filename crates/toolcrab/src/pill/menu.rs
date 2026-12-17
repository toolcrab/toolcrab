//! A menu the pill opens from one of its buttons, drawn in the pill's own window beside its
//! row: which one is open, and where the row and the menu go on the screen. Pure.

use toolcrab_platform::{CaretSide, ScreenRect};

/// Between the row and its menu, in points.
pub const GAP: f64 = 4.0;

/// A menu of the pill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuKind {
    /// The quick actions, from the ⚡ button.
    Quick,
}

/// Where a shown pill's parts go (global points).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    /// The row of buttons.
    pub row: ScreenRect,
    /// The open menu, if any.
    pub menu: Option<ScreenRect>,
    /// The window: the smallest rect holding the row and the menu.
    pub frame: ScreenRect,
}

impl Placed {
    /// The row alone.
    pub fn row(row: ScreenRect) -> Self {
        Self {
            row,
            menu: None,
            frame: row,
        }
    }

    /// The row at `row` with a menu of `size` opened from the button at `span` (its left edge
    /// from the row's left edge, and its width): `GAP` from the row on `prefer` where it fits,
    /// else on the other side where it fits, else on the side with more room; its left edge at
    /// the button's, moved left to end at the row's right edge, never left of the row's left
    /// edge; then pushed into `visible` alone. The row is kept as it is.
    pub fn with_menu(
        row: ScreenRect,
        span: (f64, f64),
        size: (f64, f64),
        visible: ScreenRect,
        prefer: CaretSide,
    ) -> Self {
        let x = (row.x + span.0).min(row.x + row.width - size.0).max(row.x);
        let band = ScreenRect {
            x,
            width: 0.0,
            ..row
        };
        let side = toolcrab_platform::preferred_side(band, visible, size.1, GAP, prefer);
        let menu = toolcrab_platform::near_caret(band, visible, size, GAP, side);
        Self {
            row,
            menu: Some(menu),
            frame: union(row, menu),
        }
    }
}

/// The smallest rect holding `a` and `b`.
fn union(a: ScreenRect, b: ScreenRect) -> ScreenRect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    ScreenRect {
        x,
        y,
        width: (a.x + a.width).max(b.x + b.width) - x,
        height: (a.y + a.height).max(b.y + b.height) - y,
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

    const VISIBLE: ScreenRect = ScreenRect {
        x: 0.0,
        y: 25.0,
        width: 1000.0,
        height: 700.0,
    };
    /// A row 300 wide, its ⚡ button 200 from its left edge.
    const ROW: ScreenRect = ScreenRect {
        x: 400.0,
        y: 300.0,
        width: 300.0,
        height: 36.0,
    };
    const SPAN: (f64, f64) = (200.0, 28.0);
    const SIZE: (f64, f64) = (90.0, 100.0);

    fn holds(outer: ScreenRect, inner: ScreenRect) -> bool {
        outer.x <= inner.x
            && outer.y <= inner.y
            && inner.x + inner.width <= outer.x + outer.width
            && inner.y + inner.height <= outer.y + outer.height
    }

    fn placed(row: ScreenRect, span: (f64, f64), size: (f64, f64), prefer: CaretSide) -> Placed {
        let placed = Placed::with_menu(row, span, size, VISIBLE, prefer);
        assert_eq!(placed.row, row, "the row is kept");
        let menu = placed.menu.expect("a menu");
        assert!(holds(placed.frame, row) && holds(placed.frame, menu));
        placed
    }

    #[test]
    fn the_menu_goes_under_its_button_on_the_preferred_side() {
        let below = placed(ROW, SPAN, SIZE, CaretSide::Below);
        assert_eq!(below.menu, Some(rect(600.0, 340.0, 90.0, 100.0)));
        assert_eq!(below.frame, rect(400.0, 300.0, 300.0, 140.0));
        let above = placed(ROW, SPAN, SIZE, CaretSide::Above);
        assert_eq!(above.menu, Some(rect(600.0, 196.0, 90.0, 100.0)));
        assert_eq!(above.frame, rect(400.0, 196.0, 300.0, 140.0));
    }

    #[test]
    fn without_room_on_the_preferred_side_the_menu_goes_on_the_other() {
        let high = rect(400.0, 60.0, 300.0, 36.0);
        let menu = placed(high, SPAN, SIZE, CaretSide::Above).menu;
        assert_eq!(menu, Some(rect(600.0, 100.0, 90.0, 100.0)), "no room above");
        let low = rect(400.0, 640.0, 300.0, 36.0);
        let menu = placed(low, SPAN, SIZE, CaretSide::Below).menu;
        assert_eq!(menu, Some(rect(600.0, 536.0, 90.0, 100.0)), "no room below");
    }

    #[test]
    fn at_the_rows_right_end_the_menu_moves_left_and_never_past_the_rows_left_edge() {
        let wide = (150.0, 100.0);
        let menu = placed(ROW, SPAN, wide, CaretSide::Below).menu;
        assert_eq!(
            menu,
            Some(rect(550.0, 340.0, 150.0, 100.0)),
            "ends at the row's end"
        );
        let wider = (400.0, 100.0);
        let menu = placed(ROW, SPAN, wider, CaretSide::Below).menu;
        assert_eq!(
            menu,
            Some(rect(400.0, 340.0, 400.0, 100.0)),
            "at the row's left edge"
        );
    }

    #[test]
    fn at_the_displays_right_edge_the_menu_alone_is_pushed_in() {
        let narrow = rect(900.0, 300.0, 100.0, 36.0);
        let placed = placed(narrow, (60.0, 28.0), (160.0, 100.0), CaretSide::Below);
        assert_eq!(placed.menu, Some(rect(840.0, 340.0, 160.0, 100.0)));
        assert_eq!(placed.frame, rect(840.0, 300.0, 160.0, 140.0));
    }

    #[test]
    fn the_row_alone_is_its_own_frame() {
        assert_eq!(
            Placed::row(ROW),
            Placed {
                row: ROW,
                menu: None,
                frame: ROW
            }
        );
    }
}
