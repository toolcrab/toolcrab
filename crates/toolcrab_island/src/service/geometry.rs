//! The island's shape at any point of its motion, the fixed window that holds it, and the
//! pointer zones. Pure; window-local coordinates have their origin at the window's top left.

use super::tuning::*;

/// A rectangle in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.x + self.width && y >= self.y && y <= self.y + self.height
    }

    /// The rectangle grown by `margin` on every side.
    pub fn grown(&self, margin: f32) -> Rect {
        Rect {
            x: self.x - margin,
            y: self.y - margin,
            width: self.width + 2.0 * margin,
            height: self.height + 2.0 * margin,
        }
    }
}

/// What the screen offers at its top.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Screen {
    /// The screen's frame in global top-left coordinates.
    pub frame: Rect,
    pub menu_bar_height: f32,
    /// Width and height of the notch, if any.
    pub notch: Option<(f32, f32)>,
}

/// The island's black shape: a body hanging from the top edge with rounded bottom corners and
/// concave "ears" that blend the top corners into the screen edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shape {
    /// Gap between the top edge and the shape (0 = flush, as on a notch).
    pub top: f32,
    pub width: f32,
    pub height: f32,
    pub bottom_radius: f32,
    pub ear: f32,
}

impl Shape {
    /// The closed shape: exactly the notch, or a capsule inside the menu bar.
    pub fn closed(screen: &Screen) -> Shape {
        match screen.notch {
            Some((width, height)) => Shape {
                top: 0.0,
                width,
                height,
                bottom_radius: CLOSED_RADIUS.min(height / 2.0),
                ear: CLOSED_EAR,
            },
            None => {
                let height = (screen.menu_bar_height - CAPSULE_INSET).max(8.0);
                Shape {
                    top: CAPSULE_INSET / 2.0,
                    width: CAPSULE_WIDTH,
                    height,
                    bottom_radius: height / 2.0,
                    ear: 0.0,
                }
            }
        }
    }

    /// The closed shape grown by the hover peek (`peek` from 0 to 1).
    pub fn peeked(screen: &Screen, peek: f32) -> Shape {
        let closed = Shape::closed(screen);
        Shape {
            width: closed.width + PEEK_EXTRA_WIDTH * peek,
            height: closed.height + PEEK_EXTRA_HEIGHT * peek,
            ..closed
        }
    }

    /// The closed shape (with `peek`) widened by `side` on each side for a closed-island item.
    pub fn eared(screen: &Screen, peek: f32, side: f32) -> Shape {
        let closed = Shape::peeked(screen, peek);
        Shape {
            width: closed.width + 2.0 * side.max(0.0),
            ..closed
        }
    }

    /// The open shape `width` wide (see `expanded_width`) for content `content_height` tall
    /// (see `expanded_height`).
    pub fn expanded(screen: &Screen, width: f32, content_height: f32) -> Shape {
        Shape {
            top: 0.0,
            width,
            height: expanded_height(screen, content_height),
            bottom_radius: EXPANDED_RADIUS,
            ear: EXPANDED_EAR,
        }
    }

    /// The shape at `progress` between `from` (0) and `to` (1). Width, height and radii all
    /// follow the one value, so they move together; a spring overshoot (above 1) grows the
    /// shape a little past `to`.
    pub fn between(from: Shape, to: Shape, progress: f32) -> Shape {
        let lerp = |a: f32, b: f32| a + (b - a) * progress;
        Shape {
            top: lerp(from.top, to.top).max(0.0),
            width: lerp(from.width, to.width).max(0.0),
            height: lerp(from.height, to.height).max(0.0),
            bottom_radius: lerp(from.bottom_radius, to.bottom_radius).max(0.0),
            ear: lerp(from.ear, to.ear).max(0.0),
        }
    }

    /// The body's rectangle in a window `window_width` wide, centred (ears not included).
    pub fn body(&self, window_width: f32) -> Rect {
        Rect {
            x: (window_width - self.width) / 2.0,
            y: self.top,
            width: self.width,
            height: self.height,
        }
    }
}

/// Room above the content: below the notch (or the menu bar for the capsule).
pub fn top_clearance(screen: &Screen) -> f32 {
    screen
        .notch
        .map_or(screen.menu_bar_height, |(_, height)| height)
}

/// The open island's height for content `content_height` tall: clearance, content and
/// padding, between `MIN_EXPANDED_HEIGHT` and `MAX_EXPANDED_HEIGHT`.
pub fn expanded_height(screen: &Screen, content_height: f32) -> f32 {
    let wanted = top_clearance(screen) + content_height.max(0.0) + CONTENT_PADDING;
    let most = MAX_EXPANDED_HEIGHT
        .min(screen.frame.height - SCREEN_EDGE_MARGIN)
        .max(MIN_EXPANDED_HEIGHT);
    wanted.clamp(MIN_EXPANDED_HEIGHT, most)
}

