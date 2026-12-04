//! The plain rules of the island's overlay window on Windows: its extended window styles, its
//! frame in device pixels, the pointer events a poll of the cursor gives, how often to poll, when
//! a full-screen window covers the primary monitor, whether that has to be applied to the
//! overlay window, which window takes the keyboard back, and which builds can keep a window out
//! of screen capture.

use std::time::Duration;

use crate::{PointerEvent, ScreenRect};

pub const WS_EX_TOPMOST: u32 = 0x0000_0008;
pub const WS_EX_DLGMODALFRAME: u32 = 0x0000_0001;
pub const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
pub const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
pub const WS_EX_WINDOWEDGE: u32 = 0x0000_0100;
pub const WS_EX_CLIENTEDGE: u32 = 0x0000_0200;
pub const WS_EX_APPWINDOW: u32 = 0x0004_0000;
pub const WS_EX_LAYERED: u32 = 0x0008_0000;
pub const WS_EX_NOACTIVATE: u32 = 0x0800_0000;

/// The first build with `WDA_EXCLUDEFROMCAPTURE` (Windows 10 2004).
pub const CAPTURE_EXCLUSION_BUILD: u32 = 19041;

/// Poll interval while the pointer moves or a button is held.
pub const FAST_POLL: Duration = Duration::from_millis(16);
/// Poll interval once the pointer has rested for `REST`.
pub const SLOW_POLL: Duration = Duration::from_millis(100);
pub const REST: Duration = Duration::from_secs(1);

/// `exstyle` as the overlay needs it: above other windows, out of the taskbar and Alt+Tab,
/// never activated by a click, layered (a layered window can let clicks through), and without
/// the 3D edges of a frame.
pub fn overlay_style(exstyle: u32) -> u32 {
    panel_style(exstyle) | WS_EX_LAYERED
}

/// `exstyle` as a panel needs it: the overlay's styles without `WS_EX_LAYERED`, since a panel
/// always takes the pointer.
pub fn panel_style(exstyle: u32) -> u32 {
    (exstyle & !(WS_EX_APPWINDOW | WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE | WS_EX_DLGMODALFRAME))
        | WS_EX_TOPMOST
        | WS_EX_TOOLWINDOW
        | WS_EX_NOACTIVATE
}

/// `exstyle` taking the pointer (`takes_pointer`) or letting every click through to the windows
/// below.
pub fn click_through(exstyle: u32, takes_pointer: bool) -> u32 {
    if takes_pointer {
        exstyle & !WS_EX_TRANSPARENT
    } else {
        exstyle | WS_EX_TRANSPARENT
    }
}

/// `frame` (global points) in device pixels at `scale` (left, top, width, height), rounded, at
/// least one pixel each way.
pub fn frame_pixels(frame: ScreenRect, scale: f64) -> (i32, i32, i32, i32) {
    let pixels = |value: f64| (value * scale).round() as i32;
    (
        pixels(frame.x),
        pixels(frame.y),
        pixels(frame.width).max(1),
        pixels(frame.height).max(1),
    )
}

/// One poll of the cursor: where it is (global points) and whether a mouse button is down.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub x: f64,
    pub y: f64,
    pub pressed: bool,
}

/// The events between poll `before` (`None`: the first) and `now`; `clicked_between`: a button
/// went down and up again between them, which the two polls cannot see. A press found by a poll
/// is at `now` and from where `before` saw the pointer with no button down, and the move follows
/// it. A click between two polls is released at `from`, where the island places its press, so the
/// move after it is plain hover there.
pub fn pointer_events(
    before: Option<Sample>,
    now: Sample,
    clicked_between: bool,
) -> Vec<PointerEvent> {
    let (x, y) = (now.x, now.y);
    let Some(before) = before else {
        let mut events = vec![PointerEvent::Moved(x, y)];
        if now.pressed {
            events.push(PointerEvent::down(x, y));
        }
        return events;
    };
    let (bx, by) = (before.x, before.y);
    let down = PointerEvent::Down {
        at: (x, y),
        from: (bx, by),
    };
    let mut events = match (before.pressed, now.pressed) {
        (false, true) => vec![down],
        (false, false) if clicked_between => vec![down, PointerEvent::Up(bx, by)],
        _ => Vec::new(),
    };
    if (bx, by) != (x, y) {
        events.push(PointerEvent::Moved(x, y));
    }
    if before.pressed && !now.pressed {
        events.push(PointerEvent::Up(x, y));
    }
    events
}

