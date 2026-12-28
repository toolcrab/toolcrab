//! When a shown pill closes: a press outside it, a key press, a newer gesture, another app
//! coming to the front, its time running out while the pointer is not over it, the switch going
//! off, one of its buttons clicked, or its Close button. Pure: the time is passed in.

use std::time::{Duration, Instant};

use toolcrab_platform::ScreenRect;

/// The time a pill has when it shows; after the pointer leaves it, the time left runs on, at
/// least [`FLOOR`].
pub const TIMEOUT: Duration = Duration::from_secs(6);

/// The least time a pill has when the pointer leaves it.
pub const FLOOR: Duration = Duration::from_secs(2);

/// The time a shown pill has: `left`, counted from `running`; standing while `running` is
/// `None` (the pointer over it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Countdown {
    pub left: Duration,
    pub running: Option<Instant>,
}

impl Countdown {
    /// The part of [`TIMEOUT`] the pill still has at `now`, from 1.0 down to 0.0.
    pub fn fraction(self, now: Instant) -> f32 {
        let gone = self
            .running
            .map_or(Duration::ZERO, |since| now.saturating_duration_since(since));
        let left = self.left.saturating_sub(gone).min(TIMEOUT);
        left.as_secs_f32() / TIMEOUT.as_secs_f32()
    }
}

/// Why a pill closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseReason {
    /// A press outside its frame.
    OutsidePress,
    /// A key went down.
    KeyPress,
    /// A newer gesture was counted, or a newer pill replaced it.
    NewGesture,
    /// Another app came to the front.
    AppSwitch,
    /// Its time ran out ([`TIMEOUT`]).
    Timeout,
    /// The pill was switched off.
    SwitchedOff,
    /// One of its buttons was clicked.
    Clicked,
    /// Its Close button was clicked.
    Dismissed,
}

impl CloseReason {
    /// The reason in the log's words.
    pub fn name(self) -> &'static str {
        match self {
            Self::OutsidePress => "a press outside",
            Self::KeyPress => "a key press",
            Self::NewGesture => "a newer gesture",
            Self::AppSwitch => "another app in front",
            Self::Timeout => "its time ran out",
            Self::SwitchedOff => "switched off",
            Self::Clicked => "a button clicked",
            Self::Dismissed => "dismissed",
        }
    }

    /// Whether the hub forgets the copied text of the pill's gesture at this close; a click
    /// leaves it to the button, which still fetches it.
    pub fn forgets(self) -> bool {
        self != Self::Clicked
    }
}

/// What happened to a shown pill.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event {
    /// A pointer button went down at this point (global points).
    Pressed((f64, f64)),
    /// A key went down.
    KeyDown,
    /// The hub counted this many gestures.
    Counted(u64),
    /// Another app came to the front.
    AppSwitched,
    /// The pointer moved to this point.
    Moved((f64, f64)),
    /// Time passed: a close that is due happens now.
    Tick,
    SwitchedOff,
    Clicked,
    Dismissed,
}

/// A pill that closed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Closed {
    pub reason: CloseReason,
    /// The gesture count it was shown for.
    pub gestures: u64,
    pub shown_for: Duration,
}

/// The pill shown now, if any, and when it closes.
#[derive(Debug, Default)]
pub struct Closer {
    open: Option<Open>,
}

#[derive(Debug)]
struct Open {
    gestures: u64,
    frame: ScreenRect,
    since: Instant,
    /// The time it may still stay while the pointer is not over it, counted from `running`.
    left: Duration,
    /// Since when its time runs; `None` while the pointer is over it.
    running: Option<Instant>,
}

impl Closer {
    /// Shows a pill for the gesture counted `gestures` at `frame`; the one shown before closes
    /// as [`CloseReason::NewGesture`].
    pub fn show(&mut self, gestures: u64, frame: ScreenRect, now: Instant) -> Option<Closed> {
        let replaced = self.close(CloseReason::NewGesture, now);
        self.open = Some(Open {
            gestures,
            frame,
            since: now,
            left: TIMEOUT,
            running: Some(now),
        });
        replaced
    }