/// The open island's width for the width its sections prefer (`None`: `EXPANDED_WIDTH`),
/// between `MIN_EXPANDED_WIDTH` and `MAX_EXPANDED_WIDTH`, and never wider than the screen.
pub fn expanded_width(screen: &Screen, preferred: Option<f32>) -> f32 {
    let most = MAX_EXPANDED_WIDTH
        .min(screen.frame.width - 2.0 * SCREEN_EDGE_MARGIN)
        .max(MIN_EXPANDED_WIDTH);
    preferred
        .unwrap_or(EXPANDED_WIDTH)
        .clamp(MIN_EXPANDED_WIDTH, most)
}

/// The content's rectangle inside the open shape (window-local).
pub fn content_rect(screen: &Screen, shape: &Shape, window_width: f32) -> Rect {
    let body = shape.body(window_width);
    let top = top_clearance(screen);
    Rect {
        x: body.x + CONTENT_PADDING,
        y: body.y + top,
        width: (body.width - 2.0 * CONTENT_PADDING).max(0.0),
        height: (body.height - top - CONTENT_PADDING).max(0.0),
    }
}

/// The fixed window: wide and tall enough for the open shape, its ears and an overshoot,
/// centred at the top of the screen (global top-left coordinates).
pub fn window_frame(screen: &Screen) -> Rect {
    let width =
        expanded_width(screen, Some(MAX_EXPANDED_WIDTH)) + 2.0 * (EXPANDED_EAR + OVERSHOOT_ROOM);
    let height = MAX_EXPANDED_HEIGHT + OVERSHOOT_ROOM;
    Rect {
        x: screen.frame.x + (screen.frame.width - width) / 2.0,
        y: screen.frame.y,
        width,
        height,
    }
}

/// Where the pointer counts as "on the island" for a shape (window-local): the body with
/// `margin` around it, ears included.
pub fn pointer_zone(shape: &Shape, window_width: f32, margin: f32) -> Rect {
    let body = shape.body(window_width);
    let with_ears = Rect {
        x: body.x - shape.ear,
        y: 0.0,
        width: body.width + 2.0 * shape.ear,
        height: body.y + body.height,
    };
    with_ears.grown(margin)
}

/// Where a mouse press landed relative to the island.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// Off the pointer zone.
    Outside,
    /// On the zone, above the content: the band of the notch or the capsule.
    Top,
    /// On the zone, at the content's height or below.
    Content,
}

/// Where a press at window-local `(x, y)` lands, `zone` being the pointer zone of the shape the
/// island heads to. The top strip ends where the content begins (`top_clearance`).
pub fn press_place(screen: &Screen, zone: &Rect, x: f32, y: f32) -> Place {
    if !zone.contains(x, y) {
        Place::Outside
    } else if y < top_clearance(screen) {
        Place::Top
    } else {
        Place::Content
    }
}

/// The content's opacity at `progress` of a motion towards `target` (0 or 1): it fades in over
/// the last part of opening and out over the first part of closing.
pub fn content_opacity(progress: f32, target: f32) -> f32 {
    let opacity = if target >= 0.5 {
        (progress - CONTENT_FADE_IN_FROM) / (1.0 - CONTENT_FADE_IN_FROM)
    } else {
        (progress - CONTENT_FADE_OUT_BELOW) / (1.0 - CONTENT_FADE_OUT_BELOW)
    };
    opacity.clamp(0.0, 1.0)
}

/// The outline of `shape` in a window `window_width` wide, as path steps: `Move`, `Line` and
/// `Quad` (to, control) points in window-local coordinates, clockwise from the left ear.
pub fn outline(shape: &Shape, window_width: f32) -> Vec<PathStep> {
    let body = shape.body(window_width);
    let (left, right) = (body.x, body.x + body.width);
    let (top, bottom) = (body.y, body.y + body.height);
    let radius = shape
        .bottom_radius
        .min(body.width / 2.0)
        .min(body.height / 2.0);
    let ear = shape.ear.min(body.height / 2.0);
    vec![
        PathStep::Move(left - ear, top),
        PathStep::Line(right + ear, top),
        PathStep::Quad((right, top + ear), (right, top)),
        PathStep::Line(right, bottom - radius),
        PathStep::Quad((right - radius, bottom), (right, bottom)),
        PathStep::Line(left + radius, bottom),
        PathStep::Quad((left, bottom - radius), (left, bottom)),
        PathStep::Line(left, top + ear),
        PathStep::Quad((left - ear, top), (left, top)),
    ]
}

/// The widths of a closed-island item's parts: `left` is the icon (and gap and text), `right`
/// the detail or meter (0 without one).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EarContent {
    pub left: f32,
    pub right: f32,
}