/// The poll the first one after a full-screen cover is compared with, `last` being the one before
/// it: a held button's, so a release during the cover still comes as one `Up` and a button held
/// through it brings no second `Down`; otherwise none, so the pointer is reported where it is.
pub fn kept_through_cover(last: Option<Sample>) -> Option<Sample> {
    last.filter(|sample| sample.pressed)
}

/// How long to wait before the next poll: fast while the pointer moved within `REST` or a button
/// is held, slow while it rests.
pub fn poll_interval(still_for: Duration, pressed: bool) -> Duration {
    if pressed || still_for < REST {
        FAST_POLL
    } else {
        SLOW_POLL
    }
}

/// What the shell says about the user's session (`SHQueryUserNotificationState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellState {
    /// A full-screen window (a video, a game in a borderless window, a browser after F11).
    FullScreen,
    /// A Direct3D game in exclusive full-screen mode.
    ExclusiveFullScreen,
    /// Presentation settings are on.
    Presenting,
    Other,
}

/// Whether the island steps aside: the shell reports a full-screen window or a presentation, and
/// the foreground window is on the primary monitor, where the island is.
pub fn covers_island(state: ShellState, foreground_on_primary: bool) -> bool {
    foreground_on_primary && state != ShellState::Other
}

/// What to do with the overlay window `overlay` (0: none yet) so that it matches `covered`:
/// `Some(true)` hide it, `Some(false)` show it, `None` nothing. `applied` is the window the
/// state was last applied to and that state; a window not seen before is shown already.
pub fn cover_command(covered: bool, overlay: isize, applied: (isize, bool)) -> Option<bool> {
    if overlay == 0 {
        None
    } else if applied.0 != overlay {
        covered.then_some(true)
    } else {
        (applied.1 != covered).then_some(covered)
    }
}

/// A window below the overlay in the stacking order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Below {
    pub visible: bool,
    pub minimized: bool,
    pub cloaked: bool,
    pub ours: bool,
    /// A tool window or one that is never activated: a taskbar, a tooltip, another overlay.
    pub auxiliary: bool,
}

/// The first of `windows` (top of the stacking order first) that can take the keyboard when the
/// overlay gives it up: on screen, not ours, not auxiliary.
pub fn next_foreground(windows: &[Below]) -> Option<usize> {
    windows
        .iter()
        .position(|w| w.visible && !w.minimized && !w.cloaked && !w.ours && !w.auxiliary)
}

/// The events a watcher gets from one poll: one that has seen none yet (`new`) gets where the
/// pointer is now, the others what changed since `before`.
pub fn events_for_watcher(
    new: bool,
    before: Option<Sample>,
    now: Sample,
    clicked_between: bool,
) -> Vec<PointerEvent> {
    if new {
        pointer_events(None, now, false)
    } else {
        pointer_events(before, now, clicked_between)
    }
}