    /// When the pill shown now times out; `None` while nothing is shown or the pointer is over
    /// it.
    pub fn deadline(&self) -> Option<Instant> {
        let open = self.open.as_ref()?;
        open.running.map(|since| since + open.left)
    }

    /// The time the pill shown now has; `None` while nothing is shown.
    pub fn countdown(&self) -> Option<Countdown> {
        let open = self.open.as_ref()?;
        Some(Countdown {
            left: open.left,
            running: open.running,
        })
    }

    /// Takes `event` at `now`; the pill that closed, if one did. A move over the pill stops its
    /// time and a move off it lets the time left run on, at least [`FLOOR`].
    pub fn on(&mut self, event: Event, now: Instant) -> Option<Closed> {
        let open = self.open.as_mut()?;
        let reason = match event {
            Event::Pressed(at) if !open.frame.contains(at) => CloseReason::OutsidePress,
            Event::KeyDown => CloseReason::KeyPress,
            Event::Counted(gestures) if gestures > open.gestures => CloseReason::NewGesture,
            Event::AppSwitched => CloseReason::AppSwitch,
            Event::Moved(at) => {
                open.pointer_at(at, now);
                return None;
            }
            Event::Tick if open.running.is_some_and(|since| now >= since + open.left) => {
                CloseReason::Timeout
            }
            Event::SwitchedOff => CloseReason::SwitchedOff,
            Event::Clicked => CloseReason::Clicked,
            Event::Dismissed => CloseReason::Dismissed,
            Event::Pressed(_) | Event::Counted(_) | Event::Tick => return None,
        };
        self.close(reason, now)
    }

    /// Gives the pill shown now a new `frame` (its layout changed) and keeps its time; with the
    /// pointer last seen at `pointer`, the time stops or runs on as at a move there.
    pub fn reframe(&mut self, frame: ScreenRect, pointer: Option<(f64, f64)>, now: Instant) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        open.frame = frame;
        if let Some(at) = pointer {
            open.pointer_at(at, now);
        }
    }

    fn close(&mut self, reason: CloseReason, now: Instant) -> Option<Closed> {
        let open = self.open.take()?;
        Some(Closed {
            reason,
            gestures: open.gestures,
            shown_for: now.saturating_duration_since(open.since),
        })
    }
}