/// How much an item with `content` widens the closed shape on each side. On a notch both ears
/// get the wider part's width (the shape stays centred); a capsule holds the item inline and
/// grows only when it does not fit. Clamped: longer text is truncated.
pub fn ear_side(screen: &Screen, content: EarContent) -> f32 {
    let (left, right) = (content.left.max(0.0), content.right.max(0.0));
    match screen.notch {
        Some(_) => (left.max(right) + EAR_PADDING + EAR_NOTCH_GAP).min(MAX_EAR_WIDTH),
        None => {
            let inline = left + if right > 0.0 { GLYPH_GAP + right } else { 0.0 };
            let wanted = inline + 2.0 * CAPSULE_PADDING;
            ((wanted - CAPSULE_WIDTH) / 2.0).clamp(0.0, (MAX_CAPSULE_WIDTH - CAPSULE_WIDTH) / 2.0)
        }
    }
}

/// Where a closed-island item's parts go (window-local).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EarLayout {
    /// Left and right of the notch.
    Split { left: Rect, right: Rect },
    /// In one row inside the capsule.
    Inline(Rect),
}

/// The layout of an item when the closed shape (with `peek`) is widened by `side`.
pub fn ear_layout(screen: &Screen, peek: f32, side: f32, window_width: f32) -> EarLayout {
    let side = side.max(0.0);
    match screen.notch {
        Some(_) => {
            let body = Shape::peeked(screen, peek).body(window_width);
            let width = (side - EAR_PADDING - EAR_NOTCH_GAP).max(0.0);
            let rect = |x: f32| Rect {
                x,
                y: body.y,
                width,
                height: body.height,
            };
            EarLayout::Split {
                left: rect(body.x - side + EAR_PADDING),
                right: rect(body.x + body.width + EAR_NOTCH_GAP),
            }
        }
        None => {
            let body = Shape::eared(screen, peek, side).body(window_width);
            EarLayout::Inline(Rect {
                x: body.x + CAPSULE_PADDING,
                y: body.y,
                width: (body.width - 2.0 * CAPSULE_PADDING).max(0.0),
                height: body.height,
            })
        }
    }
}

/// Where the ear motion heads.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EarsTarget {
    pub side: f32,
    /// 1 while an item shows, 0 when it goes (its content fades).
    pub alpha: f32,
    /// Set the side at once instead of with the spring (Reduce Motion: only a cross-fade).
    pub jump: bool,
}

/// The ear motion for `wanted` (the side of the item to show, `None` for nothing), given the
/// side the ears head for now. With Reduce Motion the ears do not change size while they fade
/// out, and take a new size at once.
pub fn ears_target(wanted: Option<f32>, reduce_motion: bool, side_now: f32) -> EarsTarget {
    match (wanted, reduce_motion) {
        (Some(side), jump) => EarsTarget {
            side,
            alpha: 1.0,
            jump,
        },
        (None, false) => EarsTarget {
            side: 0.0,
            alpha: 0.0,
            jump: false,
        },
        (None, true) => EarsTarget {
            side: side_now,
            alpha: 0.0,
            jump: true,
        },
    }
}

/// What one frame paints: the black shape(s) and the content card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Paint {
    /// With Reduce Motion the closed shape stays and the open one fades over it.
    pub base: Option<Shape>,
    pub shape: Shape,
    /// Opacity of `shape` (1 except during a Reduce Motion fade).
    pub shape_alpha: f32,
    /// The content card and its opacity; `None` when nothing of it shows.
    pub content: Option<(Rect, f32)>,
    /// The closed shape widened for an item, with its opacity (below the other shapes).
    pub ears: Option<(Shape, f32)>,
    /// Where the item's parts go and their opacity; `None` when nothing of it shows.
    pub ear_content: Option<(EarLayout, f32)>,
}

/// The input of one frame: the motion values and what the island holds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameState {
    /// The open-close value now (0 closed, 1 open) and where it is heading.
    pub progress: f32,
    pub target: f32,
    pub peek: f32,
    /// The open shape's width (see `expanded_width`) and content height now.
    pub content_width: f32,
    pub content_height: f32,
    pub reduce_motion: bool,
    /// This opening has content (sections or the empty-state text).
    pub has_content: bool,
    /// How much the ears widen the closed shape on each side now (see `ear_side`).
    pub ears: f32,
    /// The item's opacity now: it fades in and out; with Reduce Motion the ears' shape too.
    pub ears_alpha: f32,
}