/// Whether build `build` can keep a window out of screen capture (`None`: unknown, so no).
pub fn excludes_from_capture(build: Option<u32>) -> bool {
    build.is_some_and(|build| build >= CAPTURE_EXCLUSION_BUILD)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_overlay_is_topmost_tool_layered_and_never_activated_nor_in_the_taskbar() {
        let style = overlay_style(WS_EX_APPWINDOW | WS_EX_TRANSPARENT);
        for bit in [
            WS_EX_TOPMOST,
            WS_EX_TOOLWINDOW,
            WS_EX_NOACTIVATE,
            WS_EX_LAYERED,
        ] {
            assert_ne!(style & bit, 0, "{bit:#x}");
        }
        assert_eq!(style & WS_EX_APPWINDOW, 0);
        let framed = overlay_style(WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE | WS_EX_DLGMODALFRAME);
        assert_eq!(
            framed & (WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE | WS_EX_DLGMODALFRAME),
            0
        );
        assert_ne!(
            style & WS_EX_TRANSPARENT,
            0,
            "click-through is left as it was"
        );
        assert_eq!(overlay_style(style), style);
    }

    #[test]
    fn a_panel_is_the_overlay_without_layering_and_keeps_what_it_had() {
        for before in [
            0,
            WS_EX_APPWINDOW | WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE | WS_EX_DLGMODALFRAME,
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        ] {
            let style = panel_style(before);
            assert_eq!(style, overlay_style(before) & !WS_EX_LAYERED, "{before:#x}");
            assert_eq!(style & WS_EX_LAYERED, 0, "{before:#x}");
            assert_eq!(panel_style(style), style, "{before:#x}");
        }
        let foreign = WS_EX_LAYERED | WS_EX_TRANSPARENT;
        assert_eq!(
            panel_style(foreign) & foreign,
            foreign,
            "bits it does not own are left as they were"
        );
        assert_eq!(
            panel_style(WS_EX_LAYERED),
            overlay_style(0),
            "a layered window stays layered"
        );
    }

    #[test]
    fn clicks_pass_through_only_without_a_zone_and_other_bits_stay() {
        let base = overlay_style(0);
        let through = click_through(base, false);
        assert_eq!(through, base | WS_EX_TRANSPARENT);
        assert_eq!(click_through(through, true), base);
        assert_eq!(click_through(base, true), base);
        assert_eq!(click_through(through, false), through);
    }

    #[test]
    fn a_frame_in_points_becomes_rounded_device_pixels_of_at_least_one() {
        let frame = ScreenRect {
            x: 100.25,
            y: 0.0,
            width: 712.0,
            height: 0.1,
        };
        assert_eq!(frame_pixels(frame, 1.0), (100, 0, 712, 1));
        assert_eq!(frame_pixels(frame, 1.5), (150, 0, 1068, 1));
        let left = ScreenRect {
            x: -1920.0,
            ..frame
        };
        assert_eq!(frame_pixels(left, 2.0).0, -3840);
    }

    fn sample(x: f64, y: f64, pressed: bool) -> Sample {
        Sample { x, y, pressed }
    }

    #[test]
    fn the_first_poll_reports_where_the_pointer_is() {
        assert_eq!(
            pointer_events(None, sample(5.0, 6.0, false), false),
            vec![PointerEvent::Moved(5.0, 6.0)]
        );
        assert_eq!(
            pointer_events(None, sample(5.0, 6.0, true), false),
            vec![PointerEvent::Moved(5.0, 6.0), PointerEvent::down(5.0, 6.0)]
        );
    }

    #[test]
    fn a_still_pointer_without_buttons_reports_nothing() {
        let still = sample(1.0, 2.0, false);
        assert!(pointer_events(Some(still), still, false).is_empty());
        let held = sample(1.0, 2.0, true);
        assert!(pointer_events(Some(held), held, false).is_empty());
    }

    #[test]
    fn a_press_lands_where_the_pointer_was_and_a_release_where_it_is() {
        assert_eq!(
            pointer_events(Some(sample(0.0, 0.0, false)), sample(3.0, 4.0, true), false),
            vec![
                PointerEvent::Down {
                    at: (3.0, 4.0),
                    from: (0.0, 0.0)
                },
                PointerEvent::Moved(3.0, 4.0)
            ]
        );
        assert_eq!(
            pointer_events(Some(sample(3.0, 4.0, true)), sample(3.0, 4.0, false), false),
            vec![PointerEvent::Up(3.0, 4.0)]
        );
        assert_eq!(
            pointer_events(Some(sample(3.0, 4.0, true)), sample(9.0, 1.0, false), false),
            vec![PointerEvent::Moved(9.0, 1.0), PointerEvent::Up(9.0, 1.0)]
        );
        assert_eq!(
            pointer_events(Some(sample(3.0, 4.0, true)), sample(9.0, 1.0, true), false),
            vec![PointerEvent::Moved(9.0, 1.0)],
            "a drag moves"
        );
    }

    /// Whether `event` is on the island's zone in these tests (x in 100..300, y in 0..40), placing
    /// a press where the pointer was before it as the island does.
    fn on_island(event: &PointerEvent) -> bool {
        let (PointerEvent::Moved(x, y)
        | PointerEvent::Down { from: (x, y), .. }
        | PointerEvent::Up(x, y)) = *event;
        (100.0..300.0).contains(&x) && (0.0..40.0).contains(&y)
    }

    fn press_of(events: &[PointerEvent]) -> &PointerEvent {
        events
            .iter()
            .find(|event| matches!(event, PointerEvent::Down { .. }))
            .expect("a press")
    }

    #[test]
    fn a_press_beside_the_island_then_moved_onto_it_within_one_slow_poll_is_off_it() {
        let resting = sample(320.0, 20.0, false);
        let events = pointer_events(Some(resting), sample(200.0, 20.0, true), false);
        assert!(!on_island(press_of(&events)), "{events:?}");
        assert_eq!(events.last(), Some(&PointerEvent::Moved(200.0, 20.0)));
        assert!(on_island(events.last().expect("the move")));
        // Just past the zone's edge counts as beside it too.
        let events = pointer_events(
            Some(sample(300.0, 39.0, false)),
            sample(299.0, 39.0, true),
            false,
        );
        assert!(!on_island(press_of(&events)));
    }

    #[test]
    fn a_press_on_the_island_stays_on_it_wherever_the_drag_went() {
        for resting in [
            sample(100.0, 0.0, false),
            sample(200.0, 20.0, false),
            sample(299.0, 39.0, false),
        ] {
            let events = pointer_events(Some(resting), sample(500.0, 400.0, true), false);
            assert!(on_island(press_of(&events)), "{resting:?}: {events:?}");
            let events = pointer_events(
                Some(resting),
                Sample {
                    pressed: true,
                    ..resting
                },
                false,
            );
            assert_eq!(events, vec![PointerEvent::down(resting.x, resting.y)]);
        }
    }

    #[test]
    fn a_press_after_a_quick_move_is_seen_where_it_happened() {
        // A move into the tray popover and a click there within one poll: the popover reads the
        // press `at`, which must be inside it.
        let popover =
            |(x, y): (f64, f64)| (500.0..800.0).contains(&x) && (30.0..430.0).contains(&y);
        let resting = sample(900.0, 200.0, false);
        let inside = sample(600.0, 200.0, true);
        let events = pointer_events(Some(resting), inside, false);
        let PointerEvent::Down { at, from } = *press_of(&events) else {
            unreachable!()
        };
        assert!(popover(at) && !popover(from), "{events:?}");
        let events = pointer_events(
            Some(resting),
            Sample {
                pressed: false,
                ..inside
            },
            true,
        );
        let PointerEvent::Down { at, .. } = *press_of(&events) else {
            unreachable!()
        };
        assert!(popover(at), "a click between two polls: {events:?}");
    }

    #[test]
    fn a_click_between_two_polls_is_a_press_and_a_release() {
        let still = sample(7.0, 8.0, false);
        assert_eq!(
            pointer_events(Some(still), still, true),
            vec![PointerEvent::down(7.0, 8.0), PointerEvent::Up(7.0, 8.0)]
        );
        assert_eq!(
            pointer_events(Some(still), sample(9.0, 9.0, false), true),
            vec![
                PointerEvent::Down {
                    at: (9.0, 9.0),
                    from: (7.0, 8.0)
                },
                PointerEvent::Up(7.0, 8.0),
                PointerEvent::Moved(9.0, 9.0)
            ],
            "the click where the pointer last was, then the move"
        );
        let held = sample(7.0, 8.0, true);
        assert!(
            pointer_events(Some(held), held, true).is_empty(),
            "a held button is no new click"
        );
    }

    /// The events of polls `before` a cover, of the polls while covered (none reported), then of
    /// `after` it.
    fn across_a_cover(
        before: &[Sample],
        covered_polls: usize,
        after: &[Sample],
    ) -> Vec<PointerEvent> {
        let mut events = Vec::new();
        let mut last = None;
        for &now in before {
            events.extend(pointer_events(last, now, false));
            last = Some(now);
        }
        for _ in 0..covered_polls {
            last = kept_through_cover(last);
        }
        for &now in after {
            events.extend(pointer_events(last, now, false));
            last = Some(now);
        }
        events
    }

    fn count(events: &[PointerEvent], wanted: fn(&PointerEvent) -> bool) -> usize {
        events.iter().filter(|event| wanted(event)).count()
    }

    #[test]
    fn a_release_while_covered_comes_as_one_release_after_the_cover() {
        for covered_polls in [1, 5] {
            let events = across_a_cover(
                &[sample(320.0, 20.0, false), sample(320.0, 20.0, true)],
                covered_polls,
                &[sample(200.0, 20.0, false), sample(200.0, 20.0, false)],
            );
            assert_eq!(
                events,
                vec![
                    PointerEvent::Moved(320.0, 20.0),
                    PointerEvent::down(320.0, 20.0),
                    PointerEvent::Moved(200.0, 20.0),
                    PointerEvent::Up(200.0, 20.0),
                ],
                "{covered_polls} polls covered"
            );
        }
        // Released where it was pressed: the release alone.
        let still = sample(5.0, 5.0, true);
        assert_eq!(
            across_a_cover(
                &[still],
                1,
                &[Sample {
                    pressed: false,
                    ..still
                }]
            ),
            vec![
                PointerEvent::Moved(5.0, 5.0),
                PointerEvent::down(5.0, 5.0),
                PointerEvent::Up(5.0, 5.0)
            ]
        );
    }

    #[test]
    fn a_button_held_through_a_cover_is_pressed_once_and_released_once() {
        let events = across_a_cover(
            &[sample(1.0, 1.0, false), sample(1.0, 1.0, true)],
            3,
            &[
                sample(1.0, 1.0, true),
                sample(9.0, 9.0, true),
                sample(9.0, 9.0, false),
                sample(9.0, 9.0, false),
            ],
        );
        assert_eq!(
            count(&events, |e| matches!(e, PointerEvent::Down { .. })),
            1,
            "{events:?}"
        );
        assert_eq!(
            count(&events, |e| matches!(e, PointerEvent::Up(..))),
            1,
            "{events:?}"
        );
        assert_eq!(events.last(), Some(&PointerEvent::Up(9.0, 9.0)));
    }

    #[test]
    fn a_cover_without_a_button_held_reports_only_where_the_pointer_is() {
        let events = across_a_cover(&[sample(1.0, 1.0, false)], 2, &[sample(4.0, 4.0, false)]);
        assert_eq!(
            events,
            vec![PointerEvent::Moved(1.0, 1.0), PointerEvent::Moved(4.0, 4.0)]
        );
        // A press begun while covered lands where the pointer is, not where it was before.
        let events = across_a_cover(&[sample(1.0, 1.0, false)], 2, &[sample(4.0, 4.0, true)]);
        assert_eq!(
            events,
            vec![
                PointerEvent::Moved(1.0, 1.0),
                PointerEvent::Moved(4.0, 4.0),
                PointerEvent::down(4.0, 4.0)
            ]
        );
        assert_eq!(kept_through_cover(None), None);
    }

    #[test]
    fn polls_are_fast_while_moving_or_pressed_and_slow_at_rest() {
        assert_eq!(poll_interval(Duration::ZERO, false), FAST_POLL);
        assert_eq!(
            poll_interval(REST - Duration::from_millis(1), false),
            FAST_POLL
        );
        assert_eq!(poll_interval(REST, false), SLOW_POLL);
        assert_eq!(poll_interval(Duration::from_secs(60), true), FAST_POLL);
        assert!(
            SLOW_POLL <= Duration::from_millis(120),
            "within the hover open delay"
        );
    }

    #[test]
    fn only_a_full_screen_window_or_presentation_on_the_primary_covers_the_island() {
        for state in [
            ShellState::FullScreen,
            ShellState::ExclusiveFullScreen,
            ShellState::Presenting,
        ] {
            assert!(covers_island(state, true), "{state:?}");
            assert!(!covers_island(state, false), "{state:?} on another monitor");
        }
        assert!(!covers_island(ShellState::Other, true));
    }

    #[test]
    fn a_new_overlay_window_is_hidden_at_once_when_a_full_screen_window_covers_it() {
        assert_eq!(cover_command(true, 0, (0, false)), None, "no window yet");
        assert_eq!(cover_command(true, 7, (0, false)), Some(true));
        assert_eq!(
            cover_command(false, 7, (0, false)),
            None,
            "it shows already"
        );
        assert_eq!(
            cover_command(true, 8, (7, true)),
            Some(true),
            "a new window"
        );
        assert_eq!(cover_command(true, 7, (7, true)), None, "already hidden");
        assert_eq!(cover_command(false, 7, (7, true)), Some(false));
        assert_eq!(cover_command(true, 7, (7, false)), Some(true));
        assert_eq!(cover_command(false, 7, (7, false)), None);
    }

    fn window() -> Below {
        Below {
            visible: true,
            minimized: false,
            cloaked: false,
            ours: false,
            auxiliary: false,
        }
    }

    #[test]
    fn the_keyboard_goes_to_the_first_window_below_that_is_on_screen_and_not_ours() {
        let skipped = [
            Below {
                visible: false,
                ..window()
            },
            Below {
                minimized: true,
                ..window()
            },
            Below {
                cloaked: true,
                ..window()
            },
            Below {
                ours: true,
                ..window()
            },
            Below {
                auxiliary: true,
                ..window()
            },
        ];
        assert_eq!(next_foreground(&skipped), None);
        assert_eq!(next_foreground(&[]), None);
        let mut stack = skipped.to_vec();
        stack.push(window());
        stack.push(window());
        assert_eq!(next_foreground(&stack), Some(5));
    }

    #[test]
    fn a_new_watcher_gets_the_pointer_where_it_is_and_the_others_what_changed() {
        let before = Some(sample(1.0, 1.0, false));
        let now = sample(1.0, 1.0, false);
        assert_eq!(
            events_for_watcher(true, before, now, true),
            vec![PointerEvent::Moved(1.0, 1.0)],
            "a click before it registered is not its own"
        );
        assert_eq!(
            events_for_watcher(false, before, now, true),
            vec![PointerEvent::down(1.0, 1.0), PointerEvent::Up(1.0, 1.0)]
        );
        assert_eq!(
            events_for_watcher(true, before, sample(2.0, 2.0, true), false),
            vec![PointerEvent::Moved(2.0, 2.0), PointerEvent::down(2.0, 2.0)]
        );
    }

    #[test]
    fn capture_exclusion_starts_with_build_19041() {
        assert!(!excludes_from_capture(None));
        assert!(!excludes_from_capture(Some(19040)));
        assert!(excludes_from_capture(Some(19041)));
        assert!(excludes_from_capture(Some(26200)));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn the_style_bits_are_win32s() {
        use ::windows::Win32::UI::WindowsAndMessaging as wm;
        assert_eq!(WS_EX_TOPMOST, wm::WS_EX_TOPMOST.0);
        assert_eq!(WS_EX_TRANSPARENT, wm::WS_EX_TRANSPARENT.0);
        assert_eq!(WS_EX_TOOLWINDOW, wm::WS_EX_TOOLWINDOW.0);
        assert_eq!(WS_EX_APPWINDOW, wm::WS_EX_APPWINDOW.0);
        assert_eq!(WS_EX_LAYERED, wm::WS_EX_LAYERED.0);
        assert_eq!(WS_EX_NOACTIVATE, wm::WS_EX_NOACTIVATE.0);
        assert_eq!(WS_EX_DLGMODALFRAME, wm::WS_EX_DLGMODALFRAME.0);
        assert_eq!(WS_EX_WINDOWEDGE, wm::WS_EX_WINDOWEDGE.0);
        assert_eq!(WS_EX_CLIENTEDGE, wm::WS_EX_CLIENTEDGE.0);
    }
}
