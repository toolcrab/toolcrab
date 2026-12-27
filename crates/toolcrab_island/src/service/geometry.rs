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

/// Whether the closed island is a thin strip: no notch to hide in, over other programs' content
/// (a capsule would cover what lies under it).
pub fn is_strip(has_notch: bool, over_foreign_content: bool) -> bool {
    !has_notch && over_foreign_content
}

/// What the screen offers at its top.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Screen {
    /// The screen's frame in global top-left coordinates.
    pub frame: Rect,
    pub menu_bar_height: f32,
    /// Width and height of the notch, if any.
    pub notch: Option<(f32, f32)>,
    /// The x (global) every shape centres on; `None`: the frame's centre.
    pub centre_x: Option<f32>,
    /// The closed island's place lies over other programs' content (a desktop panel's clock, the
    /// menus of a Mac screen without a notch).
    pub over_foreign_content: bool,
    /// The strip's thickness in points (`clamp_strip_thickness`).
    pub strip_thickness: f32,
}

impl Screen {
    /// The closed island is a thin strip (`is_strip`).
    pub fn strip(&self) -> bool {
        is_strip(self.notch.is_some(), self.over_foreign_content)
    }

    /// The height of the band at the screen's top that the capsule and the open island's top
    /// strip take: the menu bar's or panel's, `STRIP_BAND` where a strip has no panel above it.
    pub fn band(&self) -> f32 {
        if self.strip() && self.menu_bar_height <= 0.0 {
            STRIP_BAND
        } else {
            self.menu_bar_height
        }
    }

    /// The strip's width: `STRIP_WIDTH_SHARE` of the screen's, a whole number of points
    /// between `MIN_STRIP_WIDTH` and `MAX_STRIP_WIDTH`, never wider than the screen.
    pub fn strip_width(&self) -> f32 {
        let width = self.frame.width.max(0.0);
        (width * STRIP_WIDTH_SHARE)
            .round()
            .clamp(MIN_STRIP_WIDTH, MAX_STRIP_WIDTH)
            .min(width)
    }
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
    /// How far the body's centre lies right of the window's centre (negative: left); 0 except
    /// for a notch item that grows on one side only.
    pub shift: f32,
}

impl Shape {
    /// The closed shape: exactly the notch, a thin strip at the top edge (see
    /// `Screen::strip`), or a capsule inside the menu bar.
    pub fn closed(screen: &Screen) -> Shape {
        match screen.notch {
            Some((width, height)) => Shape {
                top: 0.0,
                width,
                height,
                bottom_radius: CLOSED_RADIUS.min(height / 2.0),
                ear: CLOSED_EAR,
                shift: 0.0,
            },
            None if screen.strip() => Shape {
                top: 0.0,
                width: screen.strip_width(),
                height: screen.strip_thickness,
                bottom_radius: screen.strip_thickness / 2.0,
                ear: 0.0,
                shift: 0.0,
            },
            None => Shape::capsule(screen),
        }
    }

