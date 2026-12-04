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
/// Over a desktop panel that takes no room at the screen's top (a taskbar at the bottom): the
/// height of the band the capsule and the open island's top strip take, in place of the panel's.
pub const STRIP_BAND: f32 = 30.0;
/// Over other programs' content (a desktop panel, a Mac's menu bar): the thin strip at the top
/// edge (its pointer zone reaches `HOVER_MARGIN` further down), and the marks of the activities
/// on it. Its width follows the screen's: `STRIP_WIDTH_SHARE` of it, between `MIN_STRIP_WIDTH`
/// and `MAX_STRIP_WIDTH`.
pub const MIN_STRIP_WIDTH: f32 = CAPSULE_WIDTH;
pub const MAX_STRIP_WIDTH: f32 = 320.0;
pub const STRIP_WIDTH_SHARE: f32 = 0.12;
/// The strip's thickness (`strip_thickness`, kept between the bounds) and the dark edge drawn
/// outside it on the sides and the bottom, so the strip shows on any background.
pub const DEFAULT_STRIP_THICKNESS: i64 = 3;
pub const MIN_STRIP_THICKNESS: i64 = 2;
pub const MAX_STRIP_THICKNESS: i64 = 5;
pub const STRIP_EDGE: f32 = 1.0;
/// The thicknesses the settings page offers.
pub const STRIP_THICKNESS_CHOICES: [i64; 4] = [2, 3, 4, 5];
pub const STRIP_MARK_WIDTH: f32 = 24.0;
pub const STRIP_MARK_GAP: f32 = 4.0;

// Closed-island notices and activities: they widen the closed shape into "ears" beside the
// notch (icon and text left, detail or meter right), or show inline in the capsule.
pub const GLYPH_SIZE: f32 = 14.0;
/// Between the icons, between the icon and the text, and between the text and the detail in a
/// capsule.
pub const GLYPH_GAP: f32 = 6.0;
/// A timer's ring in the ears: its line width, and the segments of a full circle.
pub const RING_STROKE: f32 = 2.0;
pub const RING_STEPS: f32 = 48.0;
pub const NOTICE_TEXT_SIZE: f32 = 12.0;
pub const METER_WIDTH: f32 = 36.0;
pub const METER_HEIGHT: f32 = 5.0;
/// Between the shape's outer edge and the content of an ear.
pub const EAR_PADDING: f32 = 10.0;
/// Between the content of an ear and the notch.
pub const EAR_NOTCH_GAP: f32 = 8.0;
/// The most one ear adds to each side of the notch; longer text is truncated.
pub const MAX_EAR_WIDTH: f32 = 120.0;
/// Without a notch: room inside the capsule's ends, and the widest it grows for an item.
pub const CAPSULE_PADDING: f32 = 12.0;
pub const MAX_CAPSULE_WIDTH: f32 = 320.0;
/// The ears grow and shrink with this spring (a small bounce).
pub const EARS_RESPONSE: f32 = 0.35;
pub const EARS_DAMPING: f32 = 0.8;

// Peek (hover affordance).
pub const PEEK_EXTRA_WIDTH: f32 = 16.0;
pub const PEEK_EXTRA_HEIGHT: f32 = 6.0;

// Expanded shape.
pub const EXPANDED_WIDTH: f32 = 452.0;
/// Bounds for the width a section may ask for.
pub const MIN_EXPANDED_WIDTH: f32 = 292.0;
pub const MAX_EXPANDED_WIDTH: f32 = 612.0;
/// The open island keeps this far from the screen's sides and bottom.
pub const SCREEN_EDGE_MARGIN: f32 = 16.0;
pub const EXPANDED_RADIUS: f32 = 24.0;
pub const EXPANDED_EAR: f32 = 12.0;
/// The open island's bottom corner radius on a strip on Windows, which rounds its windows by 8.
pub const WINDOWS_STRIP_RADIUS: f32 = 8.0;
pub const MIN_EXPANDED_HEIGHT: f32 = 82.0;
pub const MAX_EXPANDED_HEIGHT: f32 = 586.0;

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
/// Hovering this long in total opens the island (`open_delay_ms`, kept between the bounds),
/// counted from the first touch, or from when hover was last unblocked.
pub const DEFAULT_OPEN_DELAY: Duration = Duration::from_millis(750);
pub const MIN_OPEN_DELAY_MS: i64 = 100;
pub const MAX_OPEN_DELAY_MS: i64 = 3000;
/// The open delays the settings page offers, in milliseconds.
pub const OPEN_DELAY_CHOICES: [i64; 5] = [250, 500, 750, 1000, 1200];
/// With `[island] hover_modifier`, how often the held keys are read while the pointer rests
/// on the closed island (no mouse event tells when a key goes down).
pub const MODIFIER_POLL: Duration = Duration::from_millis(50);
/// With `[island] close_on_leave`, the open island closes this long after the pointer left
/// it (`close_delay_ms`, kept between the bounds).
pub const DEFAULT_CLOSE_DELAY: Duration = Duration::from_millis(1000);
pub const MIN_CLOSE_DELAY_MS: i64 = 200;
pub const MAX_CLOSE_DELAY_MS: i64 = 5000;
/// The delays the settings page offers, in milliseconds.
pub const CLOSE_DELAY_CHOICES: [i64; 4] = [300, 600, 1000, 2000];
/// A press on the open island's top strip closes it only from this long after it opened, so a
/// double click, or a click just after a hover opening, leaves it open.
pub const TOP_CLOSE_GRACE: Duration = Duration::from_millis(400);

