use super::*;

/// The icon of a menu bar at x 1000 and a 400-point-tall popover centred under it.
fn press_frames() -> (ScreenRect, ScreenRect) {
    let icon = ScreenRect {
        x: 1000.0,
        y: 0.0,
        width: 30.0,
        height: 24.0,
    };
    let width = f64::from(toolcrab_ui::tokens::PANEL_WIDTH);
    let popover = ScreenRect {
        x: icon.x + icon.width / 2.0 - width / 2.0,
        y: icon.height,
        width,
        height: 400.0,
    };
    (popover, icon)
}

#[test]
fn a_press_in_the_menu_bar_beside_the_icon_closes_and_one_on_the_icon_does_not() {
    let (popover, icon) = press_frames();
    let closes = |x: f64, y: f64| press_closes(x, y, popover, Some(icon));
    assert!(
        !closes(1015.0, 12.0),
        "the icon's middle: its own click toggles"
    );
    assert!(!closes(1000.0, 0.0), "the icon's top left corner");
    assert!(!closes(1030.0, 24.0), "the icon's bottom right corner");
    assert!(
        closes(999.5, 12.0),
        "just left of the icon: another status item"
    );
    assert!(closes(1030.5, 12.0), "just right of the icon");
    assert!(closes(400.0, 5.0), "the empty menu bar or an app menu");
    assert!(closes(0.0, 0.0), "the Apple menu");
    assert!(
        closes(popover.x - 1.0, 12.0),
        "the menu bar above the popover's left edge"
    );
}

#[test]
fn a_press_inside_the_popover_up_to_its_edges_keeps_it_and_one_past_them_closes() {
    let (popover, icon) = press_frames();
    let closes = |x: f64, y: f64| press_closes(x, y, popover, Some(icon));
    let (left, top) = (popover.x, popover.y);
    let (right, bottom) = (left + popover.width, top + popover.height);
    let middle = left + popover.width / 2.0;
    assert!(
        !closes(middle, top + 200.0),
        "a row, a dropdown or a tooltip"
    );
    for (x, y) in [(left, top), (right, top), (left, bottom), (right, bottom)] {
        assert!(!closes(x, y), "corner {x}, {y}");
    }
    assert!(closes(left - 0.5, top + 10.0), "the desktop to the left");
    assert!(closes(right + 0.5, top + 10.0), "the desktop to the right");
    assert!(closes(middle, bottom + 0.5), "below");
    assert!(
        !closes(middle, top - 0.5),
        "the icon, right above the popover's middle"
    );
    assert!(
        closes(left + 1.0, top - 0.5),
        "the menu bar right above the popover"
    );
}

#[test]
fn a_press_closes_only_when_both_where_it_happened_and_where_the_pointer_was_are_outside() {
    let (popover, icon) = press_frames();
    let closes = |event| event_closes(event, popover, Some(icon));
    let down = |at, from| PointerEvent::Down { at, from };
    let inside = (popover.x + 10.0, popover.y + 10.0);
    let edge = (popover.x, popover.y + popover.height);
    let on_icon = (icon.x + 5.0, icon.y + 5.0);
    let beside = (popover.x - 50.0, popover.y + 10.0);
    let below = (popover.x + 10.0, popover.y + popover.height + 0.5);
    assert!(
        !closes(down(inside, beside)),
        "a quick move in, then a click within one poll"
    );
    assert!(
        !closes(down(below, inside)),
        "a slider knob dragged out past the edge before the next poll"
    );
    assert!(
        !closes(down(beside, edge)),
        "dragged out from the very edge"
    );
    assert!(!closes(down(beside, on_icon)), "from the icon");
    assert!(!closes(down(inside, inside)), "both inside");
    assert!(
        closes(down(beside, below)),
        "both outside: a real outside click"
    );
    assert!(
        !closes(PointerEvent::down(inside.0, inside.1)),
        "macOS: inside"
    );
    assert!(
        !closes(PointerEvent::down(edge.0, edge.1)),
        "macOS: on the edge"
    );
    assert!(
        closes(PointerEvent::down(beside.0, beside.1)),
        "macOS: outside"
    );
    for other in [
        PointerEvent::Moved(beside.0, beside.1),
        PointerEvent::Up(beside.0, beside.1),
    ] {
        assert!(!closes(other), "{other:?}");
    }
}