    /// A capsule inside the menu bar: the closed shape without a notch, and on a strip the
    /// shape a notice comes out in.
    pub fn capsule(screen: &Screen) -> Shape {
        let height = (screen.band() - CAPSULE_INSET).max(8.0);
        Shape {
            top: CAPSULE_INSET / 2.0,
            width: CAPSULE_WIDTH,
            height,
            bottom_radius: height / 2.0,
            ear: 0.0,
            shift: 0.0,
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

    /// The shape of a closed-island item: the closed shape (a capsule on a strip) with `peek`,
    /// widened by `sides`; the notch (or capsule) keeps its place, so a one-sided item shifts
    /// the body.
    pub fn eared(screen: &Screen, peek: f32, sides: Sides) -> Shape {
        let base = if screen.strip() {
            Shape::capsule(screen)
        } else {
            Shape::closed(screen)
        };
        let (left, right) = (sides.left.max(0.0), sides.right.max(0.0));
        Shape {
            width: base.width + PEEK_EXTRA_WIDTH * peek + left + right,
            height: base.height + PEEK_EXTRA_HEIGHT * peek,
            shift: (right - left) / 2.0,
            ..base
        }
    }

    /// The closed island with an item `out` of the way (0 … 1) from the strip into its eared
    /// shape; elsewhere the item lives in the closed shape and this is `eared`.
    pub fn with_item(screen: &Screen, peek: f32, sides: Sides, out: f32) -> Shape {
        let eared = Shape::eared(screen, peek, sides);
        if screen.strip() {
            Shape::between(Shape::peeked(screen, peek), eared, out)
        } else {
            eared
        }
    }

    /// The open shape `width` wide (see `expanded_width`) for content `content_height` tall
    /// (see `expanded_height`).
    pub fn expanded(screen: &Screen, width: f32, content_height: f32) -> Shape {
        Shape {
            top: 0.0,
            width,
            height: expanded_height(screen, content_height),
            bottom_radius: expanded_radius(screen.strip(), cfg!(windows)),
            ear: if screen.strip() { 0.0 } else { EXPANDED_EAR },
            shift: 0.0,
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
            shift: lerp(from.shift, to.shift),
        }
    }

    /// The radius of the outline's bottom corners: `bottom_radius`, at most half the body.
    pub fn corner_radius(&self) -> f32 {
        self.bottom_radius
            .min(self.width / 2.0)
            .min(self.height / 2.0)
    }

    /// The body's rectangle in a window `window_width` wide, centred and moved by `shift` (ears
    /// not included).
    pub fn body(&self, window_width: f32) -> Rect {
        Rect {
            x: (window_width - self.width) / 2.0 + self.shift,
            y: self.top,
            width: self.width,
            height: self.height,
        }
    }
}

/// The open shape's bottom corner radius: a strip (no flared shoulders) follows Windows' own
/// window rounding there.
fn expanded_radius(strip: bool, windows: bool) -> f32 {
    if strip && windows {
        WINDOWS_STRIP_RADIUS
    } else {
        EXPANDED_RADIUS
    }
}

/// Room above the content: below the notch (or the menu bar for the capsule).
pub fn top_clearance(screen: &Screen) -> f32 {
    screen.notch.map_or(screen.band(), |(_, height)| height)
}

/// The open island's height for content `content_height` tall: clearance and content,
/// between `MIN_EXPANDED_HEIGHT` and `MAX_EXPANDED_HEIGHT`.
pub fn expanded_height(screen: &Screen, content_height: f32) -> f32 {
    let wanted = top_clearance(screen) + content_height.max(0.0);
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

/// The content card's rectangle in the open shape (window-local): the body below the top
/// clearance, edge to edge.
pub fn content_rect(screen: &Screen, shape: &Shape, window_width: f32) -> Rect {
    let body = shape.body(window_width);
    let top = top_clearance(screen);
    Rect {
        y: body.y + top,
        height: (body.height - top).max(0.0),
        ..body
    }
}

/// The content card's outline: circular top corners `top_radius`, and bottom corners that
/// follow `shape`'s outline (it ends at the shape's bottom edge).
pub fn card_outline(card: Rect, shape: &Shape, top_radius: f32) -> Vec<PathStep> {
    let (left, right) = (card.x, card.x + card.width);
    let (top, bottom) = (card.y, card.y + card.height);
    let (radius, round) = card_radii(card, shape, top_radius);
    let mut path = vec![PathStep::Move(left, top + round)];
    if round > 0.0 {
        path.push(PathStep::Arc((left + round, top), round));
    } else {
        path.push(PathStep::Line(left, top));
    }
    path.push(PathStep::Line(right - round, top));
    if round > 0.0 {
        path.push(PathStep::Arc((right, top + round), round));
    } else {
        path.push(PathStep::Line(right, top));
    }
    path.extend([
        PathStep::Line(right, bottom - radius),
        PathStep::Quad((right - radius, bottom), (right, bottom)),
        PathStep::Line(left + radius, bottom),
        PathStep::Quad((left, bottom - radius), (left, bottom)),
    ]);
    path
}

/// The card's (bottom corner, top corner) radii, as `card_outline` draws them.
fn card_radii(card: Rect, shape: &Shape, top_radius: f32) -> (f32, f32) {
    let half = (card.width / 2.0).min(card.height / 2.0);
    (shape.corner_radius().min(half), top_radius.min(half))
}

/// The centre line of a `line`-wide stroke along the card's outer edge, inside the card: an
/// open path from where the left top corner starts, down, along the bottom and its corners, and
/// up the right side, `line / 2` in from `card_outline`. Empty when the card is too small.
pub fn card_edge(card: Rect, shape: &Shape, top_radius: f32, line: f32) -> Vec<PathStep> {
    if card.width <= 2.0 * line || card.height <= line {
        return Vec::new();
    }
    let inset = line / 2.0;
    let (left, right) = (card.x + inset, card.x + card.width - inset);
    let (top, bottom) = (card.y, card.y + card.height - inset);
    let (radius, round) = card_radii(card, shape, top_radius);
    let (outer_left, outer_right) = (card.x, card.x + card.width);
    vec![
        PathStep::Move(left, top + round),
        PathStep::Line(left, bottom + inset - radius),
        PathStep::Quad((outer_left + radius, bottom), (left, bottom)),
        PathStep::Line(outer_right - radius, bottom),
        PathStep::Quad((right, bottom + inset - radius), (right, bottom)),
        PathStep::Line(right, top + round),
    ]
}

/// The dark edge around the strip `line`: `STRIP_EDGE` outside it on the sides and the bottom
/// (the top lies on the screen's edge).
pub fn strip_edge(line: Rect) -> Rect {
    Rect {
        x: line.x - STRIP_EDGE,
        y: line.y,
        width: line.width + 2.0 * STRIP_EDGE,
        height: line.height + STRIP_EDGE,
    }
}

/// The fixed window: wide and tall enough for the open shape, its ears and an overshoot,
/// centred on `Screen::centre_x` at the top of the screen (global top-left coordinates), moved
/// only as far as keeps the widest open shape its edge margin from the screen's sides.
pub fn window_frame(screen: &Screen) -> Rect {
    let widest = expanded_width(screen, Some(MAX_EXPANDED_WIDTH));
    let width = widest + 2.0 * (EXPANDED_EAR + OVERSHOOT_ROOM);
    let height = MAX_EXPANDED_HEIGHT + OVERSHOOT_ROOM;
    let centred = screen.frame.x + (screen.frame.width - width) / 2.0;
    let half = widest / 2.0 + SCREEN_EDGE_MARGIN;
    let (lowest, highest) = (
        screen.frame.x + half,
        screen.frame.x + screen.frame.width - half,
    );
    let x = match screen.centre_x {
        Some(centre) if lowest <= highest => centre.clamp(lowest, highest) - width / 2.0,
        _ => centred,
    };
    Rect {
        x,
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
    let radius = shape.corner_radius();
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

/// How much the closed shape grows on each side for an item.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Sides {
    pub left: f32,
    pub right: f32,
}

/// How much an item with `content` widens the closed shape. On a notch each side is as wide as
/// its own content and a side without content does not grow; a capsule holds the item inline,
/// grows only when it does not fit and stays symmetric. Clamped: longer text is truncated.
pub fn ear_side(screen: &Screen, content: EarContent) -> Sides {
    let (left, right) = (content.left.max(0.0), content.right.max(0.0));
    match screen.notch {
        Some(_) => {
            let side = |part: f32| {
                if part > 0.0 {
                    (part + EAR_PADDING + EAR_NOTCH_GAP).min(MAX_EAR_WIDTH)
                } else {
                    0.0
                }
            };
            Sides {
                left: side(left),
                right: side(right),
            }
        }
        None => {
            let inline = left + if right > 0.0 { GLYPH_GAP + right } else { 0.0 };
            let wanted = inline + 2.0 * CAPSULE_PADDING;
            let side = ((wanted - CAPSULE_WIDTH) / 2.0)
                .clamp(0.0, (MAX_CAPSULE_WIDTH - CAPSULE_WIDTH) / 2.0);
            Sides {
                left: side,
                right: side,
            }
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

/// The layout of an item when the closed shape (with `peek`) is widened by `sides`.
pub fn ear_layout(screen: &Screen, peek: f32, sides: Sides, window_width: f32) -> EarLayout {
    match screen.notch {
        Some(_) => {
            let body = Shape::peeked(screen, peek).body(window_width);
            let rect = |x: f32, side: f32| Rect {
                x,
                y: body.y,
                width: (side - EAR_PADDING - EAR_NOTCH_GAP).max(0.0),
                height: body.height,
            };
            let (left, right) = (sides.left.max(0.0), sides.right.max(0.0));
            EarLayout::Split {
                left: rect(body.x - left + EAR_PADDING, left),
                right: rect(body.x + body.width + EAR_NOTCH_GAP, right),
            }
        }
        None => {
            let body = Shape::eared(screen, peek, sides).body(window_width);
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
    pub sides: Sides,
    /// 1 while an item shows, 0 when it goes (its content fades).
    pub alpha: f32,
    /// How far the item's shape is out of a strip (see `Shape::with_item`).
    pub out: f32,
    /// Set the side and `out` at once instead of with the spring (Reduce Motion: only a
    /// cross-fade).
    pub jump: bool,
}

/// The ear motion for `wanted` (the sides of the item to show, `None` for nothing), given the
/// sides and `out` the ears head for now. With Reduce Motion the ears do not change size while
/// they fade out, and take a new size at once.
pub fn ears_target(
    wanted: Option<Sides>,
    reduce_motion: bool,
    sides_now: Sides,
    out_now: f32,
) -> EarsTarget {
    match (wanted, reduce_motion) {
        (Some(sides), jump) => EarsTarget {
            sides,
            alpha: 1.0,
            out: 1.0,
            jump,
        },
        (None, false) => EarsTarget {
            sides: Sides::default(),
            alpha: 0.0,
            out: 0.0,
            jump: false,
        },
        (None, true) => EarsTarget {
            sides: sides_now,
            alpha: 0.0,
            out: out_now,
            jump: true,
        },
    }
}

/// The closed island's pointer zone (window-local) with `peek`, and with an item of `sides`
/// and `out` (see `EarsTarget`) while one shows. On a strip it reaches from the top edge to
/// `HOVER_MARGIN` below the strip, so the pointer pressed against the edge is on it.
pub fn closed_zone(
    screen: &Screen,
    peek: f32,
    item: Option<(Sides, f32)>,
    window_width: f32,
) -> Rect {
    let (sides, out) = item.unwrap_or_default();
    pointer_zone(
        &Shape::with_item(screen, peek, sides, out),
        window_width,
        HOVER_MARGIN,
    )
}

/// What one frame paints: the strip, the black shape(s) and the content card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Paint {
    /// The visible strip (see `Screen::strip`) and its opacity; it gives way to the black
    /// shape as the island peeks or opens.
    pub strip: Option<(Rect, f32)>,
    /// With Reduce Motion the closed shape stays and the open one fades over it; with its
    /// opacity (on a strip it fades in with the peek).
    pub base: Option<(Shape, f32)>,
    pub shape: Shape,
    /// Opacity of `shape` (1 except during a Reduce Motion fade, and on a strip, where the
    /// black shape fades in as the island peeks or opens).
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
    pub ears: Sides,
    /// How far the item's shape is out of a strip now (see `Shape::with_item`).
    pub ears_out: f32,
    /// The item's opacity now: it fades in and out; with Reduce Motion the ears' shape too.
    pub ears_alpha: f32,
}

/// What to paint for `state` in a window `window_width` wide. Everything outside the result
/// stays fully transparent.
pub fn paint(screen: &Screen, window_width: f32, state: FrameState) -> Paint {
    let peek = state.peek.max(0.0);
    let closed = Shape::peeked(screen, peek);
    let open = Shape::expanded(screen, state.content_width, state.content_height);
    let strip = screen.strip();
    // On a strip the black shape exists only as far as the island peeks or opens.
    let presence = if strip {
        peek.max(state.progress).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let (base, shape, shape_alpha, opacity) = if state.reduce_motion {
        let fade = state.progress.clamp(0.0, 1.0);
        let base_alpha = if strip { peek.min(1.0) } else { 1.0 };
        (Some((closed, base_alpha)), open, fade, fade)
    } else {
        let shape = Shape::between(closed, open, state.progress);
        (
            None,
            shape,
            presence,
            content_opacity(state.progress, state.target),
        )
    };
    let strip = strip
        .then(|| (Shape::closed(screen).body(window_width), 1.0 - presence))
        .filter(|(_, alpha)| *alpha > 0.0);
    let content = (state.has_content && opacity > 0.0)
        .then(|| (content_rect(screen, &shape, window_width), opacity))
        .filter(|(rect, _)| rect.width > 0.0 && rect.height > 0.0);
    let ears_alpha = state.ears_alpha.clamp(0.0, 1.0);
    // Elsewhere an item that fits inline needs no shape of its own.
    let grown = if screen.strip() {
        // A shape barely out is the strip's size and would paint black over it.
        state.ears_out > SETTLE_DISTANCE
    } else {
        state.ears.left > 0.0 || state.ears.right > 0.0
    };
    let ears_shape_alpha = match (state.reduce_motion, grown) {
        (true, _) => ears_alpha,
        (false, true) => 1.0,
        (false, false) => 0.0,
    };
    let ears = (ears_shape_alpha > 0.0).then(|| {
        (
            Shape::with_item(screen, peek, state.ears, state.ears_out),
            ears_shape_alpha,
        )
    });
    // The item gives way while the island opens, and on a strip shows as its shape comes out.
    let out = if screen.strip() {
        state.ears_out.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let ear_opacity = ears_alpha * out * (1.0 - state.progress.clamp(0.0, 1.0));
    let ear_content = (ear_opacity > 0.0).then(|| {
        (
            ear_layout(screen, peek, state.ears, window_width),
            ear_opacity,
        )
    });
    Paint {
        strip,
        base,
        shape,
        shape_alpha,
        content,
        ears,
        ear_content,
    }
}

/// The rectangles `paint` covers (strip, item ears, shape bounds with ears, then the card), for
/// the debug dump and the tests.
pub fn painted_bounds(paint: &Paint, window_width: f32) -> Vec<Rect> {
    let mut bounds: Vec<Rect> = paint
        .strip
        .iter()
        .map(|(rect, _)| strip_edge(*rect))
        .collect();
    bounds.extend(
        paint
            .ears
            .iter()
            .chain(paint.base.iter().filter(|(_, alpha)| *alpha > 0.0))
            .map(|(shape, _)| pointer_zone(shape, window_width, 0.0)),
    );
    if paint.shape_alpha > 0.0 {
        bounds.push(pointer_zone(&paint.shape, window_width, 0.0));
    }
    bounds.extend(paint.content.map(|(rect, _)| rect));
    bounds
}

/// The black shapes of `paint` that show in the translucent look, lowest first, with their
/// opacity: those the island paints and the blur lies under.
/// The ears go when the card comes, except under a Reduce Motion fade.
pub fn black_shapes(paint: &Paint) -> Vec<(Shape, f32)> {
    paint
        .ears
        .filter(|_| paint.content.is_none() || paint.base.is_some())
        .into_iter()
        .chain(paint.base)
        .chain([(paint.shape, paint.shape_alpha)])
        .filter(|(shape, alpha)| *alpha > 0.0 && shape.height > 0.0)
        .collect()
}

/// Where the activities show on a strip `line` (see `strip_marks`).
#[derive(Debug, Clone, PartialEq)]
pub struct StripMarks {
    /// One segment per activity that just holds (keep awake), from the right end inwards.
    pub held: Vec<Rect>,
    /// What is left of the activity that runs out (a timer): a bar from the left end over the
    /// rest of the strip, `None` without one or with nothing left.
    pub left: Option<Rect>,
}

/// The marks of `held` holding activities and of one running out with `left` (0–1) on the
/// strip `line`. The segments take at most half the strip, so the bar stays readable.
pub fn strip_marks(line: Rect, held: usize, left: Option<f32>) -> StripMarks {
    let step = STRIP_MARK_WIDTH + STRIP_MARK_GAP;
    let fit = ((line.width / 2.0 + STRIP_MARK_GAP) / step)
        .floor()
        .max(0.0) as usize;
    let held: Vec<Rect> = (0..held.min(fit))
        .map(|index| Rect {
            x: line.x + line.width - STRIP_MARK_WIDTH - index as f32 * step,
            width: STRIP_MARK_WIDTH,
            ..line
        })
        .collect();
    let track = held
        .last()
        .map_or(line.width, |last| last.x - STRIP_MARK_GAP - line.x);
    let left = left
        .map(|left| {
            if left.is_nan() {
                0.0
            } else {
                left.clamp(0.0, 1.0)
            }
        })
        .map(|left| Rect {
            width: track * left,
            ..line
        })
        .filter(|bar| bar.width > 0.0);
    StripMarks { held, left }
}

/// The points of a ring's arc: clockwise from 12 o'clock over `fraction` (0–1; NaN counts as 0)
/// of the circle of `radius` around `centre`. Empty when nothing is left.
pub fn ring_arc(centre: (f32, f32), radius: f32, fraction: f32) -> Vec<(f32, f32)> {
    let fraction = if fraction.is_nan() {
        0.0
    } else {
        fraction.clamp(0.0, 1.0)
    };
    let steps = (RING_STEPS * fraction).ceil() as usize;
    if steps == 0 {
        return Vec::new();
    }
    (0..=steps)
        .map(|step| {
            let angle = std::f32::consts::TAU * fraction * step as f32 / steps as f32;
            (
                centre.0 + radius * angle.sin(),
                centre.1 - radius * angle.cos(),
            )
        })
        .collect()
}

/// One step of an outline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PathStep {
    Move(f32, f32),
    Line(f32, f32),
    /// A quadratic curve to the first point with the second as control point.
    Quad((f32, f32), (f32, f32)),
    /// A clockwise quarter circle of the radius to the point.
    Arc((f32, f32), f32),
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
            centre_x: None,
            over_foreign_content: false,
            strip_thickness: DEFAULT_STRIP_THICKNESS as f32,
        }
    }

    fn plain() -> Screen {
        Screen {
            notch: None,
            menu_bar_height: 24.0,
            ..notched()
        }
    }

    /// A desktop panel 32 points tall over a screen without a notch.
    fn panel() -> Screen {
        Screen {
            menu_bar_height: 32.0,
            over_foreign_content: true,
            ..plain()
        }
    }

    fn sized(screen: Screen, width: f32) -> Screen {
        Screen {
            frame: Rect {
                width,
                ..screen.frame
            },
            ..screen
        }
    }

    #[test]
    fn only_a_screen_over_foreign_content_without_a_notch_gets_a_strip() {
        assert!(panel().strip());
        assert!(!plain().strip(), "the menu bar keeps its capsule");
        assert!(!notched().strip());
        let notched_panel = Screen {
            over_foreign_content: true,
            ..notched()
        };
        assert!(!notched_panel.strip(), "a notch hides the island anyway");
        assert_eq!(Shape::closed(&notched_panel), Shape::closed(&notched()));
    }

    #[test]
    fn an_open_strip_has_no_shoulders_and_its_zone_is_the_body() {
        let open = Shape::expanded(&panel(), EXPANDED_WIDTH, 300.0);
        assert_eq!(open.ear, 0.0);
        let zone = pointer_zone(&open, 600.0, 0.0);
        assert_eq!((zone.x, zone.width), (open.body(600.0).x, open.width));
        for screen in [notched(), plain()] {
            assert_eq!(
                Shape::expanded(&screen, EXPANDED_WIDTH, 300.0).ear,
                EXPANDED_EAR
            );
        }
    }

    #[test]
    fn only_a_strip_on_windows_rounds_the_open_card_by_eight() {
        assert_eq!(expanded_radius(true, true), WINDOWS_STRIP_RADIUS);
        assert_eq!(expanded_radius(true, false), EXPANDED_RADIUS);
        assert_eq!(expanded_radius(false, true), EXPANDED_RADIUS);
        assert_eq!(expanded_radius(false, false), EXPANDED_RADIUS);
    }

    #[test]
    fn the_strip_is_thin_flush_with_the_top_and_centred_on_any_width() {
        for width in [400.0, 1280.0, 3840.0] {
            let screen = Screen {
                frame: Rect {
                    x: 1920.0,
                    ..sized(panel(), width).frame
                },
                ..panel()
            };
            let shape = Shape::closed(&screen);
            let strip_width = screen.strip_width();
            assert_eq!((shape.top, shape.width), (0.0, strip_width), "{width}");
            assert_eq!(shape.height, screen.strip_thickness);
            assert_eq!(shape.ear, 0.0);
            let window = window_frame(&screen);
            let body = shape.body(window.width);
            assert!(body.x >= 0.0 && body.x + body.width <= window.width);
            assert_eq!(
                window.x + body.x,
                1920.0 + (width - strip_width) / 2.0,
                "centred on the screen {width}"
            );
        }
        assert!(
            MAX_STRIP_THICKNESS as f32 + STRIP_EDGE < panel().menu_bar_height / 4.0,
            "leaves the panel visible"
        );
    }

    #[test]
    fn the_strip_follows_the_chosen_thickness_and_gets_a_dark_edge_outside_it() {
        for choice in STRIP_THICKNESS_CHOICES {
            let thickness = clamp_strip_thickness(choice);
            let screen = Screen {
                strip_thickness: thickness,
                ..panel()
            };
            let shape = Shape::closed(&screen);
            assert_eq!(shape.height, thickness);
            assert_eq!(shape.bottom_radius, thickness / 2.0);
            let line = shape.body(window_frame(&screen).width);
            let edge = strip_edge(line);
            assert_eq!(edge.x, line.x - STRIP_EDGE);
            assert_eq!(edge.width, line.width + 2.0 * STRIP_EDGE);
            assert_eq!((edge.y, edge.height), (0.0, thickness + STRIP_EDGE));
            let width = window_frame(&screen).width;
            let zone = pointer_zone(&shape, width, HOVER_MARGIN);
            for (x, y) in [
                (edge.x, edge.y),
                (edge.x + edge.width, edge.y),
                (edge.x, edge.y + edge.height),
                (edge.x + edge.width, edge.y + edge.height),
            ] {
                assert!(zone.contains(x, y), "the edge is on the zone: {x}, {y}");
            }
            assert_eq!(zone.height, thickness + 2.0 * HOVER_MARGIN + shape.top);
        }
    }

    #[test]
    fn the_painted_strip_and_its_edge_are_centred_on_the_window_for_every_thickness() {
        for choice in STRIP_THICKNESS_CHOICES {
            for width in [1024.0, 1920.0, 3440.0] {
                let screen = Screen {
                    strip_thickness: clamp_strip_thickness(choice),
                    ..sized(panel(), width)
                };
                let window = window_frame(&screen);
                let painted = paint(&screen, window.width, state(0.0, 0.0, false));
                let (fill, _) = painted.strip.expect("the closed strip");
                let edge = strip_edge(fill);
                let centre = |rect: Rect| window.x + rect.x + rect.width / 2.0;
                assert_eq!(centre(fill), width / 2.0, "fill {choice} pt on {width}");
                assert_eq!(centre(edge), width / 2.0, "edge {choice} pt on {width}");
                assert_eq!(fill.height, choice as f32);
                assert_eq!(
                    painted_bounds(&painted, window.width),
                    [edge],
                    "the bounds are the painted edge"
                );
            }
        }
    }

    #[test]
    fn the_strip_is_a_share_of_the_screen_width_between_the_bounds() {
        for (screen_width, strip) in [
            (1024.0, 180.0),
            (1920.0, 230.0),
            (2560.0, 307.0),
            (3440.0, 320.0),
            (7680.0, 320.0),
        ] {
            assert_eq!(sized(panel(), screen_width).strip_width(), strip);
        }
        for narrow in [150.0, 1.0, 0.0, -5.0] {
            let screen = sized(panel(), narrow);
            let width = screen.strip_width();
            assert!(
                width >= 0.0 && width <= narrow.max(0.0),
                "{narrow}: {width}"
            );
            let _ = Shape::closed(&screen);
            let _ = window_frame(&screen);
        }
    }

    #[test]
    fn the_strips_widening_leaves_the_notch_and_the_capsule_alone() {
        for width in [1024.0, 2560.0, 3840.0] {
            let wide = Shape::closed(&sized(notched(), width));
            assert_eq!(
                (wide.width, wide.height),
                (185.0, 32.0),
                "the notch's own size"
            );
            assert_eq!(Shape::closed(&sized(plain(), width)).width, CAPSULE_WIDTH);
        }
    }

    /// Where every shape's centre lands on the screen (global x).
    fn shape_centres(screen: &Screen) -> Vec<f32> {
        let window = window_frame(screen);
        let expanded = Shape::expanded(screen, MAX_EXPANDED_WIDTH, 200.0);
        let shapes = [
            Shape::closed(screen),
            Shape::eared(screen, 1.0, Sides::default()),
            expanded,
        ];
        let mut centres: Vec<f32> = shapes
            .iter()
            .map(|shape| {
                let body = shape.body(window.width);
                window.x + body.x + body.width / 2.0
            })
            .collect();
        let zone = pointer_zone(&expanded, window.width, CLOSE_MARGIN);
        centres.push(window.x + zone.x + zone.width / 2.0);
        centres.push(window.x + window.width / 2.0);
        centres
    }

    fn centred_on(x: f32) -> Screen {
        Screen {
            centre_x: Some(x),
            ..panel()
        }
    }

    #[test]
    fn every_shape_the_window_and_its_zone_follow_the_work_area_centre() {
        // 1728 wide; a 67-point dock on the left, on the right, none.
        for centre in [67.0 + (1728.0 - 67.0) / 2.0, (1728.0 - 67.0) / 2.0, 864.0] {
            for at in shape_centres(&centred_on(centre)) {
                assert_eq!(at, centre);
            }
        }
    }

    #[test]
    fn without_a_centre_the_shapes_stay_on_the_screen_centre_to_the_bit() {
        for screen in [notched(), plain(), panel()] {
            let before = Rect {
                x: screen.frame.x
                    + (screen.frame.width
                        - (MAX_EXPANDED_WIDTH + 2.0 * (EXPANDED_EAR + OVERSHOOT_ROOM)))
                        / 2.0,
                y: screen.frame.y,
                width: MAX_EXPANDED_WIDTH + 2.0 * (EXPANDED_EAR + OVERSHOOT_ROOM),
                height: MAX_EXPANDED_HEIGHT + OVERSHOOT_ROOM,
            };
            assert_eq!(window_frame(&screen), before);
            for at in shape_centres(&screen) {
                assert_eq!(at, 864.0);
            }
        }
    }

    #[test]
    fn a_centre_on_a_screen_away_from_the_origin_is_global() {
        let screen = Screen {
            frame: Rect {
                x: 1920.0,
                y: 100.0,
                ..panel().frame
            },
            centre_x: Some(1920.0 + 900.0),
            ..panel()
        };
        assert_eq!(window_frame(&screen).y, 100.0);
        for at in shape_centres(&screen) {
            assert_eq!(at, 2820.0);
        }
    }

    #[test]
    fn a_centre_near_an_edge_stops_where_the_open_island_keeps_its_margin() {
        let half = MAX_EXPANDED_WIDTH / 2.0 + SCREEN_EDGE_MARGIN;
        for (asked, kept) in [
            (100.0, half),
            (-50.0, half),
            (1700.0, 1728.0 - half),
            (5000.0, 1728.0 - half),
            (half, half),
        ] {
            let screen = centred_on(asked);
            let window = window_frame(&screen);
            let body = Shape::expanded(&screen, MAX_EXPANDED_WIDTH, 200.0).body(window.width);
            assert_eq!(window.x + window.width / 2.0, kept, "{asked}");
            assert_eq!(
                window.x + body.x,
                kept - MAX_EXPANDED_WIDTH / 2.0,
                "{asked}"
            );
            assert!(window.x + body.x - EXPANDED_EAR >= 0.0, "{asked}");
            assert!(
                window.x + body.x + body.width + EXPANDED_EAR <= 1728.0,
                "{asked}"
            );
        }
    }

    #[test]
    fn on_a_narrow_screen_a_moved_centre_falls_back_to_the_screen_centre() {
        // The open island fills the screen but its margins: no room to move.
        let fits = sized(centred_on(150.0), 500.0);
        assert_eq!(window_frame(&fits), window_frame(&sized(panel(), 500.0)));
        // Narrower than the smallest open island: centred as before.
        let tiny = sized(centred_on(50.0), 300.0);
        assert_eq!(window_frame(&tiny), window_frame(&sized(panel(), 300.0)));
        let window = window_frame(&tiny);
        assert_eq!(window.x + window.width / 2.0, 150.0);
    }

    #[test]
    fn the_strips_zone_holds_the_strip_and_the_top_edge_and_little_of_the_panel() {
        let screen = panel();
        let width = window_frame(&screen).width;
        let zone = closed_zone(&screen, 0.0, None, width);
        let strip = Shape::closed(&screen).body(width);
        let corners = [
            (strip.x, 0.0),
            (strip.x + strip.width, 0.0),
            (strip.x, strip.height),
            (strip.x + strip.width, strip.height),
        ];
        for (x, y) in corners {
            assert!(zone.contains(x, y), "the visible strip: {x}, {y}");
        }
        let centre = width / 2.0;
        assert!(zone.contains(centre, 0.0), "pressed against the top edge");
        let bottom = screen.strip_thickness + HOVER_MARGIN;
        assert!(zone.contains(centre, bottom), "at its bottom");
        assert!(
            !zone.contains(centre, bottom + 0.5),
            "just below: the panel"
        );
        assert!(zone.y + zone.height <= screen.menu_bar_height / 4.0);
        assert!(
            !zone.contains(strip.x - HOVER_MARGIN - 0.5, 0.0),
            "beside it"
        );
        assert!(zone.contains(strip.x - HOVER_MARGIN, 0.0));
    }

    #[test]
    fn closed_on_a_strip_paints_only_the_strip_and_the_black_shape_comes_with_the_peek() {
        let screen = panel();
        let width = window_frame(&screen).width;
        let line = Shape::closed(&screen).body(width);
        for reduce_motion in [false, true] {
            let closed = paint(&screen, width, state(0.0, 0.0, reduce_motion));
            assert_eq!(closed.strip, Some((line, 1.0)), "{reduce_motion}");
            assert_eq!(
                painted_bounds(&closed, width),
                [strip_edge(line)],
                "the strip with its edge, nothing black"
            );
        }
        let wide = sized(panel(), 3440.0);
        let wide_width = window_frame(&wide).width;
        let wide_line = Shape::closed(&wide).body(wide_width);
        assert_eq!(wide_line.width, 320.0);
        let closed = paint(&wide, wide_width, state(0.0, 0.0, false));
        assert_eq!(closed.strip, Some((wide_line, 1.0)));
        assert!(
            closed_zone(&wide, 0.0, None, wide_width).width
                >= closed_zone(&screen, 0.0, None, width).width,
            "the zone never gets narrower than on a small screen"
        );
        let half = paint(
            &screen,
            width,
            FrameState {
                peek: 0.5,
                ..state(0.0, 0.0, false)
            },
        );
        assert_eq!(half.strip.map(|(_, alpha)| alpha), Some(0.5));
        assert_eq!(half.shape_alpha, 0.5);
        let peeked = paint(
            &screen,
            width,
            FrameState {
                peek: 1.0,
                ..state(0.0, 0.0, false)
            },
        );
        assert_eq!(peeked.strip, None, "fully peeked: only the black tab");
        assert_eq!(peeked.shape, Shape::peeked(&screen, 1.0));
        assert_eq!(peeked.shape_alpha, 1.0);
        for progress in [1.0, 1.04] {
            let open = paint(&screen, width, state(progress, 1.0, false));
            assert_eq!(open.strip, None);
            assert_eq!(open.shape_alpha, 1.0, "an overshoot stays opaque");
        }
        let fading = paint(&screen, width, state(0.5, 1.0, true));
        assert_eq!(fading.base.map(|(_, alpha)| alpha), Some(0.0));
        assert_eq!(fading.strip.map(|(_, alpha)| alpha), Some(0.5));
    }

    #[test]
    fn a_notice_on_a_strip_comes_out_as_the_capsule_and_goes_back_in() {
        let screen = panel();
        let width = window_frame(&screen).width;
        let side = 10.0;
        let at = |out: f32, alpha: f32| {
            paint(
                &screen,
                width,
                FrameState {
                    ears_out: out,
                    ..ears(state(0.0, 0.0, false), both(side), alpha)
                },
            )
        };
        let inside = at(0.0, 0.0);
        assert!(inside.ears.is_none() && inside.ear_content.is_none());
        let half = at(0.5, 1.0);
        let (shape, alpha) = half.ears.expect("coming out");
        assert_eq!(alpha, 1.0);
        let capsule = Shape::eared(&screen, 0.0, both(side));
        assert_eq!(shape, Shape::between(Shape::closed(&screen), capsule, 0.5));
        assert_eq!(half.ear_content.map(|(_, opacity)| opacity), Some(0.5));
        let out = at(1.0, 1.0);
        assert_eq!(out.ears.map(|(shape, _)| shape), Some(capsule));
        assert_eq!(capsule.top, CAPSULE_INSET / 2.0);
        assert_eq!(capsule.height, 32.0 - CAPSULE_INSET, "the capsule's size");
        assert_eq!(capsule.width, CAPSULE_WIDTH + 2.0 * side);
        let EarLayout::Inline(row) = out.ear_content.expect("shown").0 else {
            panic!("inline in the capsule");
        };
        assert_eq!(row.y, capsule.top);
        assert_eq!(
            out.strip.map(|(_, alpha)| alpha),
            Some(1.0),
            "the strip stays"
        );
        let zone = closed_zone(&screen, 0.0, Some((both(side), 1.0)), width);
        assert_eq!(zone, pointer_zone(&capsule, width, HOVER_MARGIN));
        let gone = closed_zone(&screen, 0.0, None, width);
        assert_eq!(
            gone,
            pointer_zone(&Shape::closed(&screen), width, HOVER_MARGIN)
        );
        let retracting = at(0.3, 0.0);
        assert!(retracting.ears.is_some(), "the shape springs back in");
        assert!(retracting.ear_content.is_none(), "its content is gone");
        let back = at(-0.02, 0.0);
        assert!(back.ears.is_none(), "an undershoot is no shape");
        let residue = at(1e-4, 0.0);
        assert!(residue.ears.is_none(), "a spring's residue paints no shape");
        assert!(residue.ear_content.is_none());
        assert_eq!(residue.strip.map(|(_, alpha)| alpha), Some(1.0));
        let just_out = at(SETTLE_DISTANCE * 2.0, 1.0);
        assert!(
            just_out.ears.is_some(),
            "past the settle distance it is out"
        );
        let fading = FrameState {
            ears_out: 1.0,
            ..ears(state(0.0, 0.0, true), both(side), 0.5)
        };
        let reduced = paint(&screen, width, fading);
        assert_eq!(
            reduced.ears,
            Some((capsule, 0.5)),
            "Reduce Motion: out at once, only a fade"
        );
    }

    #[test]
    fn elsewhere_the_item_shape_ignores_out() {
        for screen in [notched(), plain()] {
            let width = window_frame(&screen).width;
            for out in [0.0, 0.5, 1.0] {
                assert_eq!(
                    Shape::with_item(&screen, 0.0, both(20.0), out),
                    Shape::eared(&screen, 0.0, both(20.0))
                );
            }
            assert_eq!(
                closed_zone(&screen, 1.0, None, width),
                pointer_zone(
                    &Shape::eared(&screen, 1.0, Sides::default()),
                    width,
                    HOVER_MARGIN
                )
            );
            let frame = paint(
                &screen,
                width,
                FrameState {
                    ears_out: 0.0,
                    ..ears(state(0.0, 0.0, false), both(20.0), 1.0)
                },
            );
            assert!(frame.strip.is_none());
            assert_eq!(frame.ear_content.map(|(_, opacity)| opacity), Some(1.0));
        }
    }

    fn line() -> Rect {
        Rect {
            x: 100.0,
            y: 0.0,
            width: MIN_STRIP_WIDTH,
            height: DEFAULT_STRIP_THICKNESS as f32,
        }
    }

    #[test]
    fn a_timer_is_a_bar_of_its_time_left_over_the_whole_strip() {
        assert_eq!(
            strip_marks(line(), 0, None),
            StripMarks {
                held: Vec::new(),
                left: None
            }
        );
        let bar = |left: f32| strip_marks(line(), 0, Some(left)).left;
        assert_eq!(bar(1.0), Some(line()), "just started: the whole strip");
        assert_eq!(
            bar(0.25),
            Some(Rect {
                width: MIN_STRIP_WIDTH / 4.0,
                ..line()
            }),
            "from the left end"
        );
        assert_eq!(bar(0.0), None, "nothing left");
        assert_eq!(bar(f32::NAN), None);
        assert_eq!(bar(1.5), Some(line()), "clamped");
    }

    #[test]
    fn keep_awake_is_a_segment_at_the_right_end_beside_the_timer() {
        let only = strip_marks(line(), 1, None);
        let segment = Rect {
            x: 100.0 + MIN_STRIP_WIDTH - STRIP_MARK_WIDTH,
            width: STRIP_MARK_WIDTH,
            ..line()
        };
        assert_eq!(only.held, [segment]);
        let both = strip_marks(line(), 1, Some(1.0));
        assert_eq!(both.held, [segment]);
        let bar = both.left.expect("a bar");
        assert_eq!(bar.x, 100.0);
        assert_eq!(
            bar.x + bar.width,
            segment.x - STRIP_MARK_GAP,
            "a gap keeps both readable"
        );
        let half = strip_marks(line(), 1, Some(0.5)).left.expect("a bar");
        assert_eq!(half.width, bar.width / 2.0);
    }

    #[test]
    fn segments_take_at_most_half_the_strip() {
        let many = strip_marks(line(), 50, Some(1.0));
        let fit = ((MIN_STRIP_WIDTH / 2.0 + STRIP_MARK_GAP) / (STRIP_MARK_WIDTH + STRIP_MARK_GAP))
            .floor() as usize;
        assert_eq!(many.held.len(), fit);
        let leftmost = many.held.last().expect("segments");
        assert!(
            leftmost.x >= line().x + MIN_STRIP_WIDTH / 2.0,
            "{leftmost:?}"
        );
        let bar = many.left.expect("a bar");
        assert!(bar.width >= MIN_STRIP_WIDTH / 2.0 - STRIP_MARK_GAP);
        for pair in many.held.windows(2) {
            assert_eq!(pair[0].x - (pair[1].x + pair[1].width), STRIP_MARK_GAP);
        }
        let narrow = Rect {
            width: STRIP_MARK_WIDTH,
            ..line()
        };
        assert!(strip_marks(narrow, 1, None).held.is_empty(), "no room");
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
    fn a_strip_without_a_panel_above_it_gets_a_band_that_holds_a_notice() {
        let bottom_taskbar = Screen {
            menu_bar_height: 0.0,
            ..panel()
        };
        assert!(bottom_taskbar.strip());
        assert_eq!(bottom_taskbar.band(), STRIP_BAND);
        let capsule = Shape::capsule(&bottom_taskbar);
        assert_eq!(capsule.height, STRIP_BAND - CAPSULE_INSET);
        assert!(capsule.height >= GLYPH_SIZE + 8.0, "glyph and padding fit");
        assert_eq!(top_clearance(&bottom_taskbar), STRIP_BAND);
        let window = window_frame(&bottom_taskbar);
        let shape = Shape::expanded(&bottom_taskbar, EXPANDED_WIDTH, 300.0);
        let zone = pointer_zone(&shape, window.width, CLOSE_MARGIN);
        let centre = window.width / 2.0;
        let at = |y: f32| press_place(&bottom_taskbar, &zone, centre, y);
        assert_eq!(at(0.0), Place::Top);
        assert_eq!(at(STRIP_BAND - 0.5), Place::Top);
        assert_eq!(at(STRIP_BAND), Place::Content);
    }

    #[test]
    fn the_band_is_the_bars_own_height_wherever_there_is_one_to_measure() {
        for height in [16.0, 24.0, 25.6, 32.0, 48.0] {
            let top_taskbar = Screen {
                menu_bar_height: height,
                ..panel()
            };
            assert_eq!(top_taskbar.band(), height);
            assert_eq!(
                Shape::capsule(&top_taskbar).height,
                (height - CAPSULE_INSET).max(8.0)
            );
            assert_eq!(top_clearance(&top_taskbar), height);
        }
        let hidden_bar = Screen {
            menu_bar_height: 0.0,
            ..plain()
        };
        assert_eq!(hidden_bar.band(), 0.0, "a capsule's bar stays as measured");
        assert_eq!(Shape::capsule(&hidden_bar).height, 8.0);
        assert_eq!(top_clearance(&hidden_bar), 0.0);
        let notch = notched();
        assert_eq!(top_clearance(&notch), 32.0);
        assert_eq!(top_clearance(&plain()), 24.0);
        assert_eq!(Shape::capsule(&plain()).height, 24.0 - CAPSULE_INSET);
    }

    #[test]
    fn the_strip_rule_is_one_function() {
        assert!(is_strip(false, true));
        assert!(!is_strip(true, true) && !is_strip(false, false) && !is_strip(true, false));
        for (notch, over) in [(false, false), (false, true), (true, false), (true, true)] {
            let screen = Screen {
                notch: notch.then_some((185.0, 32.0)),
                over_foreign_content: over,
                ..plain()
            };
            assert_eq!(screen.strip(), is_strip(notch, over));
        }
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
            32.0 + middle,
            "the notch's band and exactly the content"
        );
        assert_eq!(
            expanded_height(&plain(), middle),
            24.0 + middle,
            "the menu bar's band"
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
    fn the_card_fills_the_open_shape_below_the_top_band() {
        for (screen, band) in [(notched(), 32.0), (plain(), 24.0)] {
            let window = window_frame(&screen);
            for (width, height) in [
                (MIN_EXPANDED_WIDTH, 100.0),
                (EXPANDED_WIDTH, 300.0),
                (MAX_EXPANDED_WIDTH, 500.0),
            ] {
                let shape = Shape::expanded(&screen, width, height);
                let content = content_rect(&screen, &shape, window.width);
                let body = shape.body(window.width);
                assert_eq!(content.y, body.y + band, "the top band is the clearance");
                assert_eq!(content.x, body.x, "left edge");
                assert_eq!(content.x + content.width, body.x + body.width, "right edge");
                assert_eq!(content.y + content.height, body.y + body.height, "bottom");
                assert_eq!(content.width, width, "the shape is as wide as the card");
                assert_eq!(content.height, height, "exactly the content");
            }
            let closed = content_rect(&screen, &Shape::closed(&screen), window.width);
            assert_eq!(closed.height, 0.0, "nothing fits when closed");
        }
    }

    #[test]
    fn the_card_follows_the_shape_s_bottom_corners_and_rounds_its_top() {
        let screen = notched();
        let window = window_frame(&screen);
        let shape = Shape::expanded(&screen, EXPANDED_WIDTH, 300.0);
        let content = content_rect(&screen, &shape, window.width);
        let card = card_outline(content, &shape, 9.0);
        let edge = outline(&shape, window.width);
        assert_eq!(
            &card[4..],
            &edge[3..7],
            "the same bottom corners as the shape"
        );
        let (left, right) = (content.x, content.x + content.width);
        assert_eq!(card[0], PathStep::Move(left, content.y + 9.0));
        assert_eq!(card[1], PathStep::Arc((left + 9.0, content.y), 9.0));
        assert_eq!(card[3], PathStep::Arc((right, content.y + 9.0), 9.0));
        // Early in an opening the card is short: no corner passes its middle.
        let short = Rect {
            height: 10.0,
            ..content
        };
        let card = card_outline(short, &shape, 9.0);
        assert_eq!(card[0], PathStep::Move(left, short.y + 5.0));
        assert_eq!(card[4], PathStep::Line(right, short.y + 5.0));
    }

    #[test]
    fn a_card_without_a_top_radius_has_square_top_corners() {
        let screen = notched();
        let window = window_frame(&screen);
        let shape = Shape::expanded(&screen, EXPANDED_WIDTH, 300.0);
        let content = content_rect(&screen, &shape, window.width);
        let card = card_outline(content, &shape, 0.0);
        let (left, right) = (content.x, content.x + content.width);
        assert_eq!(card[0], PathStep::Move(left, content.y));
        assert_eq!(card[1], PathStep::Line(left, content.y));
        assert_eq!(card[2], PathStep::Line(right, content.y));
        assert_eq!(card[3], PathStep::Line(right, content.y));
        assert!(!card.iter().any(|s| matches!(s, PathStep::Arc(..))));
    }

    #[test]
    fn the_card_edge_runs_inside_the_card_along_its_sides_and_bottom() {
        for screen in [notched(), plain()] {
            let window = window_frame(&screen);
            for (width, height) in [
                (MIN_EXPANDED_WIDTH, 100.0),
                (EXPANDED_WIDTH, 300.0),
                (MAX_EXPANDED_WIDTH, 500.0),
            ] {
                let shape = Shape::expanded(&screen, width, height);
                let card = content_rect(&screen, &shape, window.width);
                let body = shape.body(window.width);
                let (left, right) = (body.x + 0.5, body.x + body.width - 0.5);
                let bottom = body.y + body.height - 0.5;
                let r = shape.corner_radius();
                let edge = card_edge(card, &shape, 9.0, 1.0);
                // A 1 px line half a pixel in: its outer side lies on the shell's left, bottom
                // and right edges, its inner side on the card.
                assert_eq!(
                    edge,
                    vec![
                        PathStep::Move(left, card.y + 9.0),
                        PathStep::Line(left, body.y + body.height - r),
                        PathStep::Quad((body.x + r, bottom), (left, bottom)),
                        PathStep::Line(body.x + body.width - r, bottom),
                        PathStep::Quad((right, body.y + body.height - r), (right, bottom)),
                        PathStep::Line(right, card.y + 9.0),
                    ]
                );
                // The bottom corners span the same points as the shell's, moved in by half the
                // line on the side each one ends at.
                let shell = outline(&shape, window.width);
                let PathStep::Quad((sx, sy), _) = shell[4] else {
                    panic!("the shell's bottom right corner is a curve")
                };
                assert_eq!((sx, sy - 0.5), (body.x + body.width - r, bottom));
                let PathStep::Quad((sx, sy), _) = shell[6] else {
                    panic!("the shell's bottom left corner is a curve")
                };
                assert_eq!((sx + 0.5, sy), (left, body.y + body.height - r));
                // Never above where the top corners begin: the band keeps its look.
                assert!(edge.iter().all(|step| match *step {
                    PathStep::Move(_, y) | PathStep::Line(_, y) => y >= card.y + 9.0,
                    PathStep::Quad((_, y), (_, cy)) => y >= card.y && cy >= card.y,
                    PathStep::Arc(..) => false,
                }));
            }
        }
    }

    #[test]
    fn a_short_card_s_edge_meets_its_shortened_corners_and_a_closed_one_has_none() {
        let screen = notched();
        let window = window_frame(&screen);
        let shape = Shape::expanded(&screen, EXPANDED_WIDTH, 300.0);
        let content = content_rect(&screen, &shape, window.width);
        let short = Rect {
            height: 10.0,
            ..content
        };
        let edge = card_edge(short, &shape, 9.0, 1.0);
        assert_eq!(edge[0], PathStep::Move(short.x + 0.5, short.y + 5.0));
        assert_eq!(edge[1], PathStep::Line(short.x + 0.5, short.y + 5.0));
        // One pixel tall or less is all line: nothing is drawn.
        for height in [0.0, 0.5, 1.0] {
            assert!(card_edge(Rect { height, ..content }, &shape, 9.0, 1.0).is_empty());
        }
        assert!(
            card_edge(
                Rect {
                    width: 2.0,
                    ..content
                },
                &shape,
                9.0,
                1.0
            )
            .is_empty()
        );
        let closed = content_rect(&screen, &Shape::closed(&screen), window.width);
        assert!(card_edge(closed, &Shape::closed(&screen), 9.0, 1.0).is_empty());
        assert!(
            paint(&screen, window.width, state(0.0, 0.0, false))
                .content
                .is_none(),
            "a closed island has no card to edge"
        );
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
            ears: Sides::default(),
            ears_out: 0.0,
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
        assert_eq!(half.base, Some((Shape::closed(&screen), 1.0)));
        assert_eq!(half.shape_alpha, 0.5);
        assert_eq!(half.content.map(|(_, opacity)| opacity), Some(0.5));
    }

    #[test]
    fn black_shapes_are_the_visible_ones() {
        let width = window_frame(&notched()).width;
        let count = |screen: &Screen, state| black_shapes(&paint(screen, width, state)).len();
        let notched = notched();
        for reduce_motion in [false, true] {
            assert_eq!(count(&notched, state(0.0, 0.0, reduce_motion)), 1, "closed");
            let item = ears(state(0.0, 0.0, reduce_motion), both(40.0), 1.0);
            assert_eq!(count(&notched, item), 2, "with an item");
        }
        assert_eq!(
            count(&notched, state(0.5, 1.0, false)),
            1,
            "one shape grows"
        );
        let fading = paint(&notched, width, state(0.5, 1.0, true));
        assert_eq!(
            black_shapes(&fading),
            [(Shape::closed(&notched), 1.0), (fading.shape, 0.5)]
        );
        let opening = |reduce_motion| ears(state(0.9, 1.0, reduce_motion), both(40.0), 1.0);
        assert_eq!(count(&notched, opening(false)), 1, "the card took the ears");
        assert_eq!(count(&notched, opening(true)), 3);
        let strip = Screen {
            notch: None,
            over_foreign_content: true,
            ..notched
        };
        assert!(strip.strip());
        assert_eq!(count(&strip, state(0.0, 0.0, false)), 0, "only the strip");
        assert_eq!(count(&strip, state(1.0, 1.0, false)), 1);
    }

    fn both(side: f32) -> Sides {
        Sides {
            left: side,
            right: side,
        }
    }

    fn ears(state: FrameState, sides: Sides, alpha: f32) -> FrameState {
        FrameState {
            ears: sides,
            ears_out: alpha,
            ears_alpha: alpha,
            ..state
        }
    }

    const ICON_ONLY: EarContent = EarContent {
        left: GLYPH_SIZE,
        right: 0.0,
    };

    #[test]
    fn ears_on_a_notch_are_as_wide_as_their_own_content_and_stop_at_the_maximum() {
        let screen = notched();
        let extra = EAR_PADDING + EAR_NOTCH_GAP;
        let sides = |left: f32, right: f32| ear_side(&screen, EarContent { left, right });
        assert_eq!(
            ear_side(&screen, ICON_ONLY),
            Sides {
                left: GLYPH_SIZE + extra,
                right: 0.0
            },
            "nothing on the right: no ear there"
        );
        assert_eq!(
            sides(30.0, 50.0),
            Sides {
                left: 30.0 + extra,
                right: 50.0 + extra
            }
        );
        assert_eq!(
            sides(0.0, 50.0),
            Sides {
                left: 0.0,
                right: 50.0 + extra
            }
        );
        let at_most = MAX_EAR_WIDTH - extra;
        assert_eq!(sides(at_most, 0.0).left, MAX_EAR_WIDTH, "the maximum");
        assert_eq!(sides(at_most + 1.0, 0.0).left, MAX_EAR_WIDTH, "clamped");
        assert_eq!(sides(-5.0, -5.0), Sides::default());
    }

    #[test]
    fn a_one_sided_item_shifts_the_body_and_keeps_the_notch_edge_on_its_side() {
        let screen = notched();
        let width = window_frame(&screen).width;
        let notch = Shape::closed(&screen).body(width);
        let sides = ear_side(&screen, ICON_ONLY);
        let shape = Shape::eared(&screen, 0.0, sides);
        assert_eq!(shape.shift, -sides.left / 2.0);
        let body = shape.body(width);
        assert_eq!(body.width, notch.width + sides.left);
        assert_eq!(
            body.x + body.width,
            notch.x + notch.width,
            "right edges meet"
        );
        assert_eq!(body.x, notch.x - sides.left);
        let zone = pointer_zone(&shape, width, 0.0);
        assert_eq!(zone.x, body.x - shape.ear, "the concave corner stays");
        assert_eq!(zone.x + zone.width, body.x + body.width + shape.ear);
        let EarLayout::Split { left, right } = ear_layout(&screen, 0.0, sides, width) else {
            panic!("a notch splits");
        };
        assert_eq!(left.x, body.x + EAR_PADDING);
        assert_eq!(right.width, 0.0);
        let half = Shape::between(Shape::closed(&screen), shape, 0.5);
        assert_eq!(half.shift, shape.shift / 2.0);
        let frame = paint(&screen, width, ears(state(0.0, 0.0, false), sides, 1.0));
        assert_eq!(frame.ears.map(|(shape, _)| shape), Some(shape));
    }

    #[test]
    fn a_capsule_stays_centred_with_a_wide_item() {
        let screen = plain();
        let sides = ear_side(
            &screen,
            EarContent {
                left: 100.0,
                right: 40.0,
            },
        );
        assert_eq!(sides.left, sides.right);
        assert_eq!(Shape::eared(&screen, 0.0, sides).shift, 0.0);
    }

    #[test]
    fn a_capsule_grows_only_when_the_inline_item_does_not_fit() {
        let screen = plain();
        assert_eq!(
            ear_side(&screen, ICON_ONLY),
            both(0.0),
            "an icon fits inside"
        );
        let room = CAPSULE_WIDTH - 2.0 * CAPSULE_PADDING;
        let exactly = EarContent {
            left: room - GLYPH_GAP - METER_WIDTH,
            right: METER_WIDTH,
        };
        assert_eq!(ear_side(&screen, exactly), both(0.0), "exactly fits");
        let one_more = EarContent {
            left: exactly.left + 2.0,
            right: METER_WIDTH,
        };
        assert_eq!(ear_side(&screen, one_more), both(1.0));
        let huge = EarContent {
            left: 10_000.0,
            right: 0.0,
        };
        assert_eq!(
            CAPSULE_WIDTH + 2.0 * ear_side(&screen, huge).left,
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
        let side = both(60.0);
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
        let EarLayout::Split { left, .. } = ear_layout(&screen, 0.0, both(3.0), width) else {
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
        let EarLayout::Inline(rect) = ear_layout(&screen, 0.0, both(10.0), width) else {
            panic!("a capsule is inline");
        };
        let body = Shape::eared(&screen, 0.0, both(10.0)).body(width);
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
        let frame = paint(
            &screen,
            width,
            ears(state(0.0, 0.0, false), both(20.0), 0.0),
        );
        assert_eq!(frame.ears.map(|(_, alpha)| alpha), Some(1.0), "solid black");
        assert!(frame.ear_content.is_none(), "the content is gone");
    }

    #[test]
    fn the_item_gives_way_while_the_island_opens() {
        let screen = notched();
        let width = window_frame(&screen).width;
        let half = paint(
            &screen,
            width,
            ears(state(0.5, 1.0, false), both(40.0), 1.0),
        );
        assert_eq!(half.ear_content.map(|(_, opacity)| opacity), Some(0.5));
        let open = paint(
            &screen,
            width,
            ears(state(1.0, 1.0, false), both(40.0), 1.0),
        );
        assert!(open.ear_content.is_none());
        let over = paint(
            &screen,
            width,
            ears(state(1.04, 1.0, false), both(40.0), 1.0),
        );
        assert!(
            over.ear_content.is_none(),
            "an overshoot never gives a negative opacity"
        );
    }

    #[test]
    fn reduce_motion_fades_the_ears_shape_with_the_item() {
        let screen = notched();
        let width = window_frame(&screen).width;
        let half = paint(&screen, width, ears(state(0.0, 0.0, true), both(40.0), 0.5));
        assert_eq!(half.ears.map(|(_, alpha)| alpha), Some(0.5));
        assert_eq!(half.ear_content.map(|(_, opacity)| opacity), Some(0.5));
        let gone = paint(&screen, width, ears(state(0.0, 0.0, true), both(40.0), 0.0));
        assert!(gone.ears.is_none() && gone.ear_content.is_none());
    }

    #[test]
    fn ear_motion_springs_normally_and_only_cross_fades_with_reduce_motion() {
        let (none, forty) = (Sides::default(), both(40.0));
        let target = |sides, alpha, out, jump| EarsTarget {
            sides,
            alpha,
            out,
            jump,
        };
        assert_eq!(
            ears_target(Some(forty), false, none, 0.0),
            target(forty, 1.0, 1.0, false)
        );
        assert_eq!(
            ears_target(None, false, forty, 1.0),
            target(none, 0.0, 0.0, false),
            "springs back into the notch"
        );
        assert_eq!(
            ears_target(Some(forty), true, none, 0.0),
            target(forty, 1.0, 1.0, true)
        );
        assert_eq!(
            ears_target(None, true, forty, 1.0),
            target(forty, 0.0, 1.0, true),
            "keeps its size while it fades out"
        );
    }

    #[test]
    fn a_ring_arc_runs_clockwise_from_twelve_over_its_fraction() {
        let near =
            |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 1e-4 && (a.1 - b.1).abs() < 1e-4;
        let (centre, radius) = ((10.0, 20.0), 5.0);
        for none in [0.0, -1.0, f32::NAN] {
            assert!(ring_arc(centre, radius, none).is_empty(), "{none}");
        }
        let half = ring_arc(centre, radius, 0.5);
        assert!(near(half[0], (10.0, 15.0)), "twelve o'clock");
        assert!(near(*half.last().unwrap(), (10.0, 25.0)), "six o'clock");
        assert!(
            half.iter().all(|point| point.0 >= 10.0 - 1e-4),
            "the right half"
        );
        let full = ring_arc(centre, radius, 1.0);
        assert!(near(full[0], *full.last().unwrap()), "a closed circle");
        assert_eq!(full, ring_arc(centre, radius, 7.0), "clamped to a circle");
        for point in &full {
            let distance = ((point.0 - 10.0).powi(2) + (point.1 - 20.0).powi(2)).sqrt();
            assert!((distance - radius).abs() < 1e-4);
        }
        let tiny = ring_arc(centre, radius, 0.001);
        assert_eq!(tiny.len(), 2, "a sliver is still a stroke");
    }

    #[test]
    fn outline_radii_never_exceed_half_the_body() {
        let tiny = Shape {
            top: 0.0,
            width: 10.0,
            height: 6.0,
            bottom_radius: 24.0,
            ear: 12.0,
            shift: 0.0,
        };
        let steps = outline(&tiny, 100.0);
        let body = tiny.body(100.0);
        assert_eq!(steps[3], PathStep::Line(body.x + 10.0, body.y + 6.0 - 3.0));
    }
}