/// `close_delay_ms` from the config, clamped to the allowed range.
pub fn clamp_close_delay(ms: i64) -> Duration {
    Duration::from_millis(ms.clamp(MIN_CLOSE_DELAY_MS, MAX_CLOSE_DELAY_MS) as u64)
}

/// `strip_thickness` from the config in points, clamped to the allowed range.
pub fn clamp_strip_thickness(points: i64) -> f32 {
    points.clamp(MIN_STRIP_THICKNESS, MAX_STRIP_THICKNESS) as f32
}

/// `open_delay_ms` from the config, clamped to the allowed range.
pub fn clamp_open_delay(ms: i64) -> Duration {
    Duration::from_millis(ms.clamp(MIN_OPEN_DELAY_MS, MAX_OPEN_DELAY_MS) as u64)
}

// Motion.
/// Expand: a spring with a small overshoot.
pub const EXPAND_RESPONSE: f32 = 0.4;
pub const EXPAND_DAMPING: f32 = 0.78;
/// Collapse: critically damped, no bounce.
pub const COLLAPSE_RESPONSE: f32 = 0.3;
pub const COLLAPSE_DAMPING: f32 = 1.0;
/// The open island's size follows its content (a new preview, more rows) with this spring.
pub const RESIZE_RESPONSE: f32 = 0.35;
pub const RESIZE_DAMPING: f32 = 0.9;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_delay_is_clamped_on_both_sides() {
        assert_eq!(clamp_close_delay(1000), Duration::from_secs(1));
        assert_eq!(
            clamp_close_delay(MIN_CLOSE_DELAY_MS),
            Duration::from_millis(200)
        );
        assert_eq!(
            clamp_close_delay(MIN_CLOSE_DELAY_MS - 1),
            Duration::from_millis(200)
        );
        assert_eq!(clamp_close_delay(-5), Duration::from_millis(200));
        assert_eq!(
            clamp_close_delay(MAX_CLOSE_DELAY_MS),
            Duration::from_secs(5)
        );
        assert_eq!(
            clamp_close_delay(MAX_CLOSE_DELAY_MS + 1),
            Duration::from_secs(5)
        );
        assert_eq!(clamp_close_delay(i64::MAX), Duration::from_secs(5));
        for choice in CLOSE_DELAY_CHOICES {
            assert_eq!(
                clamp_close_delay(choice).as_millis() as i64,
                choice,
                "offered values are allowed"
            );
        }
    }

    #[test]
    fn strip_thickness_is_clamped_and_the_default_and_choices_are_allowed() {
        assert_eq!(clamp_strip_thickness(DEFAULT_STRIP_THICKNESS), 3.0);
        assert_eq!(clamp_strip_thickness(MIN_STRIP_THICKNESS - 1), 2.0);
        assert_eq!(clamp_strip_thickness(i64::MIN), 2.0);
        assert_eq!(clamp_strip_thickness(MAX_STRIP_THICKNESS + 1), 5.0);
        assert_eq!(clamp_strip_thickness(i64::MAX), 5.0);
        for choice in STRIP_THICKNESS_CHOICES {
            assert_eq!(clamp_strip_thickness(choice), choice as f32);
        }
    }

    #[test]
    fn open_delay_is_clamped_on_both_sides() {
        assert_eq!(clamp_open_delay(750), DEFAULT_OPEN_DELAY);
        assert_eq!(
            clamp_open_delay(MIN_OPEN_DELAY_MS),
            Duration::from_millis(100)
        );
        assert_eq!(
            clamp_open_delay(MIN_OPEN_DELAY_MS + 1),
            Duration::from_millis(101)
        );
        assert_eq!(
            clamp_open_delay(MIN_OPEN_DELAY_MS - 1),
            Duration::from_millis(100)
        );
        assert_eq!(clamp_open_delay(0), Duration::from_millis(100));
        assert_eq!(clamp_open_delay(i64::MIN), Duration::from_millis(100));
        assert_eq!(clamp_open_delay(MAX_OPEN_DELAY_MS), Duration::from_secs(3));
        assert_eq!(
            clamp_open_delay(MAX_OPEN_DELAY_MS - 1),
            Duration::from_millis(2999)
        );
        assert_eq!(
            clamp_open_delay(MAX_OPEN_DELAY_MS + 1),
            Duration::from_secs(3)
        );
        assert_eq!(clamp_open_delay(i64::MAX), Duration::from_secs(3));
        for choice in OPEN_DELAY_CHOICES {
            assert_eq!(
                clamp_open_delay(choice).as_millis() as i64,
                choice,
                "offered values are allowed"
            );
        }
    }

    #[test]
    fn the_default_open_delay_is_offered() {
        let default = DEFAULT_OPEN_DELAY.as_millis() as i64;
        assert!(OPEN_DELAY_CHOICES.contains(&default), "{default}");
        assert!(
            OPEN_DELAY_CHOICES.is_sorted(),
            "the dropdown lists them in order"
        );
    }
}
