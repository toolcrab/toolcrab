//! The Windows colour loupe's rules, plain Rust: the colour of a `COLORREF`, where the loupe
//! window goes beside the pointer, which screen pixels it magnifies, and what each mouse or key
//! event does while a pick runs. The Win32 half is elsewhere.

use super::screens::{PixelRect, scale};

/// Screen pixels on each side of the magnified square; odd, so one pixel is the centre.
pub const SPAN: i32 = 15;
/// Device pixels per magnified pixel at 100 %.
pub const BASE_ZOOM: i32 = 8;
/// Device pixels between the pointer and the loupe at 100 %.
pub const BASE_GAP: i32 = 16;

/// A `COLORREF` (0x00BBGGRR) as sRGB 0..1; `None` when the high byte is set (`CLR_INVALID`
/// from a failed `GetPixel`, or a palette reference).
pub fn srgb(colorref: u32) -> Option<[f64; 3]> {
    if colorref >> 24 != 0 {
        return None;
    }
    let channel = |shift: u32| f64::from((colorref >> shift) & 0xFF) / 255.0;
    Some([channel(0), channel(8), channel(16)])
}

/// Device pixels per magnified pixel on a monitor of `dpi` (0 counts as 96); at least 1.
pub fn zoom(dpi: u32) -> i32 {
    ((f64::from(BASE_ZOOM) * scale(dpi)).round() as i32).max(1)
}

/// Device pixels between the pointer and the loupe on a monitor of `dpi`.
pub fn gap(dpi: u32) -> i32 {
    (f64::from(BASE_GAP) * scale(dpi)).round() as i32
}

/// The loupe's top-left corner for a square loupe of `size` beside `pointer`, `gap` away from
/// it: below and right where it fits in `work`, else flipped above or left. On an axis where
/// neither side fits it goes to the roomier side, still never over the pointer.
pub fn place(pointer: (i32, i32), work: PixelRect, size: i32, gap: i32) -> (i32, i32) {
    let axis = |at: i32, start: i32, end: i32| {
        let after = at + 1 + gap;
        let before = at - gap - size;
        if after + size <= end {
            after
        } else if before >= start {
            before
        } else if end - (at + 1) >= at - start {
            after
        } else {
            before
        }
    };
    (
        axis(pointer.0, work.left, work.right),
        axis(pointer.1, work.top, work.bottom),
    )
}

/// What the loupe magnifies: the source square and which of its cells is the pointer's pixel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Magnified {
    /// The screen pixels to stretch, [`SPAN`] square (smaller only when the screen is).
    pub source: PixelRect,
    /// The pointer's pixel as a cell of `source` (column, row from 0).
    pub marker: (i32, i32),
}

/// The [`SPAN`]-square around `pointer`, shifted (never shrunk, unless the screen is smaller)
/// to stay inside the virtual `screen`.
pub fn magnified(pointer: (i32, i32), screen: PixelRect) -> Magnified {
    let axis = |at: i32, start: i32, end: i32| {
        let length = SPAN.min(end - start).max(1);
        let first = (at - SPAN / 2).min(end - length).max(start);
        (first, first + length)
    };
    let (left, right) = axis(pointer.0, screen.left, screen.right);
    let (top, bottom) = axis(pointer.1, screen.top, screen.bottom);
    Magnified {
        source: PixelRect {
            left,
            top,
            right,
            bottom,
        },
        marker: (
            (pointer.0 - left).clamp(0, right - left - 1),
            (pointer.1 - top).clamp(0, bottom - top - 1),
        ),
    }
}

/// A mouse or key event the picker's hooks see.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Moved,
    LeftDown,
    LeftUp,
    RightDown,
    RightUp,
    /// Esc pressed (key down).
    Escape,
    /// Any other key, or a key released.
    OtherKey,
}

/// What the picker does on an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    None,
    Repaint,
    Pick,
    Cancel,
}

/// The mouse buttons (physical, as `GetAsyncKeyState` reports them) and Esc held right now.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Pressed {
    pub left: bool,
    pub right: bool,
    pub escape: bool,
}

