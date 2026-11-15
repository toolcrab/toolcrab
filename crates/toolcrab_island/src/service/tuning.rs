//! Every size, delay and motion parameter of the island, in one place, to tune the feel.
//! Sizes are points, times are seconds unless the type says otherwise.

use std::time::Duration;

// Closed shape.
/// Bottom corner radius of the closed shape on a notch (the notch's own rounding).
pub const CLOSED_RADIUS: f32 = 10.0;
/// The small concave "ears" where the closed shape meets the top edge.
pub const CLOSED_EAR: f32 = 6.0;
/// Without a notch: the capsule's width, and how much shorter than the menu bar it is.
pub const CAPSULE_WIDTH: f32 = 180.0;
pub const CAPSULE_INSET: f32 = 6.0;

// Peek (hover affordance).
pub const PEEK_EXTRA_WIDTH: f32 = 16.0;
pub const PEEK_EXTRA_HEIGHT: f32 = 6.0;

// Expanded shape.
pub const EXPANDED_WIDTH: f32 = 480.0;
pub const EXPANDED_RADIUS: f32 = 24.0;
pub const EXPANDED_EAR: f32 = 12.0;
pub const MIN_EXPANDED_HEIGHT: f32 = 160.0;
pub const MAX_EXPANDED_HEIGHT: f32 = 460.0;
/// Space between the shape's edge and the content.
pub const CONTENT_PADDING: f32 = 14.0;

/// Room around the expanded size inside the fixed window, so a spring overshoot is not cut.
pub const OVERSHOOT_ROOM: f32 = 24.0;

// Pointer.
/// The pointer counts as on the closed shape this close to it.
pub const HOVER_MARGIN: f32 = 4.0;
/// The pointer counts as on the expanded shape this close to it (tolerance before closing).
pub const CLOSE_MARGIN: f32 = 12.0;

// Delays.
/// Hovering this long shows the peek.
pub const PEEK_DELAY: Duration = Duration::from_millis(120);
/// Hovering this long in total (from the first touch) opens the island.
pub const HOVER_OPEN_DELAY: Duration = Duration::from_millis(250);
/// An island opened by hover closes this long after the pointer left it.
pub const HOVER_CLOSE_DELAY: Duration = Duration::from_millis(180);

// Motion.
/// Expand: a spring with a small overshoot.
pub const EXPAND_RESPONSE: f32 = 0.4;
pub const EXPAND_DAMPING: f32 = 0.78;
/// Collapse: critically damped, no bounce.
pub const COLLAPSE_RESPONSE: f32 = 0.3;
pub const COLLAPSE_DAMPING: f32 = 1.0;
/// Peek grows and shrinks with this spring.
pub const PEEK_RESPONSE: f32 = 0.25;
pub const PEEK_DAMPING: f32 = 0.85;
/// A spring counts as settled within this distance and speed of its target.
pub const SETTLE_DISTANCE: f32 = 0.001;
pub const SETTLE_SPEED: f32 = 0.01;
/// The content fades in over the last part of the expand (from this progress on) and out over
/// the first part of the collapse (below this progress it is gone).
pub const CONTENT_FADE_IN_FROM: f32 = 0.4;
pub const CONTENT_FADE_OUT_BELOW: f32 = 0.6;
/// With Reduce Motion: no spring, a cross-fade this long.
pub const REDUCED_FADE: f32 = 0.15;