#[test]
fn without_an_opener_a_press_closes_from_anywhere_off_the_panel() {
    let (panel, icon) = press_frames();
    let closes = |at, from| event_closes(PointerEvent::Down { at, from }, panel, None);
    let on_icon = (icon.x + 5.0, icon.y + 5.0);
    let corner = (panel.x + panel.width, panel.y + panel.height);
    let past_corner = (corner.0 + 0.5, corner.1 + 0.5);
    assert!(
        closes(on_icon, past_corner),
        "an icon it was not opened from"
    );
    assert!(!closes(corner, past_corner), "on its corner");
    assert!(!closes(past_corner, corner), "dragged off its corner");
}

/// `icon` once a mark made it wider to the left.
fn widened(icon: ScreenRect) -> ScreenRect {
    ScreenRect {
        x: icon.x - 22.0,
        width: icon.width + 22.0,
        ..icon
    }
}

#[test]
fn a_press_on_the_icon_where_it_is_now_does_not_close_and_one_where_it_only_was_does() {
    let (popover, icon) = press_frames();
    let wider = widened(icon);
    let moved = ScreenRect {
        x: icon.x - 40.0,
        ..icon
    };
    let closes = |now, x| {
        let opener = opener_frame(Some(now), Some(icon));
        event_closes(PointerEvent::down(x, 12.0), popover, opener)
    };
    assert!(!closes(wider, wider.x + 5.0), "the part the mark added");
    assert!(!closes(wider, icon.x + 5.0), "the part it always had");
    assert!(!closes(moved, moved.x + 5.0), "where it moved to");
    assert!(closes(moved, icon.x + 5.0), "where only the old frame was");
}

#[test]
fn where_the_icon_is_not_known_now_its_frame_at_open_is_the_opener() {
    let (popover, icon) = press_frames();
    let closes = |x| {
        let opener = opener_frame(None, Some(icon));
        event_closes(PointerEvent::down(x, 12.0), popover, opener)
    };
    assert!(!closes(icon.x + 5.0), "on the icon");
    assert!(closes(icon.x - 5.0), "beside it");
    assert_eq!(opener_frame(None, None), None, "no icon opened it");
}

#[test]
fn a_press_that_does_not_close_leaves_the_next_one_to_close() {
    let (popover, icon) = press_frames();
    let on_icon = PointerEvent::down(icon.x + 5.0, 12.0);
    let outside = PointerEvent::down(0.0, 0.0);
    let run = |events: &[PointerEvent]| {
        let (sender, mut presses) = mpsc::unbounded();
        for event in events {
            sender.unbounded_send(*event).unwrap();
        }
        drop(sender);
        let mut seen = 0;
        let closed = futures::executor::block_on(closing_press(&mut presses, |event| {
            seen += 1;
            event_closes(event, popover, Some(icon))
        }));
        (closed, seen)
    };
    assert_eq!(run(&[on_icon, on_icon, outside, outside]), (true, 3));
    assert_eq!(run(&[on_icon]), (false, 1), "the watch ended");
}

#[test]
fn one_long_focus_loss_closes() {
    let mut focus = FocusLoss::default();
    let token = focus.lost();
    assert!(focus.still_lost(token));
}

#[test]
fn a_short_loss_then_another_does_not_close_on_the_first_timer() {
    let mut focus = FocusLoss::default();
    let first = focus.lost();
    focus.regained();
    let second = focus.lost();
    assert!(
        !focus.still_lost(first),
        "focus came back since the first loss"
    );
    focus.regained();
    assert!(!focus.still_lost(first));
    assert!(
        !focus.still_lost(second),
        "regained before the second timer"
    );
}

#[test]
fn the_second_timer_closes_when_the_second_loss_lasts() {
    let mut focus = FocusLoss::default();
    let first = focus.lost();
    focus.regained();
    let second = focus.lost();
    assert!(!focus.still_lost(first));
    assert!(focus.still_lost(second));
}

#[test]
fn a_regain_alone_never_closes() {
    let mut focus = FocusLoss::default();
    focus.regained();
    let token = focus.lost();
    focus.regained();
    focus.regained();
    assert!(!focus.still_lost(token));
}

