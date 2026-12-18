//! A finished text selection told from the left mouse button's presses, drags and releases
//! alone (`SelectGesture`), and the loop that feeds it from an OS event channel
//! (`pump_gestures`): the OS layers only report what the mouse did and where the windows and
//! which of them are full screen, this decides when a read is worth doing and whether a window moved under the press
//! (`press_window`).

use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use crate::{GestureKind, PressWindow, ScreenRect, SelectionEnd, SelectionGesture, WindowFrame};

/// How far, in points, the pointer must get from where the button went down for the press to
/// be a drag that selects; less is a click. Also how near a click must land to the one before
/// to count towards a double or triple click.
pub const DRAG_MIN: f64 = 4.0;
/// How long after the release that ends a selection the read waits: the app updates its
/// selection after the release, and a press within this time cancels the read.
pub const SETTLE: Duration = Duration::from_millis(80);
/// How far below a window's top edge, in points, a press counts as on its title bar.
pub const TITLE_BAR: f64 = 28.0;
/// How far outside a window's edge, in points, a press may still grab it to resize it.
pub const EDGE: f64 = 6.0;
/// How far, in points, each edge of a window may lie from a display's edge for the window to
/// cover that display (`covers_display`); also how far each edge of a full-screen window may
/// shift during a press without it counting as a move.
pub const FULL_SCREEN_SLACK: f64 = 2.0;

/// What the left mouse button did, in global screen points (top-left origin, y down). Other
/// buttons are not reported.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GestureInput {
    /// The button went down; `shift` when Shift was held (a Shift-click extends a selection).
    Down {
        at: (f64, f64),
        shift: bool,
    },
    /// The pointer moved with the button held.
    Drag {
        at: (f64, f64),
    },
    Up {
        at: (f64, f64),
    },
}

impl GestureInput {
    /// This input with its point divided by `scale`: from device pixels to points, with
    /// `scale` device pixels per point.
    fn in_points(self, scale: f64) -> Self {
        let points = |(x, y): (f64, f64)| (x / scale, y / scale);
        match self {
            GestureInput::Down { at, shift } => GestureInput::Down {
                at: points(at),
                shift,
            },
            GestureInput::Drag { at } => GestureInput::Drag { at: points(at) },
            GestureInput::Up { at } => GestureInput::Up { at: points(at) },
        }
    }
}

/// The press in progress.
#[derive(Debug, Clone, Copy)]
struct Press {
    from: (f64, f64),
    at: Duration,
    /// 1 for a single click, 2 for the second of a double click, and so on.
    clicks: u32,
    shift: bool,
    dragged: bool,
}

/// Watches the left button for the end of a selection: a drag of at least `DRAG_MIN`, the
/// release of a double or triple click, or a Shift-click. The end is due `SETTLE` after the
/// release (`due`); a newer press cancels it. A plain click selects nothing and is due as a
/// `Click` at its release.
#[derive(Debug, Clone)]
pub struct SelectGesture {
    double_click: Duration,
    press: Option<Press>,
    /// The last press that ended as a click.
    last_click: Option<Press>,
    /// The gesture waiting to be due, and when it is.
    scheduled: Option<(SelectionGesture, Duration)>,
    /// The windows on screen at the press in progress, front to back, and at its release.
    windows: (Option<Vec<WindowFrame>>, Option<Vec<WindowFrame>>),
}

impl SelectGesture {
    /// `double_click`: the system's double-click time, the longest gap between two presses of
    /// one double click.
    pub fn new(double_click: Duration) -> Self {
        SelectGesture {
            double_click,
            press: None,
            last_click: None,
            scheduled: None,
            windows: (None, None),
        }
    }

    /// The windows on screen right after the press fed last, front to back.
    pub fn pressed_over(&mut self, windows: Vec<WindowFrame>) {
        self.windows = (Some(windows), None);
    }

    /// The windows on screen right before the release fed next.
    pub fn released_over(&mut self, windows: Vec<WindowFrame>) {
        self.windows.1 = Some(windows);
    }

    /// Takes `input` that happened at `at` (any fixed origin; a time earlier than the last
    /// counts as no time passed).
    pub fn feed(&mut self, input: GestureInput, at: Duration) {
        match input {
            GestureInput::Down { at: point, shift } => {
                self.scheduled = None;
                self.windows = (None, None);
                let clicks = match self.last_click {
                    Some(last)
                        if at.saturating_sub(last.at) <= self.double_click
                            && distance(last.from, point) < DRAG_MIN =>
                    {
                        last.clicks + 1
                    }
                    _ => 1,
                };
                self.press = Some(Press {
                    from: point,
                    at,
                    clicks,
                    shift,
                    dragged: false,
                });
            }
            GestureInput::Drag { at: point } => {
                if let Some(press) = &mut self.press {
                    press.dragged |= distance(press.from, point) >= DRAG_MIN;
                }
            }
            GestureInput::Up { at: point } => {
                let Some(mut press) = self.press.take() else {
                    return;
                };
                press.dragged |= distance(press.from, point) >= DRAG_MIN;
                self.last_click = (!press.dragged).then_some(press);
                let window = match std::mem::take(&mut self.windows) {
                    (Some(pressed), Some(released)) => {
                        press_window(press.from, &pressed, &released)
                    }
                    _ => PressWindow::Unknown,
                };
                let selects = press.dragged || press.clicks >= 2 || press.shift;
                let kind = if !selects {
                    GestureKind::Click
                } else if press.dragged && press.clicks == 1 && !press.shift {
                    GestureKind::Drag
                } else {
                    GestureKind::Other
                };
                let end = SelectionEnd {
                    at: Some(point),
                    from: Some(press.from),
                    window,
                    kind,
                };
                self.scheduled = Some(if selects {
                    (SelectionGesture::Selected(end), at + SETTLE)
                } else {
                    (SelectionGesture::Click(end), at)
                });
            }
        }
    }