/// What to paint for `state` in a window `window_width` wide. Everything outside the result
/// stays fully transparent.
pub fn paint(screen: &Screen, window_width: f32, state: FrameState) -> Paint {
    let closed = Shape::peeked(screen, state.peek.max(0.0));
    let open = Shape::expanded(screen, state.content_width, state.content_height);
    let (base, shape, shape_alpha, opacity) = if state.reduce_motion {
        let fade = state.progress.clamp(0.0, 1.0);
        (Some(closed), open, fade, fade)
    } else {
        let shape = Shape::between(closed, open, state.progress);
        (
            None,
            shape,
            1.0,
            content_opacity(state.progress, state.target),
        )
    };
    let content = (state.has_content && opacity > 0.0)
        .then(|| (content_rect(screen, &shape, window_width), opacity))
        .filter(|(rect, _)| rect.width > 0.0 && rect.height > 0.0);
    let ears_alpha = state.ears_alpha.clamp(0.0, 1.0);
    let ears_shape_alpha = match (state.reduce_motion, state.ears > 0.0) {
        (true, _) => ears_alpha,
        (false, true) => 1.0,
        (false, false) => 0.0,
    };
    let ears = (ears_shape_alpha > 0.0).then(|| {
        (
            Shape::eared(screen, state.peek.max(0.0), state.ears),
            ears_shape_alpha,
        )
    });
    // The item gives way while the island opens.
    let ear_opacity = ears_alpha * (1.0 - state.progress.clamp(0.0, 1.0));
    let ear_content = (ear_opacity > 0.0).then(|| {
        (
            ear_layout(screen, state.peek.max(0.0), state.ears, window_width),
            ear_opacity,
        )
    });
    Paint {
        base,
        shape,
        shape_alpha,
        content,
        ears,
        ear_content,
    }
}

/// The rectangles `paint` covers (item ears, shape bounds with ears, then the card), for the debug dump
/// and the tests.
pub fn painted_bounds(paint: &Paint, window_width: f32) -> Vec<Rect> {
    let mut bounds: Vec<Rect> = paint
        .ears
        .iter()
        .map(|(shape, _)| shape)
        .chain(paint.base.iter())
        .map(|shape| pointer_zone(shape, window_width, 0.0))
        .collect();
    if paint.shape_alpha > 0.0 {
        bounds.push(pointer_zone(&paint.shape, window_width, 0.0));
    }
    bounds.extend(paint.content.map(|(rect, _)| rect));
    bounds
}