#[test]
fn a_panel_that_never_lost_focus_is_not_lost() {
    assert!(!FocusLoss::default().still_lost(0));
}

#[test]
fn of_two_losses_without_a_regain_only_the_last_timer_closes() {
    let mut focus = FocusLoss::default();
    let first = focus.lost();
    let second = focus.lost();
    assert!(!focus.still_lost(first));
    assert!(focus.still_lost(second));
}

/// Whether the system may be asking, for the rules of a test's panel.
struct Asks(bool);

impl gpui::Global for Asks {}

/// Whether the question ended without an answer.
struct EndedByAge(bool);

impl gpui::Global for EndedByAge {}

thread_local! {
    /// The app in front, by name.
    static FRONT: Cell<&'static str> = const { Cell::new("Editor") };
}

/// How often the panel was told that the watch removes it.
struct Left(usize);

impl gpui::Global for Left {}

struct TestPanel {
    _closing: ClosingWatch,
}

impl gpui::Render for TestPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
        gpui::div()
    }
}

fn app(name: &str) -> AppId {
    AppId::new(toolcrab_platform::AppIdKind::Bundle, name)
}

/// An active panel of the size of the popover, and the sender of its presses.
fn open_panel(
    cx: &mut gpui::TestAppContext,
) -> (gpui::VisualTestContext, mpsc::UnboundedSender<PointerEvent>) {
    let (sender, presses) = mpsc::unbounded();
    let rules = PanelRules {
        opener_now: |_| None,
        holds: |cx| cx.global::<Asks>().0,
        ended_by_age: |cx| cx.global::<EndedByAge>().0,
        leaving: |_: &TestPanel, cx| cx.global_mut::<Left>().0 += 1,
        front: || Some(app(FRONT.get())),
    };
    FRONT.set("Editor");
    cx.set_global(Asks(false));
    cx.set_global(EndedByAge(false));
    cx.set_global(Left(0));
    let (panel, _) = press_frames();
    let window = cx.add_window(|window, cx| TestPanel {
        _closing: ClosingWatch::following(presses, panel, None, rules, window, cx),
    });
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    (cx, sender)
}

fn is_open(cx: &gpui::VisualTestContext) -> bool {
    !cx.windows().is_empty()
}

fn is_active(cx: &mut gpui::VisualTestContext) -> bool {
    cx.update(|window, _| window.is_window_active())
}

/// The question comes: the mark is set and the keyboard goes in the same tick.
fn ask(cx: &mut gpui::VisualTestContext) {
    cx.set_global(Asks(true));
    cx.deactivate_window();
}

const OUTSIDE: (f64, f64) = (0.0, 0.0);

fn press_outside(presses: &mpsc::UnboundedSender<PointerEvent>, cx: &mut gpui::VisualTestContext) {
    let _ = presses.unbounded_send(PointerEvent::down(OUTSIDE.0, OUTSIDE.1));
    cx.run_until_parked();
}

/// Lets the delay of a focus loss on this system pass.
fn pass_grace(cx: &mut gpui::VisualTestContext) {
    cx.executor()
        .advance_clock(toolcrab_platform::focus_loss_grace());
    cx.run_until_parked();
}

#[gpui::test]
fn a_question_that_takes_the_keyboard_leaves_the_panel_open(cx: &mut gpui::TestAppContext) {
    let (mut cx, presses) = open_panel(cx);
    ask(&mut cx);
    pass_grace(&mut cx);
    assert!(is_open(&cx), "the loss of the keyboard");
    press_outside(&presses, &mut cx);
    assert!(is_open(&cx), "the press on the question");

    cx.set_global(Asks(false));
    cx.run_until_parked();
    assert!(is_open(&cx), "the answer");
    press_outside(&presses, &mut cx);
    assert!(!is_open(&cx), "the next press outside");
}

/// Lets the panel look once whether the question still stands.
fn look(cx: &mut gpui::VisualTestContext) {
    cx.executor().advance_clock(LOOK_AROUND);
    cx.run_until_parked();
}

fn left(cx: &gpui::VisualTestContext) -> usize {
    cx.read(|cx| cx.global::<Left>().0)
}