    /// When the waiting gesture is due, if one waits.
    pub fn next_due(&self) -> Option<Duration> {
        self.scheduled.map(|(_, due)| due)
    }

    /// Takes the waiting gesture once `now` (the origin of `feed`) has reached its time.
    pub fn due(&mut self, now: Duration) -> Option<SelectionGesture> {
        let (gesture, due) = self.scheduled?;
        (now >= due).then(|| {
            self.scheduled = None;
            gesture
        })
    }
}

fn distance(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

/// Whether `frame` covers one of `displays` (their frames): each of its edges lies within
/// `FULL_SCREEN_SLACK` of the same edge of that display.
pub fn covers_display(frame: ScreenRect, displays: &[ScreenRect]) -> bool {
    displays.iter().any(|display| near(frame, *display))
}

/// Whether every edge of `frame` lies within `FULL_SCREEN_SLACK` of the same edge of `other`.
fn near(frame: ScreenRect, other: ScreenRect) -> bool {
    let edges = |rect: ScreenRect| [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height];
    edges(frame)
        .into_iter()
        .zip(edges(other))
        .all(|(a, b)| (a - b).abs() <= FULL_SCREEN_SLACK)
}

/// What the window under a press at `from` did: `Moved` when any window whose frame, grown by
/// `EDGE`, holds `from` in `pressed` (the windows at the press, front to back) has another
/// frame in `released` (a window that closed meanwhile did not move); else where in the
/// frontmost window holding `from` the press landed. A window told full screen at the press or
/// at the release has no title bar, and a shift of its edges within `FULL_SCREEN_SLACK` is no
/// move (activating a full-screen window may redraw its frame).
pub fn press_window(
    from: (f64, f64),
    pressed: &[WindowFrame],
    released: &[WindowFrame],
) -> PressWindow {
    let later = |window: &WindowFrame| released.iter().find(|now| now.id == window.id);
    let covers = |window: &WindowFrame| {
        window.full_screen || later(window).is_some_and(|now| now.full_screen)
    };
    let holds = |window: &WindowFrame, margin: f64| {
        let frame = window.frame;
        from.0 >= frame.x - margin
            && from.0 <= frame.x + frame.width + margin
            && from.1 >= frame.y - margin
            && from.1 <= frame.y + frame.height + margin
    };
    let moved = pressed
        .iter()
        .filter(|window| holds(window, EDGE))
        .any(|window| {
            later(window).is_some_and(|now| {
                now.frame != window.frame && !(covers(window) && near(now.frame, window.frame))
            })
        });
    if moved {
        return PressWindow::Moved;
    }
    match pressed.iter().find(|window| holds(window, 0.0)) {
        Some(window) if from.1 < window.frame.y + TITLE_BAR && !covers(window) => {
            PressWindow::TitleBar
        }
        Some(_) => PressWindow::Content,
        None => PressWindow::Unknown,
    }
}

/// Feeds `events` (what the left button did and when) to a `SelectGesture` with
/// `double_click`, with `windows` (those on screen now, front to back) asked right after each
/// press and before each release, and calls
/// `on_gesture` with each gesture once it is due. Returns when every sender is gone, dropping
/// an end still waiting. Blocks: for its own thread.
pub fn pump_gestures(
    events: Receiver<(GestureInput, Instant)>,
    double_click: Duration,
    windows: impl Fn() -> Vec<WindowFrame>,
    on_gesture: impl Fn(SelectionGesture),
) {
    pump_gestures_except(events, double_click, || 1.0, windows, |_| false, on_gesture);
}

/// `pump_gestures` where `events` come in device pixels: each press asks `scale` (device pixels
/// per point; 1 until the first press) and turns its own point, its drags' and its release's
/// into points with it, so one gesture keeps one scale. A press at a point `ours` holds (a
/// window of Toolcrab's own, which a system-wide hook sees too) is dropped with its drags and
/// its release, as if it never came: it neither starts nor cancels a gesture.
pub fn pump_gestures_except(
    events: Receiver<(GestureInput, Instant)>,
    double_click: Duration,
    scale: impl Fn() -> f64,
    windows: impl Fn() -> Vec<WindowFrame>,
    ours: impl Fn((f64, f64)) -> bool,
    on_gesture: impl Fn(SelectionGesture),
) {
    let origin = Instant::now();
    let since = |instant: Instant| instant.saturating_duration_since(origin);
    let mut gesture = SelectGesture::new(double_click);
    let mut skipping = false;
    let mut held = 1.0;
    loop {
        let event = match gesture.next_due() {
            Some(due) => events.recv_timeout(due.saturating_sub(since(Instant::now()))),
            None => events.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let event = event.map(|(input, at)| {
            if matches!(input, GestureInput::Down { .. }) {
                held = scale();
            }
            (input.in_points(held), at)
        });
        match event {
            Ok((GestureInput::Down { at: point, .. }, _)) if ours(point) => skipping = true,
            Ok((GestureInput::Up { .. }, _)) if skipping => skipping = false,
            Ok((GestureInput::Drag { .. }, _)) if skipping => {}
            Ok((input @ GestureInput::Down { .. }, at)) => {
                skipping = false;
                gesture.feed(input, since(at));
                gesture.pressed_over(windows());
            }
            Ok((input @ GestureInput::Up { .. }, at)) => {
                gesture.released_over(windows());
                gesture.feed(input, since(at));
            }
            Ok((input, at)) => gesture.feed(input, since(at)),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if let Some(due) = gesture.due(since(Instant::now())) {
            on_gesture(due);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use GestureInput::{Down, Drag, Up};

    const DOUBLE: Duration = Duration::from_millis(500);

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    fn down(x: f64, y: f64) -> GestureInput {
        Down {
            at: (x, y),
            shift: false,
        }
    }

    /// Feeds `inputs` at their times, then reports the gesture that is due long after the last.
    fn ends(inputs: &[(GestureInput, u64)]) -> Option<SelectionGesture> {
        let mut gesture = SelectGesture::new(DOUBLE);
        for (input, at) in inputs {
            gesture.feed(*input, ms(*at));
        }
        released(gesture.due(ms(1_000_000)))
    }

    fn end_at(x: f64, y: f64) -> Option<SelectionGesture> {
        Some(SelectionGesture::Selected(SelectionEnd {
            at: Some((x, y)),
            ..SelectionEnd::default()
        }))
    }

    /// `gesture` with only where it ended, as `end_at` builds it; a click as `CLICK`.
    fn released(gesture: Option<SelectionGesture>) -> Option<SelectionGesture> {
        gesture.map(|gesture| match gesture {
            SelectionGesture::Selected(end) => SelectionGesture::Selected(SelectionEnd {
                at: end.at,
                ..SelectionEnd::default()
            }),
            SelectionGesture::Click(end) => SelectionGesture::Click(SelectionEnd {
                kind: end.kind,
                ..SelectionEnd::default()
            }),
        })
    }

    /// A click with only its kind, as `released` gives it.
    const CLICK: Option<SelectionGesture> = Some(SelectionGesture::Click(SelectionEnd {
        at: None,
        from: None,
        window: PressWindow::Unknown,
        kind: GestureKind::Click,
    }));

    #[test]
    fn a_plain_click_carries_both_points_and_the_window_verdict_and_is_due_at_its_release() {
        let front = window(1, 100.0, 100.0, 400.0, 300.0);
        let mut gesture = SelectGesture::new(DOUBLE);
        gesture.feed(down(200.0, 200.0), ms(1_000));
        gesture.pressed_over(vec![front]);
        gesture.released_over(vec![front]);
        gesture.feed(Up { at: (202.0, 201.0) }, ms(1_080));
        assert_eq!(gesture.next_due(), Some(ms(1_080)), "no settle");
        assert_eq!(
            gesture.due(ms(1_080)),
            Some(SelectionGesture::Click(SelectionEnd {
                at: Some((202.0, 201.0)),
                from: Some((200.0, 200.0)),
                window: PressWindow::Content,
                kind: GestureKind::Click,
            }))
        );
    }

    #[test]
    fn a_plain_click_selects_nothing_and_a_tiny_wobble_is_still_a_click() {
        assert_eq!(
            ends(&[(down(10.0, 10.0), 0), (Up { at: (10.0, 10.0) }, 90)]),
            CLICK
        );
        assert_eq!(
            ends(&[
                (down(10.0, 10.0), 0),
                (Drag { at: (13.0, 12.0) }, 30),
                (Up { at: (12.0, 11.0) }, 60),
            ]),
            CLICK,
            "moved 3.6 points at most"
        );
    }

    #[test]
    fn a_click_is_due_at_once_at_its_release_and_only_once() {
        let mut gesture = SelectGesture::new(DOUBLE);
        gesture.feed(down(10.0, 10.0), ms(1_000));
        assert_eq!(gesture.due(ms(5_000)), None, "not before the release");
        gesture.feed(Up { at: (10.0, 10.0) }, ms(1_090));
        assert_eq!(gesture.next_due(), Some(ms(1_090)));
        assert_eq!(gesture.due(ms(1_089)), None, "just before");
        assert_eq!(
            released(gesture.due(ms(1_090))),
            CLICK,
            "at the release, no settle"
        );
        assert_eq!(gesture.due(ms(1_091)), None, "taken");
        // The first click of a double click is a click; the second ends a selection.
        gesture.feed(down(10.0, 10.0), ms(1_200));
        gesture.feed(Up { at: (10.0, 10.0) }, ms(1_250));
        assert_eq!(released(gesture.due(ms(9_000))), end_at(10.0, 10.0));
    }

    #[test]
    fn a_drag_selects_from_the_threshold_on_in_any_direction() {
        let drag = |to: (f64, f64)| {
            ends(&[
                (down(100.0, 100.0), 0),
                (Drag { at: to }, 20),
                (Up { at: to }, 40),
            ])
        };
        assert_eq!(drag((103.99, 100.0)), CLICK, "just below");
        assert_eq!(
            drag((104.0, 100.0)),
            end_at(104.0, 100.0),
            "at the threshold"
        );
        assert_eq!(drag((100.0, 96.0)), end_at(100.0, 96.0), "upwards");
        assert_eq!(drag((97.2, 97.2)), CLICK, "diagonal, 3.96");
        assert_eq!(drag((97.0, 96.0)), end_at(97.0, 96.0), "diagonal, 5");
        assert_eq!(drag((350.0, 140.0)), end_at(350.0, 140.0), "a long drag");
    }

    #[test]
    fn a_drag_that_comes_back_to_its_start_still_selected() {
        assert_eq!(
            ends(&[
                (down(50.0, 50.0), 0),
                (Drag { at: (80.0, 50.0) }, 20),
                (Drag { at: (50.0, 50.0) }, 40),
                (Up { at: (50.0, 50.0) }, 60),
            ]),
            end_at(50.0, 50.0)
        );
    }

    #[test]
    fn the_release_point_alone_can_make_a_drag() {
        assert_eq!(
            ends(&[(down(0.0, 0.0), 0), (Up { at: (5.0, 0.0) }, 30)]),
            end_at(5.0, 0.0),
            "no drag event in between"
        );
    }

    #[test]
    fn a_double_click_selects_within_the_time_and_near_the_first_click() {
        let double = |gap: u64, second: (f64, f64)| {
            ends(&[
                (down(20.0, 20.0), 0),
                (Up { at: (20.0, 20.0) }, 60),
                (down(second.0, second.1), gap),
                (Up { at: second }, gap + 60),
            ])
        };
        assert_eq!(double(200, (20.0, 20.0)), end_at(20.0, 20.0), "middle");
        assert_eq!(double(500, (20.0, 20.0)), end_at(20.0, 20.0), "at the time");
        assert_eq!(double(501, (20.0, 20.0)), CLICK, "just after the time");
        assert_eq!(double(200, (23.9, 20.0)), end_at(23.9, 20.0), "just near");
        assert_eq!(
            double(200, (24.0, 20.0)),
            CLICK,
            "at the distance: a new click"
        );
    }

    #[test]
    fn the_gap_of_a_double_click_runs_from_press_to_press() {
        // A long first press uses up the double-click time.
        assert_eq!(
            ends(&[
                (down(0.0, 0.0), 0),
                (Up { at: (0.0, 0.0) }, 450),
                (down(0.0, 0.0), 550),
                (Up { at: (0.0, 0.0) }, 600),
            ]),
            CLICK
        );
    }

    #[test]
    fn a_triple_click_ends_a_selection_at_the_second_and_again_at_the_third_release() {
        let mut gesture = SelectGesture::new(DOUBLE);
        let point = (30.0, 30.0);
        for (index, start) in [0, 150, 300].into_iter().enumerate() {
            gesture.feed(down(point.0, point.1), ms(start));
            gesture.feed(Up { at: point }, ms(start + 50));
            let due = released(gesture.due(ms(start + 50 + SETTLE.as_millis() as u64)));
            let expected = if index > 0 { end_at(30.0, 30.0) } else { CLICK };
            assert_eq!(due, expected, "click {}", index + 1);
        }
        // A fourth press long after starts again from a single click.
        gesture.feed(down(point.0, point.1), ms(5_000));
        gesture.feed(Up { at: point }, ms(5_050));
        assert_eq!(released(gesture.due(ms(10_000))), CLICK);
    }

    #[test]
    fn a_drag_breaks_a_click_chain() {
        assert_eq!(
            ends(&[
                (down(0.0, 0.0), 0),
                (Up { at: (10.0, 0.0) }, 40),
                (down(0.0, 0.0), 100),
                (Up { at: (0.0, 0.0) }, 140),
            ]),
            CLICK,
            "the click after a drag is a first click"
        );
    }

    #[test]
    fn a_shift_click_extends_a_selection() {
        let shift = Down {
            at: (70.0, 5.0),
            shift: true,
        };
        assert_eq!(
            ends(&[(shift, 0), (Up { at: (70.0, 5.0) }, 40)]),
            end_at(70.0, 5.0)
        );
    }

    #[test]
    fn an_end_tells_a_plain_drag_from_clicks_and_shift() {
        let kinds = |inputs: &[(GestureInput, u64)]| {
            let mut gesture = SelectGesture::new(DOUBLE);
            let mut kinds = Vec::new();
            for (input, at) in inputs {
                gesture.feed(*input, ms(*at));
                if let Some(SelectionGesture::Selected(end)) = gesture.due(ms(*at) + SETTLE * 10) {
                    kinds.push(end.kind);
                }
            }
            kinds
        };
        let click = |at: u64| [(down(0.0, 0.0), at), (Up { at: (0.0, 0.0) }, at + 40)];
        let shift = Down {
            at: (0.0, 0.0),
            shift: true,
        };
        assert_eq!(
            kinds(&[(down(0.0, 0.0), 0), (Up { at: (40.0, 0.0) }, 40)]),
            [GestureKind::Drag],
            "a drag"
        );
        assert_eq!(
            kinds(&[click(0), click(100)].concat()),
            [GestureKind::Other],
            "a double click"
        );
        assert_eq!(
            kinds(&[click(0), click(100), click(200)].concat()),
            [GestureKind::Other, GestureKind::Other],
            "a triple click, at its second and third release"
        );
        assert_eq!(
            kinds(&[(shift, 0), (Up { at: (0.0, 0.0) }, 40)]),
            [GestureKind::Other],
            "a Shift-click"
        );
        assert_eq!(
            kinds(&[(shift, 0), (Up { at: (40.0, 0.0) }, 40)]),
            [GestureKind::Other],
            "a Shift-drag"
        );
        assert_eq!(
            kinds(
                &[
                    &click(0)[..],
                    &[
                        (down(0.0, 0.0), 100),
                        (Drag { at: (40.0, 0.0) }, 120),
                        (Up { at: (40.0, 0.0) }, 140),
                    ],
                ]
                .concat()
            ),
            [GestureKind::Other],
            "a double-click-and-drag"
        );
    }

    #[test]
    fn a_release_or_drag_without_its_press_is_ignored() {
        assert_eq!(ends(&[(Up { at: (0.0, 0.0) }, 0)]), None);
        assert_eq!(
            ends(&[(Drag { at: (90.0, 0.0) }, 0), (Up { at: (90.0, 0.0) }, 10)]),
            None,
            "the button was already down when the watch began"
        );
    }

    #[test]
    fn a_press_without_its_release_ends_nothing_and_the_next_press_starts_over() {
        assert_eq!(
            ends(&[(down(0.0, 0.0), 0), (Drag { at: (99.0, 0.0) }, 20)]),
            None
        );
        assert_eq!(
            ends(&[
                (down(0.0, 0.0), 0),
                (Drag { at: (99.0, 0.0) }, 20),
                (down(200.0, 0.0), 40),
                (Up { at: (200.0, 0.0) }, 60),
            ]),
            CLICK,
            "the lost release took the drag with it"
        );
    }

    #[test]
    fn an_end_is_due_only_after_it_settled_and_only_once() {
        let mut gesture = SelectGesture::new(DOUBLE);
        assert_eq!(gesture.next_due(), None);
        gesture.feed(down(0.0, 0.0), ms(1_000));
        gesture.feed(Up { at: (9.0, 0.0) }, ms(1_100));
        assert_eq!(gesture.next_due(), Some(ms(1_100) + SETTLE));
        assert_eq!(gesture.due(ms(1_179)), None, "just before");
        assert_eq!(
            released(gesture.due(ms(1_180))),
            end_at(9.0, 0.0),
            "at the time"
        );
        assert_eq!(gesture.due(ms(1_181)), None, "taken");
        assert_eq!(gesture.next_due(), None);
    }

    #[test]
    fn a_press_before_the_end_settled_cancels_it_and_the_newest_end_wins() {
        let mut gesture = SelectGesture::new(DOUBLE);
        gesture.feed(down(0.0, 0.0), ms(0));
        gesture.feed(Up { at: (40.0, 0.0) }, ms(100));
        gesture.feed(down(300.0, 0.0), ms(150));
        assert_eq!(gesture.next_due(), None, "the new press cancelled the read");
        assert_eq!(gesture.due(ms(180)), None);
        gesture.feed(Up { at: (360.0, 0.0) }, ms(170));
        assert_eq!(gesture.due(ms(249)), None);
        assert_eq!(released(gesture.due(ms(250))), end_at(360.0, 0.0));
        // A plain click right after a selection cancels its read: the click deselected it.
        gesture.feed(down(0.0, 0.0), ms(1_000));
        gesture.feed(Up { at: (40.0, 0.0) }, ms(1_100));
        gesture.feed(down(500.0, 500.0), ms(1_120));
        gesture.feed(Up { at: (500.0, 500.0) }, ms(1_140));
        assert_eq!(released(gesture.due(ms(9_000))), CLICK);
    }

    #[test]
    fn equal_or_backward_times_count_as_no_time_passed() {
        assert_eq!(
            ends(&[
                (down(0.0, 0.0), 0),
                (Up { at: (0.0, 0.0) }, 0),
                (down(0.0, 0.0), 0),
                (Up { at: (0.0, 0.0) }, 0),
            ]),
            end_at(0.0, 0.0),
            "equal times: a double click"
        );
        assert_eq!(
            ends(&[
                (down(0.0, 0.0), 700),
                (Up { at: (0.0, 0.0) }, 750),
                (down(0.0, 0.0), 300),
                (Up { at: (0.0, 0.0) }, 320),
            ]),
            end_at(0.0, 0.0),
            "the clock went back: still a double click"
        );
        let mut gesture = SelectGesture::new(DOUBLE);
        gesture.feed(down(0.0, 0.0), ms(500));
        gesture.feed(Up { at: (9.0, 0.0) }, ms(400));
        assert_eq!(gesture.due(ms(479)), None);
        assert_eq!(
            released(gesture.due(ms(480))),
            end_at(9.0, 0.0),
            "due from its release"
        );
    }

    #[test]
    fn the_pump_reports_a_settled_end_once_and_stops_with_its_senders() {
        let (events, inputs) = std::sync::mpsc::channel();
        let (ends, reported) = std::sync::mpsc::channel();
        let pumping = std::thread::spawn(move || {
            pump_gestures(inputs, DOUBLE, Vec::new, move |end| ends.send(end).unwrap());
        });
        let start = Instant::now();
        events.send((down(0.0, 0.0), start)).unwrap();
        events.send((Up { at: (12.0, 0.0) }, start)).unwrap();
        let end = reported.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(released(Some(end)), end_at(12.0, 0.0));
        assert!(start.elapsed() >= SETTLE, "not before it settled");
        events.send((down(0.0, 0.0), start)).unwrap();
        events.send((Up { at: (1.0, 0.0) }, start)).unwrap();
        let click = reported.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(released(Some(click)), CLICK, "a click is reported too");
        // A cancelled end and a waiting one are never reported; far-off times keep them waiting.
        let later = Instant::now() + Duration::from_secs(60);
        events.send((down(0.0, 0.0), later)).unwrap();
        events.send((Up { at: (12.0, 0.0) }, later)).unwrap();
        events.send((down(50.0, 0.0), later)).unwrap();
        events.send((Up { at: (80.0, 0.0) }, later)).unwrap();
        drop(events);
        pumping.join().unwrap();
        assert!(reported.try_recv().is_err());
    }

    fn window(id: u32, x: f64, y: f64, width: f64, height: f64) -> WindowFrame {
        WindowFrame {
            id,
            frame: crate::ScreenRect {
                x,
                y,
                width,
                height,
            },
            full_screen: false,
        }
    }

    /// `window` as an OS layer that tells a window covering one of `displays` full screen.
    fn told(window: WindowFrame, displays: &[ScreenRect]) -> WindowFrame {
        WindowFrame {
            full_screen: covers_display(window.frame, displays),
            ..window
        }
    }

    #[test]
    fn a_press_tells_the_title_bar_from_the_content_of_the_frontmost_window_holding_it() {
        let front = window(1, 100.0, 100.0, 400.0, 300.0);
        let behind = window(2, 0.0, 0.0, 1000.0, 800.0);
        let both = [front, behind];
        let at = |y: f64| press_window((200.0, y), &both, &both);
        assert_eq!(at(100.0), PressWindow::TitleBar, "the top edge");
        assert_eq!(at(127.9), PressWindow::TitleBar, "just inside the bar");
        assert_eq!(at(128.0), PressWindow::Content, "just below the bar");
        assert_eq!(at(400.0), PressWindow::Content, "the bottom edge");
        assert_eq!(
            at(410.0),
            PressWindow::Content,
            "below the front window: the content of the one behind"
        );
        assert_eq!(
            press_window((200.0, 20.0), &both, &both),
            PressWindow::TitleBar,
            "the title bar of the one behind"
        );
        assert_eq!(
            press_window((2000.0, 20.0), &both, &both),
            PressWindow::Unknown,
            "in no window"
        );
        assert_eq!(press_window((200.0, 200.0), &[], &[]), PressWindow::Unknown);
    }

    #[test]
    fn a_window_that_moved_or_resized_under_the_press_is_told() {
        let before = window(1, 100.0, 100.0, 400.0, 300.0);
        let moved = window(1, 150.0, 120.0, 400.0, 300.0);
        let resized = window(1, 100.0, 100.0, 460.0, 300.0);
        let other = window(2, 600.0, 600.0, 100.0, 100.0);
        let other_moved = window(2, 650.0, 600.0, 100.0, 100.0);
        let press = |from: (f64, f64), released: &[WindowFrame]| {
            press_window(from, &[before, other], released)
        };
        assert_eq!(press((110.0, 105.0), &[moved, other]), PressWindow::Moved);
        assert_eq!(press((300.0, 300.0), &[resized, other]), PressWindow::Moved);
        assert_eq!(
            press((500.0 + EDGE, 300.0), &[resized, other]),
            PressWindow::Moved,
            "grabbed just outside its edge"
        );
        assert_eq!(
            press((500.0 + EDGE + 0.1, 300.0), &[resized, other]),
            PressWindow::Unknown,
            "too far outside: another window's business"
        );
        assert_eq!(
            press((300.0, 300.0), &[before, other_moved]),
            PressWindow::Content,
            "a window far from the press moved"
        );
        assert_eq!(
            press((300.0, 300.0), &[other]),
            PressWindow::Content,
            "closed meanwhile, not moved"
        );
    }

    fn rect(x: f64, y: f64, width: f64, height: f64) -> ScreenRect {
        window(0, x, y, width, height).frame
    }

    #[test]
    fn a_full_screen_window_has_no_title_bar_and_a_redraw_of_its_frame_is_no_move() {
        let display = [rect(0.0, 0.0, 1024.0, 768.0)];
        let top = (100.0, 5.0);
        let press = |pressed: WindowFrame, released: WindowFrame| {
            press_window(top, &[told(pressed, &display)], &[told(released, &display)])
        };
        let full = window(1, 0.0, 0.0, 1024.0, 768.0);
        let short_by = |points: f64| window(1, 0.0, 0.0, 1024.0, 768.0 - points);
        assert_eq!(press(full, full), PressWindow::Content);
        assert_eq!(
            press(short_by(1.0), full),
            PressWindow::Content,
            "activated, its frame grew by the point it lacked"
        );
        assert_eq!(press(short_by(1.0), short_by(1.0)), PressWindow::Content);
        assert_eq!(
            press(short_by(FULL_SCREEN_SLACK), short_by(FULL_SCREEN_SLACK)),
            PressWindow::Content,
            "the slack itself still covers"
        );
        assert_eq!(
            press(short_by(2.5), short_by(2.5)),
            PressWindow::TitleBar,
            "past the slack: a window like any other"
        );
        assert_eq!(
            press(short_by(3.0), short_by(1.0)),
            PressWindow::Content,
            "covers only at the release"
        );
        assert_eq!(
            press(short_by(2.5), short_by(0.0)),
            PressWindow::Moved,
            "a change past the slack moved it"
        );
        assert_eq!(
            press(full, window(1, 100.0, 50.0, 800.0, 600.0)),
            PressWindow::Moved,
            "dragged away from full size"
        );
        assert_eq!(
            press(full, window(1, 3.0, 0.0, 1024.0, 768.0)),
            PressWindow::Moved,
            "shifted past the slack"
        );
        assert_eq!(
            press_window(top, &[full], &[full]),
            PressWindow::TitleBar,
            "not told full screen: judged as before"
        );
    }

    #[test]
    fn a_maximised_window_above_a_taskbar_keeps_its_title_bar_and_its_moves() {
        let display = [rect(0.0, 0.0, 1024.0, 768.0)];
        let maximised = window(1, 0.0, 0.0, 1024.0, 728.0);
        let grown = window(1, 0.0, 0.0, 1024.0, 729.0);
        let press = |from: (f64, f64), released: WindowFrame| {
            press_window(
                from,
                &[told(maximised, &display)],
                &[told(released, &display)],
            )
        };
        assert_eq!(press((100.0, 5.0), maximised), PressWindow::TitleBar);
        assert_eq!(press((100.0, 300.0), maximised), PressWindow::Content);
        assert_eq!(
            press((100.0, 300.0), grown),
            PressWindow::Moved,
            "one point is a move for a window that covers no display"
        );
    }

    #[test]
    fn a_maximised_window_the_size_of_its_display_is_not_told_full_screen_and_keeps_both_rules() {
        // No taskbar takes room (it hides itself, or a second display has none).
        let maximised = window(1, 0.0, 0.0, 1024.0, 768.0);
        let redrawn = window(1, 0.0, 0.0, 1024.0, 767.0);
        assert_eq!(
            press_window((100.0, 5.0), &[maximised], &[maximised]),
            PressWindow::TitleBar,
            "a tab dragged on its title bar"
        );
        assert_eq!(
            press_window((100.0, 300.0), &[maximised], &[maximised]),
            PressWindow::Content
        );
        assert_eq!(
            press_window((100.0, 300.0), &[maximised], &[redrawn]),
            PressWindow::Moved,
            "one point is a move"
        );
        let full = WindowFrame {
            full_screen: true,
            ..maximised
        };
        assert_eq!(
            press_window((100.0, 5.0), &[maximised], &[full]),
            PressWindow::Content,
            "told full screen at the release only"
        );
        assert_eq!(
            press_window((100.0, 5.0), &[full], &[maximised]),
            PressWindow::Content,
            "told full screen at the press only"
        );
    }

    #[test]
    fn on_two_displays_a_window_covers_one_of_them_or_none() {
        let left = rect(-1920.0, -312.0, 1920.0, 1080.0);
        let primary = rect(0.0, 0.0, 1024.0, 768.0);
        let displays = [primary, left];
        let at = |frame: WindowFrame, from: (f64, f64)| {
            let frame = told(frame, &displays);
            press_window(from, &[frame], &[frame])
        };
        let on_left = window(1, -1920.0, -312.0, 1920.0, 1080.0);
        assert_eq!(at(on_left, (-1000.0, -300.0)), PressWindow::Content);
        let primary_sized_on_left = window(1, -1920.0, -312.0, 1024.0, 768.0);
        assert_eq!(
            at(primary_sized_on_left, (-1000.0, -300.0)),
            PressWindow::TitleBar,
            "the size of one display at the place of the other covers neither"
        );
        let across = window(1, -1920.0, -312.0, 2944.0, 1080.0);
        assert_eq!(
            at(across, (-1000.0, -300.0)),
            PressWindow::TitleBar,
            "spans both"
        );
        let redrawn = window(1, -1920.0, -312.0, 1920.0, 1079.0);
        assert_eq!(
            press_window(
                (-1000.0, -300.0),
                &[told(on_left, &displays)],
                &[told(redrawn, &displays)]
            ),
            PressWindow::Content
        );
    }

    #[test]
    fn a_window_in_front_of_a_full_screen_one_is_judged_as_before() {
        let displays = [rect(0.0, 0.0, 1024.0, 768.0)];
        let dialog = window(2, 200.0, 200.0, 400.0, 300.0);
        let dialog_moved = window(2, 201.0, 200.0, 400.0, 300.0);
        let full = told(window(1, 0.0, 0.0, 1024.0, 768.0), &displays);
        let full_redrawn = told(window(1, 0.0, 0.0, 1024.0, 767.0), &displays);
        assert_eq!(
            press_window((300.0, 210.0), &[dialog, full], &[dialog, full_redrawn]),
            PressWindow::TitleBar,
            "the dialog's title bar; the full-screen window behind did not move"
        );
        assert_eq!(
            press_window((300.0, 300.0), &[dialog, full], &[dialog_moved, full]),
            PressWindow::Moved,
            "the dialog moved"
        );
    }

    #[test]
    fn the_pump_takes_the_full_screen_window_as_the_windows_tell_it() {
        let (events, inputs) = std::sync::mpsc::channel();
        let (ends, reported) = std::sync::mpsc::channel();
        let pumping = std::thread::spawn(move || {
            let windows = || {
                let full = window(7, 0.0, 0.0, 1024.0, 768.0);
                vec![told(full, &[rect(0.0, 0.0, 1024.0, 768.0)])]
            };
            pump_gestures(inputs, DOUBLE, windows, move |end| ends.send(end).unwrap());
        });
        let start = Instant::now();
        events.send((down(100.0, 10.0), start)).unwrap();
        events.send((Up { at: (130.0, 10.0) }, start)).unwrap();
        let Ok(SelectionGesture::Selected(end)) = reported.recv_timeout(Duration::from_secs(5))
        else {
            panic!("no end");
        };
        assert_eq!(
            end.window,
            PressWindow::Content,
            "full screen: no title bar"
        );
        drop(events);
        pumping.join().unwrap();
    }

    #[test]
    fn a_press_on_our_own_window_neither_starts_nor_cancels_a_gesture() {
        let (events, inputs) = std::sync::mpsc::channel();
        let (ends, reported) = std::sync::mpsc::channel();
        let pumping = std::thread::spawn(move || {
            let ours = |at: (f64, f64)| at.0 >= 1000.0;
            pump_gestures_except(
                inputs,
                DOUBLE,
                || 1.0,
                Vec::new,
                ours,
                move |end| ends.send(end).unwrap(),
            );
        });
        let start = Instant::now();
        // A drag on our window, then a drag in the app whose end the next own click must not
        // cancel; the own click's release would else make a click of its own.
        events.send((down(1000.0, 0.0), start)).unwrap();
        events.send((Drag { at: (1050.0, 0.0) }, start)).unwrap();
        events.send((Up { at: (1050.0, 0.0) }, start)).unwrap();
        events.send((down(0.0, 0.0), start)).unwrap();
        events.send((Up { at: (30.0, 0.0) }, start)).unwrap();
        events.send((down(1000.0, 0.0), start)).unwrap();
        events.send((Up { at: (1000.0, 0.0) }, start)).unwrap();
        let end = reported.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            released(Some(end)),
            end_at(30.0, 0.0),
            "the app's drag only"
        );
        // Right after an own press, a press in the app counts again, a click included.
        events.send((down(5.0, 5.0), start)).unwrap();
        events.send((Up { at: (5.0, 5.0) }, start)).unwrap();
        let click = reported.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(released(Some(click)), CLICK);
        drop(events);
        pumping.join().unwrap();
        assert!(reported.try_recv().is_err(), "nothing from our own window");
    }

    #[test]
    fn the_pump_turns_pixels_into_points_with_the_scale_each_press_read() {
        let (events, inputs) = std::sync::mpsc::channel();
        let (ends, reported) = std::sync::mpsc::channel();
        let (seen, ours_saw) = std::sync::mpsc::channel();
        let scales = std::sync::Mutex::new(vec![1.0, 1.5, 2.0].into_iter());
        let pumping = std::thread::spawn(move || {
            // Each press reads the next scale; a read between press and release would show.
            let scale = || scales.lock().unwrap().next().unwrap_or(1.0);
            let ours = move |at: (f64, f64)| {
                seen.send(at).unwrap();
                false
            };
            pump_gestures_except(inputs, DOUBLE, scale, Vec::new, ours, move |end| {
                ends.send(end).unwrap()
            });
        });
        let start = Instant::now();
        let ended = |from: (f64, f64), at: (f64, f64)| {
            events.send((down(from.0, from.1), start)).unwrap();
            events.send((Drag { at }, start)).unwrap();
            events.send((Up { at }, start)).unwrap();
            let Ok(SelectionGesture::Selected(end)) = reported.recv_timeout(Duration::from_secs(5))
            else {
                panic!("no end");
            };
            (end.from, end.at)
        };
        assert_eq!(
            ended((300.0, 150.0), (330.0, 150.0)),
            (Some((300.0, 150.0)), Some((330.0, 150.0))),
            "at one scale the pixels are the points"
        );
        assert_eq!(
            ended((300.0, 150.0), (330.0, 150.0)),
            (Some((200.0, 100.0)), Some((220.0, 100.0))),
            "press, drag and release at the scale of their press"
        );
        assert_eq!(
            ended((-3840.0, 0.0), (-3800.0, 0.0)),
            (Some((-1920.0, 0.0)), Some((-1900.0, 0.0))),
            "left of the primary display, at the next press's scale"
        );
        assert_eq!(
            ours_saw.try_iter().collect::<Vec<_>>(),
            [(300.0, 150.0), (200.0, 100.0), (-1920.0, 0.0)],
            "a press is told ours or not in points"
        );
        drop(events);
        pumping.join().unwrap();
    }

    #[test]
    fn the_pump_asks_the_windows_at_each_press_and_release_and_tells_a_move() {
        let (events, inputs) = std::sync::mpsc::channel();
        let (ends, reported) = std::sync::mpsc::channel();
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = asked.clone();
        let pumping = std::thread::spawn(move || {
            let windows = move || {
                // Each second answer is the window dragged 30 points to the right.
                let n = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                vec![window(7, (n % 2) as f64 * 30.0, 0.0, 300.0, 200.0)]
            };
            pump_gestures(inputs, DOUBLE, windows, move |end| ends.send(end).unwrap());
        });
        let start = Instant::now();
        events.send((down(100.0, 10.0), start)).unwrap();
        events.send((Drag { at: (130.0, 10.0) }, start)).unwrap();
        events.send((Up { at: (130.0, 10.0) }, start)).unwrap();
        let Ok(SelectionGesture::Selected(end)) = reported.recv_timeout(Duration::from_secs(5))
        else {
            panic!("no end");
        };
        assert_eq!(end.from, Some((100.0, 10.0)));
        assert_eq!(end.at, Some((130.0, 10.0)));
        assert_eq!(end.window, PressWindow::Moved);
        assert_eq!(
            asked.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "a drag asks none"
        );
        drop(events);
        pumping.join().unwrap();
    }
}