impl Open {
    /// The pointer is at `at`: over the frame the time stops; off it the time left runs on, at
    /// least [`FLOOR`].
    fn pointer_at(&mut self, at: (f64, f64), now: Instant) {
        let over = self.frame.contains(at);
        match self.running {
            Some(since) if over => {
                self.left = self
                    .left
                    .saturating_sub(now.saturating_duration_since(since));
                self.running = None;
            }
            None if !over => {
                self.left = self.left.max(FLOOR);
                self.running = Some(now);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: ScreenRect = ScreenRect {
        x: 100.0,
        y: 200.0,
        width: 180.0,
        height: 36.0,
    };
    const INSIDE: (f64, f64) = (150.0, 210.0);
    const OUTSIDE: (f64, f64) = (50.0, 210.0);

    impl Closer {
        fn shown(&self) -> Option<u64> {
            self.open.as_ref().map(|open| open.gestures)
        }

        fn frame(&self) -> Option<ScreenRect> {
            self.open.as_ref().map(|open| open.frame)
        }
    }

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    /// A closer showing the pill for gesture 3 at `FRAME` since `start`.
    fn shown(start: Instant) -> Closer {
        let mut closer = Closer::default();
        assert_eq!(closer.show(3, FRAME, start), None, "nothing shown before");
        closer
    }

    fn closed(reason: CloseReason, shown_for: Duration) -> Option<Closed> {
        Some(Closed {
            reason,
            gestures: 3,
            shown_for,
        })
    }

    #[test]
    fn a_press_outside_closes_at_once_and_one_inside_or_on_an_edge_does_not() {
        let start = Instant::now();
        let mut closer = shown(start);
        for at in [INSIDE, (FRAME.x, FRAME.y)] {
            assert_eq!(
                closer.on(Event::Pressed(at), start + ms(10)),
                None,
                "{at:?}"
            );
        }
        assert_eq!(closer.shown(), Some(3));
        assert_eq!(
            closer.on(Event::Pressed(OUTSIDE), start + ms(20)),
            closed(CloseReason::OutsidePress, ms(20))
        );
        assert_eq!(closer.shown(), None);
        let edge = (FRAME.x + FRAME.width, FRAME.y);
        let mut closer = shown(start);
        assert_eq!(
            closer.on(Event::Pressed(edge), start),
            closed(CloseReason::OutsidePress, Duration::ZERO),
            "the right edge is outside"
        );
    }

    #[test]
    fn only_a_newer_gesture_closes() {
        let start = Instant::now();
        let mut closer = shown(start);
        for count in [2, 3] {
            assert_eq!(closer.on(Event::Counted(count), start), None, "{count}");
        }
        assert_eq!(
            closer.on(Event::Counted(4), start + ms(5)),
            closed(CloseReason::NewGesture, ms(5))
        );
    }

    #[test]
    fn a_new_show_replaces_the_shown_pill_as_a_newer_gesture() {
        let start = Instant::now();
        let mut closer = shown(start);
        let other = ScreenRect { x: 500.0, ..FRAME };
        assert_eq!(
            closer.show(4, other, start + ms(40)),
            closed(CloseReason::NewGesture, ms(40))
        );
        assert_eq!((closer.shown(), closer.frame()), (Some(4), Some(other)));
        assert_eq!(
            closer.deadline(),
            Some(start + ms(40) + TIMEOUT),
            "a new time"
        );
    }

    #[test]
    fn another_app_the_switch_and_a_click_close_with_their_reasons() {
        let start = Instant::now();
        for (event, reason) in [
            (Event::AppSwitched, CloseReason::AppSwitch),
            (Event::KeyDown, CloseReason::KeyPress),
            (Event::SwitchedOff, CloseReason::SwitchedOff),
            (Event::Clicked, CloseReason::Clicked),
            (Event::Dismissed, CloseReason::Dismissed),
        ] {
            let mut closer = shown(start);
            assert_eq!(closer.on(event, start + ms(7)), closed(reason, ms(7)));
        }
    }

    #[test]
    fn every_close_but_a_click_forgets_the_copied_text() {
        use CloseReason::*;
        let reasons = [
            OutsidePress,
            KeyPress,
            NewGesture,
            AppSwitch,
            Timeout,
            SwitchedOff,
            Clicked,
        ];
        let forgets: Vec<bool> = reasons.iter().map(|reason| reason.forgets()).collect();
        assert_eq!(forgets, [true, true, true, true, true, true, false]);
        assert!(Dismissed.forgets(), "a Close leaves no button to fetch it");
    }

    #[test]
    fn it_times_out_after_its_time_and_not_before() {
        let start = Instant::now();
        let mut closer = shown(start);
        assert_eq!(closer.deadline(), Some(start + TIMEOUT));
        let early = start + TIMEOUT - ms(1);
        assert_eq!(closer.on(Event::Tick, early), None, "not yet");
        assert_eq!(
            closer.on(Event::Tick, start + TIMEOUT),
            closed(CloseReason::Timeout, TIMEOUT)
        );
        assert_eq!(closer.deadline(), None);
    }

    #[test]
    fn the_time_stops_over_the_pill_and_runs_on_with_what_was_left() {
        let start = Instant::now();
        let mut closer = shown(start);
        assert_eq!(closer.on(Event::Moved(OUTSIDE), start + ms(500)), None);
        assert_eq!(
            closer.deadline(),
            Some(start + TIMEOUT),
            "a move off it changes nothing"
        );
        assert_eq!(closer.on(Event::Moved(INSIDE), start + ms(1000)), None);
        assert_eq!(closer.deadline(), None, "stopped over it");
        let long_after = start + TIMEOUT * 3;
        assert_eq!(
            closer.on(Event::Tick, long_after),
            None,
            "no timeout over it"
        );
        assert_eq!(closer.on(Event::Moved(INSIDE), long_after), None);
        assert_eq!(closer.deadline(), None, "still over it");
        assert_eq!(closer.on(Event::Moved(OUTSIDE), long_after), None);
        let left = TIMEOUT - ms(1000);
        assert_eq!(
            closer.deadline(),
            Some(long_after + left),
            "the time left, not anew"
        );
        assert_eq!(closer.on(Event::Tick, long_after + left - ms(1)), None);
        assert_eq!(
            closer.on(Event::Tick, long_after + left),
            closed(CloseReason::Timeout, TIMEOUT * 3 + left)
        );
    }

    #[test]
    fn a_pill_left_with_less_than_the_floor_runs_on_with_the_floor() {
        let start = Instant::now();
        for (over_at, left) in [
            (TIMEOUT - ms(500), FLOOR),
            (TIMEOUT - FLOOR, FLOOR),
            (TIMEOUT - FLOOR - ms(1), FLOOR + ms(1)),
            (TIMEOUT + ms(300), FLOOR),
        ] {
            let mut closer = shown(start);
            assert_eq!(closer.on(Event::Moved(INSIDE), start + over_at), None);
            let off = start + TIMEOUT * 2;
            assert_eq!(closer.on(Event::Moved(OUTSIDE), off), None);
            assert_eq!(closer.deadline(), Some(off + left), "{over_at:?}");
            assert_eq!(closer.on(Event::Tick, off + left - ms(1)), None);
            assert_eq!(
                closer.on(Event::Tick, off + left),
                closed(CloseReason::Timeout, TIMEOUT * 2 + left),
                "{over_at:?}"
            );
        }
    }

    #[test]
    fn the_countdown_is_full_at_show_stands_over_the_pill_and_steps_up_to_the_floor() {
        let start = Instant::now();
        let mut closer = shown(start);
        let countdown = closer.countdown().unwrap();
        assert_eq!(
            countdown,
            Countdown {
                left: TIMEOUT,
                running: Some(start)
            }
        );
        let fractions: Vec<f32> = [Duration::ZERO, ms(3000), TIMEOUT, TIMEOUT * 2]
            .into_iter()
            .map(|after| countdown.fraction(start + after))
            .collect();
        assert_eq!(fractions, [1.0, 0.5, 0.0, 0.0], "full, half, empty");
        assert_eq!(closer.on(Event::Moved(INSIDE), start + ms(5000)), None);
        let stopped = closer.countdown().unwrap();
        assert_eq!(stopped.running, None);
        for later in [ms(5000), ms(9000), TIMEOUT * 10] {
            assert_eq!(stopped.fraction(start + later), 1.0 / 6.0, "stands");
        }
        let off = start + ms(9000);
        assert_eq!(closer.on(Event::Moved(OUTSIDE), off), None);
        let stepped = closer.countdown().unwrap();
        assert_eq!(stepped.fraction(off), 2.0 / 6.0, "up to the floor once");
        assert_eq!(stepped.fraction(off + ms(1000)), 1.0 / 6.0);
        assert_eq!(stepped.fraction(off + FLOOR), 0.0);
        assert!(closer.on(Event::Dismissed, off).is_some());
        assert_eq!(closer.countdown(), None, "nothing shown");
    }

    #[test]
    fn a_closer_with_nothing_shown_takes_every_event_as_nothing() {
        let now = Instant::now();
        let mut closer = Closer::default();
        for event in [
            Event::Pressed(OUTSIDE),
            Event::KeyDown,
            Event::Counted(9),
            Event::AppSwitched,
            Event::Moved(INSIDE),
            Event::Tick,
            Event::SwitchedOff,
            Event::Clicked,
            Event::Dismissed,
        ] {
            assert_eq!(closer.on(event, now + TIMEOUT * 2), None, "{event:?}");
        }
        assert_eq!((closer.shown(), closer.deadline()), (None, None));
    }

    #[test]
    fn a_closed_pill_takes_no_more_events() {
        let start = Instant::now();
        let mut closer = shown(start);
        assert!(closer.on(Event::AppSwitched, start).is_some());
        assert_eq!(closer.on(Event::Pressed(OUTSIDE), start), None);
        assert_eq!(closer.on(Event::Tick, start + TIMEOUT), None);
        assert_eq!(closer.on(Event::Dismissed, start), None);
    }

    #[test]
    fn a_close_click_closes_over_the_pill_and_with_its_time_stopped() {
        let start = Instant::now();
        let mut closer = shown(start);
        assert_eq!(closer.on(Event::Moved(INSIDE), start + ms(5)), None);
        assert_eq!(closer.deadline(), None, "stopped over it");
        assert_eq!(
            closer.on(Event::Dismissed, start + ms(9)),
            closed(CloseReason::Dismissed, ms(9))
        );
        assert_eq!((closer.shown(), closer.deadline()), (None, None));
    }

    #[test]
    fn a_key_closes_at_once_over_the_pill_and_with_its_time_stopped() {
        let start = Instant::now();
        let mut closer = shown(start);
        assert_eq!(
            closer.on(Event::KeyDown, start + ms(3)),
            closed(CloseReason::KeyPress, ms(3)),
            "well before its time"
        );
        let mut closer = shown(start);
        assert_eq!(closer.on(Event::Moved(INSIDE), start + ms(5)), None);
        assert_eq!(closer.deadline(), None, "stopped over it");
        assert_eq!(
            closer.on(Event::KeyDown, start + TIMEOUT * 2),
            closed(CloseReason::KeyPress, TIMEOUT * 2)
        );
        assert_eq!((closer.shown(), closer.deadline()), (None, None));
    }

    /// `FRAME` grown downwards by a menu below it.
    const GROWN: ScreenRect = ScreenRect {
        height: 120.0,
        ..FRAME
    };
    /// Inside `GROWN`, outside `FRAME`: on the menu.
    const ON_MENU: (f64, f64) = (150.0, 300.0);

    #[test]
    fn a_reframe_keeps_the_time_left_and_closes_nothing() {
        let start = Instant::now();
        let mut closer = shown(start);
        let before = closer.countdown();
        closer.reframe(GROWN, None, start + ms(700));
        assert_eq!(closer.countdown(), before, "the same time left");
        assert_eq!(closer.deadline(), Some(start + TIMEOUT));
        assert_eq!((closer.shown(), closer.frame()), (Some(3), Some(GROWN)));
        closer.reframe(GROWN, Some(OUTSIDE), start + ms(800));
        assert_eq!(
            closer.countdown(),
            before,
            "a pointer off it changes nothing"
        );
        assert_eq!(
            closer.on(Event::Pressed(ON_MENU), start + ms(900)),
            None,
            "a press on the new part is inside"
        );
    }

    #[test]
    fn a_reframe_under_the_pointer_stops_the_time() {
        let start = Instant::now();
        let mut closer = shown(start);
        assert_eq!(closer.on(Event::Moved(ON_MENU), start + ms(500)), None);
        assert_eq!(
            closer.deadline(),
            Some(start + TIMEOUT),
            "off the row alone"
        );
        closer.reframe(GROWN, Some(ON_MENU), start + ms(1000));
        assert_eq!(closer.deadline(), None, "stopped over the new part");
        assert_eq!(closer.on(Event::Tick, start + TIMEOUT * 3), None);
    }

    #[test]
    fn a_pill_shrunk_from_under_a_still_pointer_still_closes_at_its_deadline() {
        let start = Instant::now();
        let mut closer = shown(start);
        closer.reframe(GROWN, None, start + ms(100));
        assert_eq!(closer.on(Event::Moved(ON_MENU), start + ms(1000)), None);
        assert_eq!(closer.deadline(), None, "over the menu");
        let click = start + ms(4000);
        closer.reframe(FRAME, Some(ON_MENU), click);
        let left = TIMEOUT - ms(1000);
        assert_eq!(
            closer.deadline(),
            Some(click + left),
            "runs on with no move"
        );
        assert_eq!(closer.on(Event::Tick, click + left - ms(1)), None);
        assert_eq!(
            closer.on(Event::Tick, click + left),
            closed(CloseReason::Timeout, ms(4000) + left)
        );
    }

    #[test]
    fn a_reframe_with_nothing_shown_shows_nothing() {
        let mut closer = Closer::default();
        closer.reframe(GROWN, Some(INSIDE), Instant::now());
        assert_eq!((closer.shown(), closer.frame()), (None, None));
    }
}