#[gpui::test]
fn the_panel_has_the_keyboard_again_after_the_answer_and_the_next_loss_closes(
    cx: &mut gpui::TestAppContext,
) {
    let (mut cx, _presses) = open_panel(cx);
    ask(&mut cx);
    look(&mut cx);
    cx.set_global(Asks(false));
    look(&mut cx);
    assert!(!is_active(&mut cx), "the next question may come at once");
    cx.set_global(Asks(true));
    look(&mut cx);
    cx.set_global(Asks(false));
    look(&mut cx);
    assert!(!is_active(&mut cx), "one look without a question again");
    look(&mut cx);
    assert!(is_active(&mut cx));

    cx.deactivate_window();
    pass_grace(&mut cx);
    assert!(!is_open(&cx));
}

#[gpui::test]
fn the_panel_is_told_when_the_watch_removes_it(cx: &mut gpui::TestAppContext) {
    let (mut window, presses) = open_panel(cx);
    press_outside(&presses, &mut window);
    assert_eq!((is_open(&window), left(&window)), (false, 1), "a press");

    let (mut window, _presses) = open_panel(cx);
    window.deactivate_window();
    pass_grace(&mut window);
    assert_eq!((is_open(&window), left(&window)), (false, 1), "a loss");

    let (mut window, _presses) = open_panel(cx);
    window.update(|window, _| window.remove_window());
    window.run_until_parked();
    assert_eq!((is_open(&window), left(&window)), (false, 0), "Esc");
}

#[gpui::test]
fn a_panel_closes_when_another_app_stays_in_front_after_the_answer(cx: &mut gpui::TestAppContext) {
    let (mut cx, _presses) = open_panel(cx);
    ask(&mut cx);
    look(&mut cx);
    FRONT.set("Browser");
    cx.set_global(Asks(false));
    for _ in 0..LAST_LOOK {
        look(&mut cx);
    }
    assert!(is_open(&cx), "the other app may go again");
    assert!(!is_active(&mut cx));
    look(&mut cx);
    assert_eq!((is_open(&cx), left(&cx)), (false, 1));
}

#[gpui::test]
fn a_panel_takes_the_keyboard_when_the_other_app_goes_in_time(cx: &mut gpui::TestAppContext) {
    let (mut cx, _presses) = open_panel(cx);
    ask(&mut cx);
    look(&mut cx);
    FRONT.set("Browser");
    cx.set_global(Asks(false));
    for _ in 0..CALM_LOOKS + 1 {
        look(&mut cx);
    }
    FRONT.set("Editor");
    for _ in 0..LAST_LOOK * 2 {
        look(&mut cx);
    }
    assert!(is_open(&cx) && is_active(&mut cx));
    assert_eq!(left(&cx), 0);
}

#[gpui::test]
fn a_question_that_ended_by_its_age_closes_the_panel_and_takes_no_keyboard(
    cx: &mut gpui::TestAppContext,
) {
    let (mut cx, _presses) = open_panel(cx);
    let activations = Rc::new(Cell::new(0));
    let _watch = cx.update(|window, cx| {
        let (activations, root) = (activations.clone(), window.root::<TestPanel>().flatten());
        root.unwrap().update(cx, |_, cx| {
            cx.observe_window_activation(window, move |_, window, _| {
                activations.set(activations.get() + usize::from(window.is_window_active()));
            })
        })
    });
    ask(&mut cx);
    look(&mut cx);
    assert!(is_open(&cx));
    cx.set_global(Asks(false));
    cx.set_global(EndedByAge(true));
    for _ in 0..LAST_LOOK + 1 {
        look(&mut cx);
    }
    assert_eq!(activations.get(), 0, "the user may be typing elsewhere");
    assert_eq!((is_open(&cx), left(&cx)), (false, 1));
}

#[gpui::test]
fn a_panel_with_the_keyboard_stays_when_a_question_ends_by_its_age(cx: &mut gpui::TestAppContext) {
    let (mut cx, _presses) = open_panel(cx);
    ask(&mut cx);
    look(&mut cx);
    cx.update(|window, _| window.activate_window());
    cx.set_global(Asks(false));
    cx.set_global(EndedByAge(true));
    for _ in 0..LAST_LOOK + 1 {
        look(&mut cx);
    }
    assert_eq!((is_open(&cx), left(&cx)), (true, 0));
}