/// The event as the user means it: with the buttons swapped, the hooks' physical left button
/// is the secondary one. Keys are never swapped.
pub fn logical(event: Event, swapped: bool) -> Event {
    match event {
        Event::LeftDown if swapped => Event::RightDown,
        Event::RightDown if swapped => Event::LeftDown,
        Event::LeftUp if swapped => Event::RightUp,
        Event::RightUp if swapped => Event::LeftUp,
        other => other,
    }
}

/// The answer to one event: the action, and whether the event is kept from every other app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    pub action: Action,
    pub swallow: bool,
}

/// One pick: running until it picked or cancelled, then only swallowing the release of a
/// button whose press it swallowed, so no app gets a lone release of a click it never saw.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Picker {
    finished: bool,
    left_held: bool,
    right_held: bool,
    polled: Option<Pressed>,
}

impl Picker {
    /// True while a button whose press was swallowed is still down: its release must still be
    /// swallowed too.
    pub fn holding(&self) -> bool {
        self.left_held || self.right_held
    }

    /// The (physical) events `now` shows against the previous poll, for when a hook is gone.
    /// Repeating an event the hooks already gave changes nothing; the first poll only records.
    pub fn poll(&mut self, now: Pressed) -> Vec<Event> {
        let Some(before) = self.polled.replace(now) else {
            return Vec::new();
        };
        let mut events = Vec::new();
        if now.left != before.left {
            events.push(if now.left {
                Event::LeftDown
            } else {
                Event::LeftUp
            });
        }
        if now.right != before.right {
            events.push(if now.right {
                Event::RightDown
            } else {
                Event::RightUp
            });
        }
        if now.escape && !before.escape {
            events.push(Event::Escape);
        }
        events
    }