/// One step of an outline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PathStep {
    Move(f32, f32),
    Line(f32, f32),
    /// A quadratic curve to the first point with the second as control point.
    Quad((f32, f32), (f32, f32)),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notched() -> Screen {
        Screen {
            frame: Rect {
                x: 0.0,
                y: 0.0,
                width: 1728.0,
                height: 1117.0,
            },
            menu_bar_height: 33.0,
            notch: Some((185.0, 32.0)),
        }
    }

    fn plain() -> Screen {
        Screen {
            notch: None,
            menu_bar_height: 24.0,
            ..notched()
        }
    }

    #[test]
    fn closed_on_a_notch_is_exactly_the_notch_flush_with_the_top() {
        let shape = Shape::closed(&notched());
        assert_eq!((shape.top, shape.width, shape.height), (0.0, 185.0, 32.0));
        assert_eq!(shape.bottom_radius, CLOSED_RADIUS);
        let window = window_frame(&notched());
        let body = shape.body(window.width);
        assert_eq!(
            window.x + body.x,
            (1728.0 - 185.0) / 2.0,
            "centred on the screen"
        );
    }

    #[test]
    fn without_a_notch_it_is_a_capsule_inside_the_menu_bar() {
        let shape = Shape::closed(&plain());
        assert_eq!(shape.width, CAPSULE_WIDTH);
        assert_eq!(shape.height, 24.0 - CAPSULE_INSET);
        assert_eq!(shape.top, CAPSULE_INSET / 2.0);
        assert_eq!(shape.bottom_radius, shape.height / 2.0, "fully round");
        assert_eq!(shape.ear, 0.0);
        let tiny = Screen {
            menu_bar_height: 0.0,
            ..plain()
        };
        assert!(
            Shape::closed(&tiny).height > 0.0,
            "a hidden menu bar still leaves a shape"
        );
    }

    #[test]
    fn peek_adds_its_extra_size_and_nothing_at_zero() {
        let closed = Shape::closed(&notched());
        assert_eq!(Shape::peeked(&notched(), 0.0), closed);
        let peek = Shape::peeked(&notched(), 1.0);
        assert_eq!(peek.width, closed.width + PEEK_EXTRA_WIDTH);
        assert_eq!(peek.height, closed.height + PEEK_EXTRA_HEIGHT);
    }

    #[test]
    fn expanded_height_is_clamped_both_ways() {
        let screen = notched();
        assert_eq!(expanded_height(&screen, 0.0), MIN_EXPANDED_HEIGHT);
        assert_eq!(expanded_height(&screen, 10_000.0), MAX_EXPANDED_HEIGHT);
        let middle = 200.0;
        assert_eq!(
            expanded_height(&screen, middle),
            32.0 + middle + CONTENT_PADDING
        );
        assert_eq!(expanded_height(&screen, -5.0), MIN_EXPANDED_HEIGHT);
    }

    #[test]
    fn between_moves_every_dimension_with_one_progress() {
        let from = Shape::closed(&notched());
        let to = Shape::expanded(&notched(), EXPANDED_WIDTH, 300.0);
        assert_eq!(Shape::between(from, to, 0.0), from);
        assert_eq!(Shape::between(from, to, 1.0), to);
        let half = Shape::between(from, to, 0.5);
        assert_eq!(half.width, (from.width + to.width) / 2.0);
        assert_eq!(half.height, (from.height + to.height) / 2.0);
        assert_eq!(
            half.bottom_radius,
            (from.bottom_radius + to.bottom_radius) / 2.0
        );
        let over = Shape::between(from, to, 1.02);
        assert!(
            over.width > to.width && over.height > to.height,
            "overshoot grows past"
        );
    }

    #[test]
    fn the_window_holds_the_largest_overshooting_shape() {
        let screen = notched();
        let window = window_frame(&screen);
        let from = Shape::closed(&screen);
        let to = Shape::expanded(&screen, MAX_EXPANDED_WIDTH, 10_000.0);
        let over = Shape::between(from, to, 1.04);
        let zone = pointer_zone(&over, window.width, 0.0);
        assert!(
            zone.x >= 0.0 && zone.x + zone.width <= window.width,
            "{zone:?}"
        );
        assert!(over.height <= window.height);
        assert_eq!(window.y, 0.0, "flush with the top");
    }

    #[test]
    fn pointer_zone_includes_the_ears_and_the_margin_on_both_sides_of_its_edge() {
        let screen = notched();
        let window = window_frame(&screen);
        let shape = Shape::closed(&screen);
        let zone = pointer_zone(&shape, window.width, HOVER_MARGIN);
        let body = shape.body(window.width);
        let right_edge = body.x + body.width + shape.ear + HOVER_MARGIN;
        assert!(zone.contains(right_edge, 5.0), "at the edge");
        assert!(!zone.contains(right_edge + 0.5, 5.0), "just outside");
        assert!(zone.contains(window.width / 2.0, body.height + HOVER_MARGIN));
        assert!(!zone.contains(window.width / 2.0, body.height + HOVER_MARGIN + 0.5));
    }

    #[test]
    fn a_press_on_the_open_island_is_top_strip_above_the_content_and_content_from_its_edge() {
        for screen in [notched(), plain()] {
            let window = window_frame(&screen);
            let shape = Shape::expanded(&screen, EXPANDED_WIDTH, 300.0);
            let zone = pointer_zone(&shape, window.width, CLOSE_MARGIN);
            let content = content_rect(&screen, &shape, window.width);
            let top = top_clearance(&screen);
            assert_eq!(content.y, top, "the strip ends where the content begins");
            let centre = window.width / 2.0;
            let at = |x: f32, y: f32| press_place(&screen, &zone, x, y);
            assert_eq!(at(centre, 0.0), Place::Top, "the very top edge");
            assert_eq!(at(centre, top / 2.0), Place::Top, "on the notch or capsule");
            assert_eq!(at(centre, top - 0.5), Place::Top, "just above the content");
            assert_eq!(at(centre, top), Place::Content, "the content's first line");
            assert_eq!(at(centre, top + 100.0), Place::Content);
            let body = shape.body(window.width);
            let right = body.x + body.width + shape.ear + CLOSE_MARGIN;
            assert_eq!(
                at(right, 1.0),
                Place::Top,
                "beside the notch, in the margin"
            );
            assert_eq!(at(right + 0.5, 1.0), Place::Outside, "just off the zone");
            let bottom = body.height + CLOSE_MARGIN;
            assert_eq!(at(centre, bottom), Place::Content);
            assert_eq!(at(centre, bottom + 0.5), Place::Outside);
        }
    }

    #[test]
    fn a_press_on_the_closed_island_is_never_outside_while_on_its_zone() {
        let screen = notched();
        let window = window_frame(&screen);
        let zone = pointer_zone(&Shape::closed(&screen), window.width, HOVER_MARGIN);
        let centre = window.width / 2.0;
        let at = |y: f32| press_place(&screen, &zone, centre, y);
        assert_eq!(at(10.0), Place::Top);
        assert_eq!(
            at(32.0 + HOVER_MARGIN),
            Place::Content,
            "the margin below the notch"
        );
        assert_eq!(at(32.0 + HOVER_MARGIN + 0.5), Place::Outside);
        assert_eq!(
            press_place(&screen, &zone, centre - 200.0, 10.0),
            Place::Outside,
            "beside the notch: the menu bar"
        );
    }

    #[test]
    fn content_sits_below_the_notch_inside_the_padding() {
        let screen = notched();
        let window = window_frame(&screen);
        let shape = Shape::expanded(&screen, EXPANDED_WIDTH, 300.0);
        let content = content_rect(&screen, &shape, window.width);
        let body = shape.body(window.width);
        assert_eq!(content.y, 32.0);
        assert_eq!(content.x, body.x + CONTENT_PADDING);
        assert_eq!(content.width, EXPANDED_WIDTH - 2.0 * CONTENT_PADDING);
        assert_eq!(content.height, 300.0, "exactly the content");
        let closed = content_rect(&screen, &Shape::closed(&screen), window.width);
        assert_eq!(closed.height, 0.0, "nothing fits when closed");
    }

    #[test]
    fn content_fades_in_late_and_out_early() {
        assert_eq!(content_opacity(0.0, 1.0), 0.0);
        assert_eq!(
            content_opacity(CONTENT_FADE_IN_FROM, 1.0),
            0.0,
            "starts at 40 %"
        );
        assert!((content_opacity(0.7, 1.0) - 0.5).abs() < 1e-5);
        assert_eq!(content_opacity(1.0, 1.0), 1.0);
        assert_eq!(content_opacity(1.03, 1.0), 1.0, "overshoot is clamped");
        assert_eq!(content_opacity(1.0, 0.0), 1.0);
        assert!((content_opacity(0.8, 0.0) - 0.5).abs() < 1e-5);
        assert_eq!(
            content_opacity(CONTENT_FADE_OUT_BELOW, 0.0),
            0.0,
            "gone after 40 % of closing"
        );
        assert_eq!(content_opacity(0.3, 0.0), 0.0);
    }

    #[test]
    fn outline_starts_and_ends_at_the_left_ear_on_the_top_edge() {
        let screen = notched();
        let shape = Shape::closed(&screen);
        let steps = outline(&shape, 500.0);
        let body = shape.body(500.0);
        assert_eq!(steps[0], PathStep::Move(body.x - shape.ear, 0.0));
        assert_eq!(
            steps.last(),
            Some(&PathStep::Quad((body.x - shape.ear, 0.0), (body.x, 0.0)))
        );
        assert_eq!(steps.len(), 9);
    }

    fn state(progress: f32, target: f32, reduce_motion: bool) -> FrameState {
        FrameState {
            progress,
            target,
            peek: 0.0,
            content_width: EXPANDED_WIDTH,
            content_height: 300.0,
            reduce_motion,
            has_content: true,
            ears: 0.0,
            ears_alpha: 0.0,
        }
    }

    #[test]
    fn expanded_width_takes_the_preference_within_its_bounds() {
        let screen = notched();
        assert_eq!(expanded_width(&screen, None), EXPANDED_WIDTH);
        assert_eq!(expanded_width(&screen, Some(560.0)), 560.0);
        assert_eq!(
            expanded_width(&screen, Some(MAX_EXPANDED_WIDTH + 1.0)),
            MAX_EXPANDED_WIDTH
        );
        assert_eq!(
            expanded_width(&screen, Some(MIN_EXPANDED_WIDTH - 1.0)),
            MIN_EXPANDED_WIDTH
        );
        let narrow = Screen {
            frame: Rect {
                width: 500.0,
                ..screen.frame
            },
            ..screen
        };
        assert_eq!(
            expanded_width(&narrow, Some(560.0)),
            500.0 - 2.0 * SCREEN_EDGE_MARGIN,
            "the screen wins"
        );
    }

    #[test]
    fn expanded_height_stops_at_a_short_screen() {
        let short = Screen {
            frame: Rect {
                height: 400.0,
                ..notched().frame
            },
            ..notched()
        };
        assert_eq!(
            expanded_height(&short, 10_000.0),
            400.0 - SCREEN_EDGE_MARGIN
        );
        assert_eq!(expanded_height(&notched(), 10_000.0), MAX_EXPANDED_HEIGHT);
    }

    #[test]
    fn the_window_holds_the_widest_open_shape() {
        let screen = notched();
        let window = window_frame(&screen);
        let widest = Shape::expanded(&screen, expanded_width(&screen, Some(10_000.0)), 10_000.0);
        let over = Shape::between(Shape::closed(&screen), widest, 1.04);
        let zone = pointer_zone(&over, window.width, 0.0);
        assert!(
            zone.x >= 0.0 && zone.x + zone.width <= window.width,
            "{zone:?}"
        );
    }

    #[test]
    fn closed_paints_only_the_closed_shape_never_the_window() {
        for screen in [notched(), plain()] {
            let window = window_frame(&screen);
            for reduce_motion in [false, true] {
                let paint = paint(&screen, window.width, state(0.0, 0.0, reduce_motion));
                let painted = painted_bounds(&paint, window.width);
                let closed = pointer_zone(&Shape::closed(&screen), window.width, 0.0);
                assert_eq!(painted, [closed], "{reduce_motion}");
                assert!(paint.content.is_none());
                let whole = Rect {
                    x: 0.0,
                    y: 0.0,
                    width: window.width,
                    height: window.height,
                };
                assert!(painted.iter().all(|rect| *rect != whole));
                assert!(closed.width < window.width / 2.0 && closed.height < window.height / 4.0);
            }
        }
    }

    #[test]
    fn open_paints_the_open_shape_and_the_card_inside_it() {
        let screen = notched();
        let window = window_frame(&screen);
        let paint = paint(&screen, window.width, state(1.0, 1.0, false));
        let painted = painted_bounds(&paint, window.width);
        assert_eq!(painted.len(), 2);
        let (shape, card) = (painted[0], painted[1]);
        assert!(card.x >= shape.x && card.x + card.width <= shape.x + shape.width);
        assert!(card.y + card.height <= shape.y + shape.height);
        assert!(shape.height < window.height, "never the whole window");
    }

    #[test]
    fn a_closing_island_drops_its_card_early_and_a_contentless_one_never_has_one() {
        let screen = notched();
        let width = window_frame(&screen).width;
        assert!(
            paint(&screen, width, state(0.5, 0.0, false))
                .content
                .is_none()
        );
        let mut empty = state(1.0, 1.0, false);
        empty.has_content = false;
        assert!(paint(&screen, width, empty).content.is_none());
    }

    #[test]
    fn reduce_motion_keeps_the_closed_shape_and_fades_the_open_one() {
        let screen = notched();
        let width = window_frame(&screen).width;
        let half = paint(&screen, width, state(0.5, 1.0, true));
        assert_eq!(half.base, Some(Shape::closed(&screen)));
        assert_eq!(half.shape_alpha, 0.5);
        assert_eq!(half.content.map(|(_, opacity)| opacity), Some(0.5));
    }

    fn ears(state: FrameState, side: f32, alpha: f32) -> FrameState {
        FrameState {
            ears: side,
            ears_alpha: alpha,
            ..state
        }
    }

    const ICON_ONLY: EarContent = EarContent {
        left: GLYPH_SIZE,
        right: 0.0,
    };

    #[test]
    fn ears_on_a_notch_take_the_wider_part_and_stop_at_the_maximum() {
        let screen = notched();
        let extra = EAR_PADDING + EAR_NOTCH_GAP;
        assert_eq!(ear_side(&screen, ICON_ONLY), GLYPH_SIZE + extra);
        let wide_right = EarContent {
            left: 30.0,
            right: 50.0,
        };
        assert_eq!(ear_side(&screen, wide_right), 50.0 + extra, "symmetric");
        let at_most = MAX_EAR_WIDTH - extra;
        let fits = EarContent {
            left: at_most,
            right: 0.0,
        };
        assert_eq!(
            ear_side(&screen, fits),
            MAX_EAR_WIDTH,
            "exactly the maximum"
        );
        let over = EarContent {
            left: at_most + 1.0,
            right: 0.0,
        };
        assert_eq!(ear_side(&screen, over), MAX_EAR_WIDTH, "clamped");
        let negative = EarContent {
            left: -5.0,
            right: -5.0,
        };
        assert_eq!(ear_side(&screen, negative), extra);
    }

    #[test]
    fn a_capsule_grows_only_when_the_inline_item_does_not_fit() {
        let screen = plain();
        assert_eq!(ear_side(&screen, ICON_ONLY), 0.0, "an icon fits inside");
        let room = CAPSULE_WIDTH - 2.0 * CAPSULE_PADDING;
        let exactly = EarContent {
            left: room - GLYPH_GAP - METER_WIDTH,
            right: METER_WIDTH,
        };
        assert_eq!(ear_side(&screen, exactly), 0.0, "exactly fits");
        let one_more = EarContent {
            left: exactly.left + 2.0,
            right: METER_WIDTH,
        };
        assert_eq!(ear_side(&screen, one_more), 1.0);
        let huge = EarContent {
            left: 10_000.0,
            right: 0.0,
        };
        assert_eq!(
            CAPSULE_WIDTH + 2.0 * ear_side(&screen, huge),
            MAX_CAPSULE_WIDTH
        );
    }

    #[test]
    fn the_window_holds_the_widest_ears_with_a_peek() {
        for screen in [notched(), plain()] {
            let window = window_frame(&screen);
            let widest = Shape::eared(
                &screen,
                1.0,
                ear_side(
                    &screen,
                    EarContent {
                        left: 10_000.0,
                        right: 10_000.0,
                    },
                ),
            );
            let zone = pointer_zone(&widest, window.width, HOVER_MARGIN);
            assert!(
                zone.x >= 0.0 && zone.x + zone.width <= window.width,
                "{zone:?}"
            );
        }
    }

    #[test]
    fn split_ears_sit_beside_the_notch_inside_the_shape() {
        let screen = notched();
        let width = window_frame(&screen).width;
        let side = 60.0;
        let EarLayout::Split { left, right } = ear_layout(&screen, 0.0, side, width) else {
            panic!("a notch splits");
        };
        let notch = Shape::closed(&screen).body(width);
        let shape = Shape::eared(&screen, 0.0, side).body(width);
        assert_eq!(left.x, shape.x + EAR_PADDING);
        assert_eq!(left.x + left.width, notch.x - EAR_NOTCH_GAP);
        assert_eq!(right.x, notch.x + notch.width + EAR_NOTCH_GAP);
        assert_eq!(right.x + right.width, shape.x + shape.width - EAR_PADDING);
        assert_eq!(left.width, right.width);
        assert_eq!((left.y, left.height), (0.0, 32.0));
        let EarLayout::Split { left, .. } = ear_layout(&screen, 0.0, 3.0, width) else {
            panic!("a notch splits");
        };
        assert_eq!(
            left.width, 0.0,
            "a nearly closed ear has no room, never a negative one"
        );
    }

    #[test]
    fn an_inline_item_fills_the_capsule_inside_its_padding() {
        let screen = plain();
        let width = window_frame(&screen).width;
        let EarLayout::Inline(rect) = ear_layout(&screen, 0.0, 10.0, width) else {
            panic!("a capsule is inline");
        };
        let body = Shape::eared(&screen, 0.0, 10.0).body(width);
        assert_eq!(rect.x, body.x + CAPSULE_PADDING);
        assert_eq!(rect.width, CAPSULE_WIDTH + 20.0 - 2.0 * CAPSULE_PADDING);
        assert_eq!((rect.y, rect.height), (body.y, body.height));
    }

    #[test]
    fn closed_with_an_item_paints_the_ears_and_its_content() {
        let screen = notched();
        let width = window_frame(&screen).width;
        let side = ear_side(&screen, ICON_ONLY);
        let frame = paint(&screen, width, ears(state(0.0, 0.0, false), side, 1.0));
        let (shape, alpha) = frame.ears.expect("ears");
        assert_eq!(shape, Shape::eared(&screen, 0.0, side));
        assert_eq!(alpha, 1.0);
        assert_eq!(frame.ear_content.map(|(_, opacity)| opacity), Some(1.0));
        let painted = painted_bounds(&frame, width);
        assert_eq!(painted[0], pointer_zone(&shape, width, 0.0));
        assert!(frame.content.is_none(), "the island stays closed");
    }

    #[test]
    fn without_an_item_nothing_extra_is_painted() {
        let screen = notched();
        let width = window_frame(&screen).width;
        for reduce_motion in [false, true] {
            let frame = paint(&screen, width, state(0.0, 0.0, reduce_motion));
            assert!(frame.ears.is_none() && frame.ear_content.is_none());
        }
    }

    #[test]
    fn a_fading_item_keeps_its_shape_until_the_spring_has_shrunk_it() {
        let screen = notched();
        let width = window_frame(&screen).width;
        let frame = paint(&screen, width, ears(state(0.0, 0.0, false), 20.0, 0.0));
        assert_eq!(frame.ears.map(|(_, alpha)| alpha), Some(1.0), "solid black");
        assert!(frame.ear_content.is_none(), "the content is gone");
    }

    #[test]
    fn the_item_gives_way_while_the_island_opens() {
        let screen = notched();
        let width = window_frame(&screen).width;
        let half = paint(&screen, width, ears(state(0.5, 1.0, false), 40.0, 1.0));
        assert_eq!(half.ear_content.map(|(_, opacity)| opacity), Some(0.5));
        let open = paint(&screen, width, ears(state(1.0, 1.0, false), 40.0, 1.0));
        assert!(open.ear_content.is_none());
        let over = paint(&screen, width, ears(state(1.04, 1.0, false), 40.0, 1.0));
        assert!(
            over.ear_content.is_none(),
            "an overshoot never gives a negative opacity"
        );
    }

    #[test]
    fn reduce_motion_fades_the_ears_shape_with_the_item() {
        let screen = notched();
        let width = window_frame(&screen).width;
        let half = paint(&screen, width, ears(state(0.0, 0.0, true), 40.0, 0.5));
        assert_eq!(half.ears.map(|(_, alpha)| alpha), Some(0.5));
        assert_eq!(half.ear_content.map(|(_, opacity)| opacity), Some(0.5));
        let gone = paint(&screen, width, ears(state(0.0, 0.0, true), 40.0, 0.0));
        assert!(gone.ears.is_none() && gone.ear_content.is_none());
    }

    #[test]
    fn ear_motion_springs_normally_and_only_cross_fades_with_reduce_motion() {
        assert_eq!(
            ears_target(Some(40.0), false, 0.0),
            EarsTarget {
                side: 40.0,
                alpha: 1.0,
                jump: false
            }
        );
        assert_eq!(
            ears_target(None, false, 40.0),
            EarsTarget {
                side: 0.0,
                alpha: 0.0,
                jump: false
            },
            "springs back into the notch"
        );
        assert_eq!(
            ears_target(Some(40.0), true, 0.0),
            EarsTarget {
                side: 40.0,
                alpha: 1.0,
                jump: true
            }
        );
        assert_eq!(
            ears_target(None, true, 40.0),
            EarsTarget {
                side: 40.0,
                alpha: 0.0,
                jump: true
            },
            "keeps its size while it fades out"
        );
    }

    #[test]
    fn outline_radii_never_exceed_half_the_body() {
        let tiny = Shape {
            top: 0.0,
            width: 10.0,
            height: 6.0,
            bottom_radius: 24.0,
            ear: 12.0,
        };
        let steps = outline(&tiny, 100.0);
        let body = tiny.body(100.0);
        assert_eq!(steps[3], PathStep::Line(body.x + 10.0, body.y + 6.0 - 3.0));
    }
}