    pub fn step(&mut self, event: Event) -> Step {
        let pass = |action| Step {
            action,
            swallow: false,
        };
        let swallow = |action| Step {
            action,
            swallow: true,
        };
        match event {
            Event::LeftUp if self.left_held => {
                self.left_held = false;
                if self.finished {
                    swallow(Action::None)
                } else {
                    self.finished = true;
                    swallow(Action::Pick)
                }
            }
            Event::RightUp if self.right_held => {
                self.right_held = false;
                swallow(Action::None)
            }
            _ if self.finished => pass(Action::None),
            Event::Moved => pass(Action::Repaint),
            Event::LeftDown => {
                self.left_held = true;
                swallow(Action::None)
            }
            Event::RightDown => {
                self.right_held = true;
                self.finished = true;
                swallow(Action::Cancel)
            }
            Event::Escape => {
                self.finished = true;
                swallow(Action::Cancel)
            }
            Event::LeftUp | Event::RightUp | Event::OtherKey => pass(Action::None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn rect(left: i32, top: i32, right: i32, bottom: i32) -> PixelRect {
        PixelRect {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn a_colorref_is_red_green_blue_from_the_low_byte() {
        assert_eq!(srgb(0x0000_0000), Some([0.0, 0.0, 0.0]));
        assert_eq!(srgb(0x00FF_FFFF), Some([1.0, 1.0, 1.0]));
        assert_eq!(srgb(0x0000_00FF), Some([1.0, 0.0, 0.0]));
        assert_eq!(srgb(0x0000_FF00), Some([0.0, 1.0, 0.0]));
        assert_eq!(srgb(0x00FF_0000), Some([0.0, 0.0, 1.0]));
        assert_eq!(
            srgb(0x0033_6699),
            Some([153.0 / 255.0, 102.0 / 255.0, 51.0 / 255.0])
        );
        assert_eq!(srgb(0x0000_0001), Some([1.0 / 255.0, 0.0, 0.0]));
    }

    #[test]
    fn a_colorref_with_the_high_byte_set_is_no_colour() {
        assert_eq!(srgb(0xFFFF_FFFF), None, "CLR_INVALID");
        assert_eq!(srgb(0x0100_0000), None, "palette index");
        assert_eq!(srgb(0x0200_00FF), None, "palette-relative");
        assert_eq!(srgb(0x8000_0000), None);
    }

    #[test]
    fn the_zoom_and_gap_follow_the_monitor_scale() {
        assert_eq!(zoom(96), 8);
        assert_eq!(zoom(0), 8, "unknown dpi is 100 %");
        assert_eq!(zoom(144), 12);
        assert_eq!(zoom(192), 16);
        assert_eq!(zoom(120), 10);
        assert_eq!(zoom(1), 1, "never below one pixel");
        assert_eq!(gap(96), 16);
        assert_eq!(gap(192), 32);
    }

    const WORK: PixelRect = rect(0, 0, 1920, 1040);
    const SIZE: i32 = 120;
    const GAP: i32 = 16;

    fn covers(origin: (i32, i32), pointer: (i32, i32)) -> bool {
        (origin.0..origin.0 + SIZE).contains(&pointer.0)
            && (origin.1..origin.1 + SIZE).contains(&pointer.1)
    }

    fn inside(origin: (i32, i32), work: PixelRect) -> bool {
        origin.0 >= work.left
            && origin.1 >= work.top
            && origin.0 + SIZE <= work.right
            && origin.1 + SIZE <= work.bottom
    }

    #[test]
    fn the_loupe_sits_below_right_of_the_pointer_in_the_middle() {
        let pointer = (960, 520);
        assert_eq!(place(pointer, WORK, SIZE, GAP), (977, 537));
    }

    #[test]
    fn the_loupe_flips_at_each_edge_and_corner_and_stays_inside() {
        let cases = [
            ((1919, 520), (1919 - GAP - SIZE, 537), "right edge"),
            ((960, 1039), (977, 1039 - GAP - SIZE), "bottom edge"),
            ((0, 520), (17, 537), "left edge"),
            ((960, 0), (977, 17), "top edge"),
            ((0, 0), (17, 17), "top-left corner"),
            ((1919, 0), (1919 - GAP - SIZE, 17), "top-right corner"),
            ((0, 1039), (17, 1039 - GAP - SIZE), "bottom-left corner"),
            (
                (1919, 1039),
                (1919 - GAP - SIZE, 1039 - GAP - SIZE),
                "bottom-right corner",
            ),
        ];
        for (pointer, expected, name) in cases {
            let origin = place(pointer, WORK, SIZE, GAP);
            assert_eq!(origin, expected, "{name}");
            assert!(inside(origin, WORK), "{name}");
            assert!(!covers(origin, pointer), "{name}");
        }
    }

    #[test]
    fn the_loupe_flips_exactly_where_it_stops_fitting() {
        let last_fit = WORK.right - SIZE - GAP - 1;
        assert_eq!(
            place((last_fit, 500), WORK, SIZE, GAP).0,
            last_fit + 1 + GAP
        );
        assert_eq!(
            place((last_fit + 1, 500), WORK, SIZE, GAP).0,
            last_fit + 1 - GAP - SIZE
        );
    }

    #[test]
    fn a_monitor_with_a_negative_origin_keeps_the_loupe_inside_it() {
        let work = rect(-1920, -200, 0, 880);
        for pointer in [
            (-1920, -200),
            (-1, -200),
            (-1920, 879),
            (-1, 879),
            (-960, 300),
        ] {
            let origin = place(pointer, work, SIZE, GAP);
            assert!(inside(origin, work), "{pointer:?} -> {origin:?}");
            assert!(!covers(origin, pointer), "{pointer:?}");
        }
        assert_eq!(
            place((-1, 879), work, SIZE, GAP),
            (-1 - GAP - SIZE, 879 - GAP - SIZE)
        );
    }

    #[test]
    fn a_loupe_larger_than_the_monitor_goes_to_the_roomier_side_and_never_covers_the_pointer() {
        let work = rect(0, 0, 100, 80);
        assert_eq!(place((10, 10), work, SIZE, GAP), (27, 27));
        assert_eq!(
            place((90, 70), work, SIZE, GAP),
            (90 - GAP - SIZE, 70 - GAP - SIZE)
        );
        for pointer in [(0, 0), (50, 40), (99, 79)] {
            assert!(
                !covers(place(pointer, work, SIZE, GAP), pointer),
                "{pointer:?}"
            );
        }
    }

    const SCREEN: PixelRect = rect(-1920, 0, 1920, 1080);

    #[test]
    fn the_loupe_never_overlaps_the_pixels_it_magnifies() {
        let work = rect(-1920, 0, 0, 1040);
        let overlaps = |a: PixelRect, b: PixelRect| {
            a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
        };
        for dpi in [96, 120, 144, 192] {
            let size = zoom(dpi) * SPAN;
            for x in [-1920, -1919, -1913, -960, -size - 20, -8, -1] {
                for y in [0, 1, 7, 520, 1040 - size - 20, 1032, 1039] {
                    let (left, top) = place((x, y), work, size, gap(dpi));
                    let loupe = rect(left, top, left + size, top + size);
                    let source = magnified((x, y), SCREEN).source;
                    assert!(!overlaps(loupe, source), "{dpi} {x},{y}");
                }
            }
        }
    }

    #[test]
    fn the_source_is_centred_on_the_pointer_in_the_middle() {
        let magnified = magnified((100, 500), SCREEN);
        assert_eq!(magnified.source, rect(93, 493, 108, 508));
        assert_eq!(magnified.marker, (7, 7));
    }

    #[test]
    fn the_source_is_shifted_inside_the_virtual_screen_at_its_edges() {
        let top_left = magnified((-1920, 0), SCREEN);
        assert_eq!(top_left.source, rect(-1920, 0, -1905, 15));
        assert_eq!(top_left.marker, (0, 0));

        let bottom_right = magnified((1919, 1079), SCREEN);
        assert_eq!(bottom_right.source, rect(1905, 1065, 1920, 1080));
        assert_eq!(bottom_right.marker, (14, 14));

        let near_left = magnified((-1917, 540), SCREEN);
        assert_eq!(near_left.source.left, -1920);
        assert_eq!(near_left.marker, (3, 7));

        let just_inside = magnified((-1913, 540), SCREEN);
        assert_eq!(just_inside.source.left, -1920, "the first unshifted square");
        assert_eq!(just_inside.marker, (7, 7));
    }

    #[test]
    fn a_screen_smaller_than_the_span_is_magnified_whole() {
        let tiny = rect(0, 0, 10, 4);
        let magnified = magnified((9, 3), tiny);
        assert_eq!(magnified.source, tiny);
        assert_eq!(magnified.marker, (9, 3));
    }

    fn steps(events: &[Event]) -> Vec<Step> {
        let mut picker = Picker::default();
        events.iter().map(|&event| picker.step(event)).collect()
    }

    const fn passed(action: Action) -> Step {
        Step {
            action,
            swallow: false,
        }
    }

    const fn swallowed(action: Action) -> Step {
        Step {
            action,
            swallow: true,
        }
    }

    #[test]
    fn a_click_picks_on_release_and_neither_half_reaches_an_app() {
        use Event::*;
        assert_eq!(
            steps(&[Moved, LeftDown, Moved, LeftUp, Moved, LeftDown, LeftUp]),
            [
                passed(Action::Repaint),
                swallowed(Action::None),
                passed(Action::Repaint),
                swallowed(Action::Pick),
                passed(Action::None),
                passed(Action::None),
                passed(Action::None),
            ]
        );
    }

    #[test]
    fn a_release_without_a_press_passes_and_picks_nothing() {
        use Event::*;
        assert_eq!(
            steps(&[LeftUp, RightUp, LeftDown, LeftUp]),
            [
                passed(Action::None),
                passed(Action::None),
                swallowed(Action::None),
                swallowed(Action::Pick),
            ]
        );
    }

    #[test]
    fn a_second_press_while_held_is_swallowed_and_one_release_picks_once() {
        use Event::*;
        assert_eq!(
            steps(&[LeftDown, LeftDown, LeftUp, LeftUp]),
            [
                swallowed(Action::None),
                swallowed(Action::None),
                swallowed(Action::Pick),
                passed(Action::None),
            ]
        );
    }

    #[test]
    fn esc_and_a_right_click_cancel_and_are_swallowed() {
        use Event::*;
        assert_eq!(
            steps(&[Escape, Escape, LeftDown]),
            [
                swallowed(Action::Cancel),
                passed(Action::None),
                passed(Action::None),
            ]
        );
        assert_eq!(
            steps(&[RightDown, RightUp, RightUp, RightDown]),
            [
                swallowed(Action::Cancel),
                swallowed(Action::None),
                passed(Action::None),
                passed(Action::None),
            ]
        );
    }

    #[test]
    fn esc_while_the_button_is_held_cancels_and_still_swallows_its_release() {
        use Event::*;
        assert_eq!(
            steps(&[LeftDown, Escape, Moved, LeftUp, LeftUp]),
            [
                swallowed(Action::None),
                swallowed(Action::Cancel),
                passed(Action::None),
                swallowed(Action::None),
                passed(Action::None),
            ]
        );
    }

    #[test]
    fn a_right_click_while_the_left_is_held_cancels_and_swallows_both_releases() {
        use Event::*;
        assert_eq!(
            steps(&[LeftDown, RightDown, LeftUp, RightUp]),
            [
                swallowed(Action::None),
                swallowed(Action::Cancel),
                swallowed(Action::None),
                swallowed(Action::None),
            ]
        );
    }

    #[test]
    fn other_keys_pass_before_and_after() {
        use Event::*;
        assert_eq!(
            steps(&[OtherKey, Moved, OtherKey, Escape, OtherKey, Moved]),
            [
                passed(Action::None),
                passed(Action::Repaint),
                passed(Action::None),
                swallowed(Action::Cancel),
                passed(Action::None),
                passed(Action::None),
            ]
        );
    }

    #[test]
    fn the_picker_holds_from_a_swallowed_press_to_its_release() {
        use Event::*;
        let mut picker = Picker::default();
        assert!(!picker.holding());
        picker.step(LeftDown);
        picker.step(Escape);
        assert!(picker.holding(), "cancelled with the button still down");
        picker.step(LeftUp);
        assert!(!picker.holding());
        let mut picker = Picker::default();
        picker.step(RightDown);
        assert!(picker.holding());
        picker.step(RightUp);
        assert!(!picker.holding());
    }

    #[test]
    fn a_poll_gives_the_edges_and_the_hooks_events_repeat_harmlessly() {
        use Event::*;
        let down = Pressed {
            left: true,
            ..Pressed::default()
        };
        let mut picker = Picker::default();
        assert_eq!(picker.poll(down), [], "the first poll only records");
        assert_eq!(picker.poll(Pressed::default()), [LeftUp]);
        assert_eq!(picker.poll(down), [LeftDown]);
        let esc = Pressed {
            escape: true,
            ..down
        };
        assert_eq!(picker.poll(esc), [Escape]);
        assert_eq!(picker.poll(esc), []);

        let mut seen = Picker::default();
        seen.step(LeftDown);
        let before = seen.clone();
        seen.step(LeftDown);
        assert_eq!(seen, before, "the poll repeating a hooked press");
        assert_eq!(seen.step(LeftUp).action, Action::Pick);
        assert_eq!(seen.step(LeftUp), passed(Action::None), "and its release");
    }

    #[test]
    fn swapped_buttons_exchange_left_and_right_only() {
        use Event::*;
        for (event, swapped) in [
            (LeftDown, RightDown),
            (RightDown, LeftDown),
            (LeftUp, RightUp),
            (RightUp, LeftUp),
        ] {
            assert_eq!(logical(event, true), swapped);
            assert_eq!(logical(event, false), event);
        }
        for event in [Moved, Escape, OtherKey] {
            assert_eq!(logical(event, true), event);
        }
    }
}
